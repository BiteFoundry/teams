use super::*;

fn sample_attachment(id: &str, name: &str) -> AttachmentInfo {
    AttachmentInfo {
        id: id.to_string(),
        content_type: "reference".to_string(),
        content_url: Some(format!("https://example.com/{name}")),
        name: Some(name.to_string()),
        content_json: None,
        thumbnail_url: None,
    }
}

fn sample_mention(id: i32, user_id: &str, display_name: &str) -> MentionInfo {
    MentionInfo {
        id,
        user_id: user_id.to_string(),
        display_name: display_name.to_string(),
    }
}

#[test]
fn parse_message_blocks_cache_hit_matches_uncached() {
    let html = "<p>Hello <b>Teams</b> <at id=\"0\"></at></p>";
    let atts = vec![sample_attachment("a1", "spec.pdf")];
    let mentions = vec![sample_mention(0, "u1", "Alice")];

    let expected = parse_message_blocks_uncached(html, &atts, &mentions);
    let first = parse_message_blocks(html, &atts, &mentions);
    let second = parse_message_blocks(html, &atts, &mentions);

    assert_eq!(first, expected);
    assert_eq!(second, expected);
}

#[test]
fn parse_message_blocks_cache_distinguishes_attachments_and_mentions() {
    let html = "<p>Check <at id=\"0\"></at></p>";
    let att_a = vec![sample_attachment("a1", "alpha.txt")];
    let att_b = vec![sample_attachment("a1", "beta.txt")];
    let men_a = vec![sample_mention(0, "u1", "Alice")];
    let men_b = vec![sample_mention(0, "u2", "Bob")];

    assert_ne!(
        compute_parse_fingerprint(html, &att_a, &men_a),
        compute_parse_fingerprint(html, &att_b, &men_a)
    );
    assert_ne!(
        compute_parse_fingerprint(html, &att_a, &men_a),
        compute_parse_fingerprint(html, &att_a, &men_b)
    );

    let res_a = parse_message_blocks(html, &att_a, &men_a);
    let res_b = parse_message_blocks(html, &att_b, &men_b);
    assert_ne!(res_a, res_b);
    assert!(blocks_to_plain(&res_a).contains("@Alice"));
    assert!(blocks_to_plain(&res_a).contains("alpha.txt"));
    assert!(blocks_to_plain(&res_b).contains("@Bob"));
    assert!(blocks_to_plain(&res_b).contains("beta.txt"));
}

#[test]
fn parse_message_blocks_skips_cache_for_huge_html() {
    let big_text = "x".repeat(HTML_CACHE_MAX_HTML_BYTES + 64);
    let html = format!("<p>{big_text}</p>");
    let blocks = parse_message_blocks(&html, &[], &[]);
    assert_eq!(blocks.len(), 1);
}

#[test]
fn html_cache_evicts_at_max_capacity() {
    let mut cache = HtmlParseCache::<()>::new(HTML_CACHE_MAX_ENTRIES);
    for i in 0..(HTML_CACHE_MAX_ENTRIES + 50) {
        cache.insert((i as u64, i as u64), Arc::from(Vec::new()));
    }
    assert_eq!(cache.len(), HTML_CACHE_MAX_ENTRIES);
    assert!(cache.get(&(0, 0)).is_none());
    let last = (HTML_CACHE_MAX_ENTRIES + 49) as u64;
    assert!(cache.get(&(last, last)).is_some());
}

#[test]
fn html_cache_promotes_on_get_lru() {
    let mut cache = HtmlParseCache::<()>::new(HTML_CACHE_MAX_ENTRIES);
    for i in 0..HTML_CACHE_MAX_ENTRIES {
        cache.insert((i as u64, i as u64), Arc::from(Vec::new()));
    }
    assert!(cache.get(&(0, 0)).is_some());
    cache.insert((99999, 99999), Arc::from(Vec::new()));
    assert!(cache.get(&(0, 0)).is_some());
    assert!(cache.get(&(1, 1)).is_none());
}

#[test]
fn emoji_sprites_render_inline_text_without_image_chips() {
    let html = r#"<p>Ship it <emoji alt="🚀"><img itemtype="http://schema.skype.com/Emoji" src="https://statics.teams.cdn.office.net/evergreen-assets/personal-expressions/v2/assets/emoticons/rocket/default/50_f.png" alt="🚀"></emoji> now <img itemtype="http://schema.skype.com/Emoji" src="https://example.com/e.png" alt="👍"> and <img src="https://statics.teams.cdn.office.net/evergreen-assets/personal-expressions/v2/assets/emoticons/smile/default/50_f.png" title="😊"></p>"#;
    let blocks = parse_message_blocks(html, &[], &[]);
    assert!(
        !blocks
            .iter()
            .any(|b| matches!(b, RichBlock::InlineImageChip { .. })),
        "emoji sprites must not produce InlineImageChip: {blocks:?}"
    );
    assert_eq!(blocks_to_plain(&blocks), "Ship it 🚀 now 👍 and 😊");
}

#[test]
fn emoji_without_wrapper_alt_falls_back_to_child_img_alt() {
    let html = r#"<p>Done <emoji><img itemtype="http://schema.skype.com/Emoji" src="https://statics.teams.cdn.office.net/e.png" alt="✅"></emoji></p>"#;
    let blocks = parse_message_blocks(html, &[], &[]);
    assert!(blocks
        .iter()
        .all(|b| !matches!(b, RichBlock::InlineImageChip { .. })));
    assert_eq!(blocks_to_plain(&blocks), "Done ✅");
}

#[test]
fn legacy_reply_blockquote_separates_author_and_preview() {
    let legacy_html = r#"<blockquote itemscope="" itemtype="http://schema.skype.com/Reply" itemid="c-msg-1"><strong itemprop="mri" itemid="u-alice">Alice Kim</strong><span itemprop="time" itemid="c-msg-1">11/20/2026 8:00 AM</span><p itemprop="preview">Check the rollout plan</p></blockquote><p>Legacy quote reply</p>"#;
    assert_eq!(
        crate::parser::html_and_cards_to_plain(legacy_html, &[]),
        "> Alice Kim\n> Check the rollout plan\nLegacy quote reply"
    );

    let p_only_html = "<blockquote><p>Only</p></blockquote><p>Body</p>";
    assert_eq!(
        crate::parser::html_and_cards_to_plain(p_only_html, &[]),
        "> Only\nBody"
    );
}

#[test]
fn message_reference_attachment_renders_no_chip() {
    let msg_ref = AttachmentInfo {
        id: "c-msg-1".to_string(),
        content_type: "messageReference".to_string(),
        content_url: None,
        name: None,
        content_json: Some(
            r#"{"messageId":"c-msg-1","messagePreview":"Check the rollout plan","messageSender":{"user":{"id":"u-alice","displayName":"Alice Kim"}}}"#
                .to_string(),
        ),
        thumbnail_url: None,
    };
    let html = r#"<attachment id="c-msg-1"></attachment><p>Looks good</p>"#;

    assert_eq!(
        crate::parser::html_and_cards_to_plain(html, std::slice::from_ref(&msg_ref)),
        "Looks good"
    );

    let with_file = vec![msg_ref, sample_attachment("f1", "spec.pdf")];
    let plain_with_file = crate::parser::html_and_cards_to_plain(html, &with_file);
    assert!(
        plain_with_file.contains("[Attachment: spec.pdf]"),
        "{plain_with_file}"
    );
    assert!(!plain_with_file.contains("c-msg-1"), "{plain_with_file}");

    assert_eq!(
        crate::parser::html_and_cards_to_plain(r#"<attachment id="x9"></attachment>"#, &[]),
        "[Attachment: x9]"
    );
}

#[test]
fn blockquote_strips_noise_tags_svg_and_display_none() {
    let html = r#"<blockquote><style>.x{color:red}</style><script>bad()</script><svg><desc>secret</desc></svg><p style="display:none">hidden</p><p>Visible</p></blockquote>"#;
    let blocks = parse_message_blocks(html, &[], &[]);
    assert_eq!(blocks.len(), 1);
    match &blocks[0] {
        RichBlock::Quote(spans) => {
            let text: String = spans.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(text, "Visible");
        }
        other => panic!("expected Quote block, got {other:?}"),
    }
    let plain = blocks_to_plain(&blocks);
    assert_eq!(plain, "> Visible");
    for forbidden in [".x", "color:red", "bad()", "secret", "hidden"] {
        assert!(!plain.contains(forbidden), "leaked {forbidden} in {plain}");
    }
}

#[test]
fn handle_element_strips_noise_tags_and_handles_layout_and_data_tables() {
    let html = r#"
        <head><title>DocTitle</title><meta charset="utf-8"></head>
        <noscript>no-js</noscript>
        <template>tpl-secret</template>
        <xml><o:p>office-meta</o:p></xml>
        <svg><desc>svg-secret</desc><rect width="10" height="10"/></svg>
        <canvas>canvas-fallback</canvas>
        <div style="display: none !important">hidden-div</div>
        <table role="presentation"><tr><td><p>Layout One</p></td></tr><tr><td><p>Layout Two</p></td></tr></table>
        <table><thead><tr><th>Name</th><th>Status</th></tr></thead><tbody><tr><td>API</td><td>OK</td></tr></tbody></table>
    "#;
    let blocks = parse_message_blocks(html, &[], &[]);
    let plain = blocks_to_plain(&blocks);
    for forbidden in [
        "DocTitle",
        "no-js",
        "tpl-secret",
        "office-meta",
        "svg-secret",
        "canvas-fallback",
        "hidden-div",
    ] {
        assert!(
            !plain.contains(forbidden),
            "leaked {forbidden} in:\n{plain}"
        );
    }
    assert!(plain.contains("Layout One"), "{plain}");
    assert!(plain.contains("Layout Two"), "{plain}");
    assert!(plain.contains("Name │ Status"), "{plain}");
    assert!(plain.contains("API │ OK"), "{plain}");
}

#[test]
fn html_ol_and_hr_render_cleanly() {
    let html = r#"<p>Before</p><ol><li>First <b>step</b></li><li>Second</li></ol><hr><ol start="5"><li>Fifth</li></ol>"#;
    let blocks = parse_message_blocks(html, &[], &[]);
    let plain = blocks_to_plain(&blocks);
    assert!(plain.contains("1. First step\n2. Second"), "{plain}");
    assert!(plain.contains("────"), "{plain}");
    assert!(plain.contains("5. Fifth"), "{plain}");
}

#[test]
fn plain_text_markdown_preserves_newlines_and_parses_formatting() {
    let md = "Line 1\nLine 2\n\n- **item**\n- `code`";
    let blocks = parse_message_blocks(md, &[], &[]);
    let plain = blocks_to_plain(&blocks);
    assert!(
        plain.contains("Line 1\nLine 2"),
        "newline collapsed:\n{plain}"
    );
    assert!(plain.contains("- item"), "{plain}");
    assert!(plain.contains("- code"), "{plain}");
    assert!(!plain.contains("**"), "raw ** leaked:\n{plain}");
}

#[test]
fn plain_text_with_ampersand_preserves_newlines_without_collapsing() {
    let input = "R&D team update\nTom &amp; Jerry\nFinal line";
    let blocks = parse_message_blocks(input, &[], &[]);
    let plain = blocks_to_plain(&blocks);
    assert_eq!(plain, "R&D team update\nTom & Jerry\nFinal line");
}
