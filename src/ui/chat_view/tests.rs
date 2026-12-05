use super::*;
use crate::config::DensityMode;
use crate::img_preview;
use crate::models::{AttachmentInfo, MentionInfo, ReactionSummary, RichBlock};
use crate::ui::hitmap::{HitMap, InlineActionKind, MessageScope};
use crate::ui::theme::Theme;
use ratatui::layout::Rect;
use std::collections::HashMap;

fn sample_msg(id: &str, subject: Option<&str>, reply_count: usize) -> MessageItem {
    MessageItem {
        msg_key: format!("chan:t1:c1|{id}"),
        conv_key: "chan:t1:c1".into(),
        msg_id: id.into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: subject.map(str::to_string),
        author_id: Some("u1".into()),
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-15T06:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: "Hello team".into(),
        body_plain: "Hello team".into(),
        attachments: vec![AttachmentInfo {
            id: "att-1".into(),
            content_type: "reference".into(),
            content_url: Some("https://contoso.sharepoint.com/Budget.docx".into()),
            name: Some("Budget.docx".into()),
            content_json: None,
            thumbnail_url: None,
        }],
        mentions: vec![],
        reactions: vec![ReactionSummary {
            reaction_type: "like".into(),
            count: 2,
            me_reacted: true,
            users: vec!["u1".into(), "u2".into()],
        }],
        reply_count,
        web_url: None,
        etag: None,
    }
}

fn plain_text(lines: &[RenderedLine]) -> String {
    lines
        .iter()
        .map(|l| {
            l.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn channel_post_renders_subject_attachment_reactions_and_thread_indicator() {
    let msgs = vec![sample_msg("m1", Some("Weekly Report"), 3)];
    let view = ChatRender {
        messages: &msgs,
        is_channel: true,
        selected_index: Some(0),
    };
    let lines = build_lines_with_hyperlinks(&view, &Theme::default(), 80, false);
    let joined = plain_text(&lines);

    assert!(joined.contains("Weekly Report"));
    assert!(joined.contains("Budget.docx"));
    assert!(joined.contains("👍 2"));
    assert!(joined.contains("3 replies"));
    assert!(joined.contains("▎ "));
    assert!(joined.contains("r reply"));
    assert!(lines.iter().any(|l| l
        .inline_targets
        .iter()
        .any(|(_, _, t)| matches!(t, HitTarget::OpenThread { msg_index: 0 }))));
    assert!(lines
        .iter()
        .any(|l| l.inline_targets.iter().any(|(_, _, t)| matches!(
            t,
            HitTarget::Reaction {
                msg_index: 0,
                reaction_index: 0,
                ..
            }
        ))));
    assert!(lines
        .iter()
        .any(|l| l.inline_targets.iter().any(|(_, _, t)| matches!(
            t,
            HitTarget::Attachment {
                msg_index: 0,
                attach_index: 0,
                ..
            }
        ))));
    assert!(lines
        .iter()
        .any(|l| l.inline_targets.iter().any(|(_, _, t)| matches!(
            t,
            HitTarget::InlineAction {
                scope: MessageScope::Chat,
                msg_index: 0,
                action: InlineActionKind::Reply
            }
        ))));
}

#[test]
fn zero_reply_channel_post_omits_start_thread_line() {
    let msgs = vec![sample_msg("m1", Some("Update"), 0)];
    let view = ChatRender {
        messages: &msgs,
        is_channel: true,
        selected_index: None,
    };
    let joined = plain_text(&build_lines_with_hyperlinks(
        &view,
        &Theme::default(),
        80,
        false,
    ));
    assert!(!joined.contains("Start thread"));
    assert!(!joined.contains("Enter to open"));
}

#[test]
fn five_minute_author_grouping_cozy_mode() {
    let mut m1 = sample_msg("m1", None, 0);
    m1.attachments.clear();
    m1.reactions.clear();
    m1.body_html = "First".into();
    m1.body_plain = "First".into();
    m1.created_at = "2026-11-15T06:00:00Z".into();

    let mut m2 = m1.clone();
    m2.msg_id = "m2".into();
    m2.body_html = "Second".into();
    m2.body_plain = "Second".into();
    m2.created_at = "2026-11-15T06:04:59Z".into(); // +299s -> grouped

    let mut m3 = m1.clone();
    m3.msg_id = "m3".into();
    m3.body_html = "Third".into();
    m3.body_plain = "Third".into();
    m3.created_at = "2026-11-15T06:10:01Z".into(); // +302s -> new group

    let msgs = vec![m1, m2, m3];
    let view = ChatRender {
        messages: &msgs,
        is_channel: false,
        selected_index: None,
    };
    let mut out = Vec::new();
    let ranges = build_chat_body_lines(
        &mut out,
        &view,
        DensityMode::Cozy,
        None,
        "",
        None,
        None,
        None,
        &Theme::default(),
        80,
        None,
        (0, 0),
        (10, 20),
        false,
        Vec::new(),
    );
    assert_eq!(ranges.len(), 3);
    // m1 and m2 have 0 blank lines between them (m1 ends where m2 starts)
    assert_eq!(ranges[0].1, ranges[1].0);
    // m2 and m3 have 1 blank spacer line between them
    assert_eq!(ranges[1].1 + 1, ranges[2].0);
    // Author name appears twice (m1 and m3, omitted on grouped m2)
    let joined = plain_text(&out);
    assert_eq!(joined.matches("Alice").count(), 2);
}

#[test]
fn compact_mode_renders_22_col_gutter_and_inline_reactions_and_unread_divider() {
    let mut m1 = sample_msg("m1", None, 0);
    m1.attachments.clear();
    m1.reactions.clear();
    m1.body_html = "Earlier".into();
    m1.body_plain = "Earlier".into();
    m1.created_at = "2026-11-15T06:00:00Z".into();

    let mut m2 = sample_msg("m2", None, 4);
    m2.attachments.clear();
    m2.body_html = "Unread reply".into();
    m2.body_plain = "Unread reply".into();
    m2.created_at = "2026-11-15T06:01:00Z".into(); // within 5 min, but after unread divider!

    let msgs = vec![m1, m2];
    let view = ChatRender {
        messages: &msgs,
        is_channel: true,
        selected_index: Some(1),
    };
    let mut out = Vec::new();
    let ranges = build_chat_body_lines(
        &mut out,
        &view,
        DensityMode::Compact,
        Some("2026-11-15T06:00:30Z"),
        "",
        None,
        None,
        None,
        &Theme::default(),
        100,
        None,
        (0, 0),
        (10, 20),
        false,
        Vec::new(),
    );
    let joined = plain_text(&out);
    assert!(joined.contains("─── 1 unread message ───"));
    assert!(joined.contains("│ Unread reply"));
    assert!(joined.contains("[👍2] · ↳ 4"));
    assert_eq!(ranges.len(), 2);
    // Both m1 and m2 show author because unread divider broke grouping
    assert_eq!(joined.matches("Alice").count(), 2);
}

#[test]
fn selection_preserves_child_foreground_colors_and_sets_bg_selected() {
    let mut m1 = sample_msg("m1", None, 0);
    m1.attachments.clear();
    m1.reactions.clear();
    m1.body_html =
        "<p>Check <a href=\"https://example.com\">link</a> and <at id=\"0\">Bob</at></p>".into();
    m1.body_plain = "Check link and @Bob".into();
    m1.mentions = vec![MentionInfo {
        id: 0,
        user_id: "me".into(),
        display_name: "Bob".into(),
    }];

    let theme = Theme::midnight_dark();
    let view = ChatRender {
        messages: &[m1],
        is_channel: false,
        selected_index: Some(0),
    };
    let mut out = Vec::new();
    build_chat_body_lines(
        &mut out,
        &view,
        DensityMode::Cozy,
        None,
        "me",
        Some("Bob"),
        None,
        None,
        &theme,
        80,
        None,
        (0, 0),
        (10, 20),
        false,
        Vec::new(),
    );
    let joined = plain_text(&out);
    assert!(!joined.contains('\x1b'));
    assert!(joined.contains("link"));
    assert!(joined.contains("@Bob"));

    // Verify link span retains theme.accent fg AND gains bg_selected
    let body_line = out
        .iter()
        .find(|r| r.line.spans.iter().any(|s| s.content.contains("link")))
        .unwrap();
    let link_span = body_line
        .line
        .spans
        .iter()
        .find(|s| s.content.contains("link"))
        .unwrap();
    assert_eq!(link_span.style.fg, Some(theme.accent));
    assert_eq!(link_span.style.bg, Some(theme.bg_selected));

    // Verify @Bob mention keeps fg_mention_me and bg_mention_me without being overwritten by bg_selected
    let mention_span = body_line
        .line
        .spans
        .iter()
        .find(|s| s.content.contains("@Bob"))
        .unwrap();
    assert_eq!(mention_span.style.fg, Some(theme.fg_mention_me));
    assert_eq!(mention_span.style.bg, Some(theme.bg_mention_me));
}

#[tokio::test]
async fn tail_edit_and_reaction_render_one_body_and_preserve_the_view() {
    use crate::{models::CoreEvent, ui::app::tests::make_test_app};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = make_test_app();
    let conv = "chat:long-history";
    app.active_conv_key = Some(conv.into());
    app.messages = (1..=1580)
        .map(|i| {
            let mut msg = sample_msg(&format!("msg-{i:04}"), None, 0);
            msg.conv_key = conv.into();
            msg.msg_key = MessageItem::make_msg_key(conv, &msg.msg_id);
            msg.body_html = format!("<p>History row {i}</p>");
            msg.body_plain = format!("History row {i}");
            msg
        })
        .collect();
    app.messages.last_mut().unwrap().created_at = "2026-11-16T06:00:00Z".into();
    ui.unread_anchor = Some((conv.into(), app.messages[0].created_at.clone()));
    ui.inline_images = false;
    ui.chat_scroll.selected_idx = Some(1579);
    app.storage.upsert_messages(&app.messages).unwrap();

    let snapshot = |app: &mut AppState, ui: &mut UiState| {
        let area = Rect::new(0, 0, 80, 24);
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|frame| draw(frame, area, app, ui, &mut hitmap))
            .unwrap();
        let hits: Vec<_> = hitmap.regions().copied().collect();
        (
            terminal.backend().buffer().clone(),
            hits,
            ui.chat_scroll.offset,
            ui.chat_scroll.selected_idx,
        )
    };

    for density in [DensityMode::Cozy, DensityMode::Compact] {
        ui.density = density;
        snapshot(&mut app, &mut ui);
        for reaction in [false, true] {
            let mut tail = app.messages.last().unwrap().clone();
            if reaction {
                tail.reactions[0].count += 1;
            } else {
                tail.body_html
                    .push_str("<p>Added <a href=\"https://example.com\">a link</a></p>");
                tail.body_plain.push_str(" Added a link");
            }
            app.storage.upsert_messages(&[tail.clone()]).unwrap();
            app.handle_core_event(
                &mut ui,
                CoreEvent::MessagesUpdated {
                    conv_key: conv.into(),
                    parent_msg_id: None,
                    changed_msg_ids: Some(vec![tail.msg_id.clone()]),
                    messages: vec![tail],
                    notify_candidate: None,
                },
            );
            assert!(app.tail_message_updated);
            RENDERED_MESSAGE_BODIES.set(0);
            let fast = snapshot(&mut app, &mut ui);
            assert_eq!(RENDERED_MESSAGE_BODIES.get(), 1);
            assert!(fast.1.iter().any(|(_, hit)| matches!(
                hit,
                HitTarget::Reaction {
                    msg_index: 1579,
                    ..
                }
            )));
            let fast_stream = CHAT_LINES_CACHE.take().unwrap();
            MSG_RENDER_CACHE.with_borrow_mut(MsgRenderCache::clear);
            RENDERED_MESSAGE_BODIES.set(0);
            assert_eq!(fast, snapshot(&mut app, &mut ui));
            assert_eq!(RENDERED_MESSAGE_BODIES.get(), 1580);
            CHAT_LINES_CACHE.with_borrow(|cache| {
                let full = cache.as_ref().unwrap();
                assert_eq!(fast_stream.ranges, full.ranges);
                assert_eq!(fast_stream.flatten_lines(), full.flatten_lines());
            });
        }
    }

    let old_ranges =
        CHAT_LINES_CACHE.with_borrow(|cache| Arc::downgrade(&cache.as_ref().unwrap().ranges));
    app.active_conv_key = Some("chat:other".into());
    app.messages.truncate(1);
    snapshot(&mut app, &mut ui);
    assert!(old_ranges.upgrade().is_none());
    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[tokio::test]
async fn middle_edit_reaction_hover_and_search_use_incremental_msg_cache() {
    use crate::ui::app::tests::make_test_app;
    use ratatui::{backend::TestBackend, Terminal};

    CHAT_LINES_CACHE.take();
    MSG_RENDER_CACHE.with_borrow_mut(MsgRenderCache::clear);

    let (mut app, mut ui) = make_test_app();
    let conv = "chat:incremental-500";
    app.set_active_conv_key(Some(conv.into()));
    app.messages = (0..500)
        .map(|i| {
            let mut msg = sample_msg(&format!("msg-{i:04}"), None, 0);
            msg.conv_key = conv.into();
            msg.msg_key = MessageItem::make_msg_key(conv, &msg.msg_id);
            msg.body_html = format!("<p>Incremental message row {i}</p>");
            msg.body_plain = format!("Incremental message row {i}");
            msg
        })
        .collect();
    ui.inline_images = false;
    ui.chat_scroll.selected_idx = Some(250);
    ui.pending_reveal_selection = true;

    let render_once = |app: &mut AppState, ui: &mut UiState| {
        let area = Rect::new(0, 0, 80, 24);
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|frame| draw(frame, area, app, ui, &mut hitmap))
            .unwrap();
        let hits: Vec<_> = hitmap.regions().copied().collect();
        (terminal.backend().buffer().clone(), hits)
    };

    // Cold initial render renders all 500 message bodies.
    RENDERED_MESSAGE_BODIES.set(0);
    let _ = render_once(&mut app, &mut ui);
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 500);

    // Editing 1 middle message re-renders ONLY that 1 message body.
    app.messages[250].body_html = "<p>Edited middle row 250</p>".into();
    app.messages[250].body_plain = "Edited middle row 250".into();
    app.messages[250].last_modified_at = Some("2026-11-15T06:05:00Z".into());
    app.bump_messages_gen();
    RENDERED_MESSAGE_BODIES.set(0);
    let edited_view = render_once(&mut app, &mut ui);
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 1);

    // Reacting to 1 middle message re-renders ONLY that 1 message body.
    app.messages[250].reactions[0].count += 1;
    app.bump_messages_gen();
    RENDERED_MESSAGE_BODIES.set(0);
    let reacted_view = render_once(&mut app, &mut ui);
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 1);
    assert_ne!(edited_view.0, reacted_view.0);

    // Mouse hovering, typing a search query, changing selection, and scrolling
    // invalidate 0 cached message bodies.
    RENDERED_MESSAGE_BODIES.set(0);
    ui.hover.set_coords(24, 10);
    let _ = render_once(&mut app, &mut ui);
    app.search_query = "middle row 250".into();
    let _ = render_once(&mut app, &mut ui);
    ui.chat_scroll.selected_idx = Some(251);
    let _ = render_once(&mut app, &mut ui);
    ui.chat_scroll.scroll_up(15);
    let _ = render_once(&mut app, &mut ui);
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 0);

    // Verify incremental cached render matches a completely cold render bit-for-bit.
    let incremental_snap = render_once(&mut app, &mut ui);
    CHAT_LINES_CACHE.take();
    MSG_RENDER_CACHE.with_borrow_mut(MsgRenderCache::clear);
    RENDERED_MESSAGE_BODIES.set(0);
    let cold_snap = render_once(&mut app, &mut ui);
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 500);
    assert_eq!(incremental_snap, cold_snap);

    // Prepending 10 older messages re-renders ONLY the 10 new messages (500 cached hits),
    // and remaps HitTarget msg_index accurately on visible lines.
    let mut prepended: Vec<MessageItem> = (0..10)
        .map(|i| {
            let mut msg = sample_msg(&format!("older-{i:04}"), None, 0);
            msg.conv_key = conv.into();
            msg.msg_key = MessageItem::make_msg_key(conv, &msg.msg_id);
            msg.created_at = "2026-11-14T06:00:00Z".into();
            msg.body_html = format!("<p>Older row {i}</p>");
            msg.body_plain = format!("Older row {i}");
            msg
        })
        .collect();
    prepended.append(&mut app.messages);
    app.messages = prepended;
    app.bump_messages_gen();
    ui.chat_scroll.bottom();
    ui.chat_scroll.selected_idx = Some(509);
    RENDERED_MESSAGE_BODIES.set(0);
    let after_prepend = render_once(&mut app, &mut ui);
    // 10 prepended messages + msg-0000's date/grouping unchanged -> 10 bodies rendered.
    assert_eq!(RENDERED_MESSAGE_BODIES.get(), 10);
    assert!(after_prepend.1.iter().any(|(_, hit)| matches!(
        hit,
        HitTarget::Message {
            scope: MessageScope::Chat,
            msg_index: 509,
        }
    )));
    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[test]
fn msg_render_cache_evicts_half_when_exceeding_2048_entries() {
    let mut cache = MsgRenderCache::new();
    let make_key = |i: u64| MsgRenderKey {
        msg_id_hash: i,
        rev_hash: i,
        env_sig: 1,
        width: 80,
        density: 0,
        flags: 0,
    };
    let empty_val = RenderedMsg {
        lines: Arc::from([]),
        inline_images: SmallVec::new(),
    };

    for i in 0..(MSG_RENDER_CACHE_MAX as u64) {
        let frame = cache.bump_frame();
        cache.insert(make_key(i), frame, empty_val.clone());
    }
    assert_eq!(cache.len(), MSG_RENDER_CACHE_MAX);

    // Touch the very first key so it becomes the most recently used.
    let touch_frame = cache.bump_frame();
    assert!(cache.get(&make_key(0), touch_frame).is_some());

    // Inserting one more key triggers LRU half-eviction to 1024 entries.
    let overflow_frame = cache.bump_frame();
    cache.insert(
        make_key(MSG_RENDER_CACHE_MAX as u64),
        overflow_frame,
        empty_val,
    );
    assert_eq!(cache.len(), MSG_RENDER_CACHE_MAX / 2);
    // Key 0 (recently touched) and newest key survive; oldest untouched key 1 is evicted.
    assert!(cache.get(&make_key(0), overflow_frame).is_some());
    assert!(cache
        .get(&make_key(MSG_RENDER_CACHE_MAX as u64), overflow_frame)
        .is_some());
    assert!(cache.get(&make_key(1), overflow_frame).is_none());
}

#[test]
fn chat_render_signature_and_line_cache_behavior() {
    let msgs = vec![sample_msg("m1", Some("Weekly Report"), 3)];
    let theme = Theme::default();
    let sig_base = {
        let view = ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: Some(0),
        };
        compute_chat_lines_sig(
            Some("chan:t1:c1"),
            &view,
            1,
            1,
            0,
            DensityMode::Cozy,
            None,
            "",
            None,
            80,
            false,
            false,
            true,
            0,
            (10, 20),
            false,
            false,
            None,
            &theme,
        )
    };

    let mut cache = LineSliceCache::new(2);
    let lines: Arc<[RenderedLine]> = Arc::from(build_lines_with_hyperlinks(
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: Some(0),
        },
        &theme,
        80,
        false,
    ));
    let cached_val = CachedStream {
        lines: Arc::clone(&lines),
        ranges: Arc::from(vec![(0, lines.len())]),
        inline_images: Arc::from([]),
    };
    cache.insert(sig_base.full, cached_val.clone());
    let hit = cache.get(sig_base.full).expect("expected cache hit");
    assert_eq!(hit.lines.len(), lines.len());

    let sig_sel = compute_chat_lines_sig(
        Some("chan:t1:c1"),
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: None,
        },
        1,
        1,
        0,
        DensityMode::Cozy,
        None,
        "",
        None,
        80,
        false,
        false,
        true,
        0,
        (10, 20),
        false,
        false,
        None,
        &theme,
    );
    // Selection is applied at render time on the visible slice, so sig_base == sig_sel.
    assert_eq!(sig_base, sig_sel);

    let sig_compact = compute_chat_lines_sig(
        Some("chan:t1:c1"),
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: Some(0),
        },
        1,
        1,
        0,
        DensityMode::Compact,
        None,
        "",
        None,
        80,
        false,
        false,
        true,
        0,
        (10, 20),
        false,
        false,
        None,
        &theme,
    );
    assert_ne!(sig_base, sig_compact);

    let sig_width = compute_chat_lines_sig(
        Some("chan:t1:c1"),
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: Some(0),
        },
        1,
        1,
        0,
        DensityMode::Cozy,
        None,
        "",
        None,
        100,
        false,
        false,
        true,
        0,
        (10, 20),
        false,
        false,
        None,
        &theme,
    );
    assert_ne!(sig_base, sig_width);

    // Tail-only mutation bumps messages_gen while keeping prefix equal.
    let sig_tail = compute_chat_lines_sig(
        Some("chan:t1:c1"),
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: Some(0),
        },
        2,
        1,
        0,
        DensityMode::Cozy,
        None,
        "",
        None,
        80,
        false,
        false,
        true,
        0,
        (10, 20),
        false,
        false,
        None,
        &theme,
    );
    assert_eq!(sig_base.prefix, sig_tail.prefix);
    assert_ne!(sig_base.full, sig_tail.full);

    cache.insert(sig_compact.full, cached_val.clone());
    cache.insert(sig_width.full, cached_val);
    assert!(cache.get(sig_base.full).is_none());
    assert!(cache.get(sig_width.full).is_some());

    // Bumping prefix gen or presences gen invalidates both prefix and full signatures.
    let sig_prefix = compute_chat_lines_sig(
        Some("chan:t1:c1"),
        &ChatRender {
            messages: &msgs,
            is_channel: true,
            selected_index: None,
        },
        2,
        2,
        0,
        DensityMode::Cozy,
        None,
        "",
        None,
        80,
        false,
        false,
        true,
        0,
        (10, 20),
        false,
        false,
        None,
        &theme,
    );
    assert_ne!(sig_base.prefix, sig_prefix.prefix);
    assert_ne!(sig_base.full, sig_prefix.full);
}

#[test]
fn prepend_anchor_preserves_viewport_offset_without_jump() {
    let mut ui = UiState::new();
    ui.chat_scroll.follow_tail = false;
    ui.chat_scroll.total_lines = 100;
    ui.chat_scroll.offset = 0;
    ui.chat_scroll.scroll_up = 120;
    ui.pending_prepend_anchor = Some((100, 0));

    apply_prepend_anchor(&mut ui, 150, 20);
    ui.chat_scroll.total_lines = 150;
    assert_eq!(ui.chat_scroll.offset(20), 50);
    assert!(ui.pending_prepend_anchor.is_none());
}

#[test]
fn history_banner_renders_all_states_and_registers_click_target() {
    let theme = Theme::default();

    let loading = build_history_banner_line(true, false, None, true, &theme, 80).unwrap();
    let loading_text: String = loading
        .line
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(loading_text.contains("Loading older messages"));
    assert_eq!(loading.target, None);

    let err = build_history_banner_line(
        false,
        false,
        Some("Insufficient permissions"),
        true,
        &theme,
        80,
    )
    .unwrap();
    let err_text: String = err.line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(err_text.contains("Insufficient permissions"));
    assert_eq!(err.target, Some(HitTarget::LoadOlderMessages));

    let eof = build_history_banner_line(false, true, None, true, &theme, 80).unwrap();
    let eof_text: String = eof.line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(eof_text.contains("Beginning of conversation"));
    assert_eq!(eof.target, None);

    let more = build_history_banner_line(false, false, None, true, &theme, 80).unwrap();
    let more_text: String = more.line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(more_text.contains("o / H"));
    assert_eq!(more.target, Some(HitTarget::LoadOlderMessages));
}

#[test]
fn resolve_attachment_index_matches_hosted_content_segment_accurately() {
    let attachments = vec![
        AttachmentInfo {
            id: "hosted:10".into(),
            content_type: "image/png".into(),
            content_url: Some("/chats/c1/messages/m1/hostedContents/10/$value".into()),
            name: Some("image10.png".into()),
            content_json: None,
            thumbnail_url: None,
        },
        AttachmentInfo {
            id: "hosted:1".into(),
            content_type: "image/png".into(),
            content_url: Some("/chats/c1/messages/m1/hostedContents/1/$value".into()),
            name: Some("image1.png".into()),
            content_json: None,
            thumbnail_url: None,
        },
    ];

    assert_eq!(
        resolve_attachment_index(&attachments, None, Some("../hostedContents/1/$value")),
        Some(1)
    );
    assert_eq!(
        resolve_attachment_index(
            &attachments,
            None,
            Some("https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/1/$value")
        ),
        Some(1)
    );
    assert_eq!(
        resolve_attachment_index(&attachments, None, Some("../hostedContents/10/$value")),
        Some(0)
    );
}

#[test]
fn inline_hosted_content_renders_clickable_thumb_and_caption() {
    let mut msg = sample_msg("m1", None, 0);
    msg.conv_key = "chat:c1".into();
    msg.msg_key = "chat:c1|m1".into();
    msg.attachments.clear();
    msg.reactions.clear();
    msg.body_html =
        "<p>Look:</p><img src=\"https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/1/$value\">"
            .into();
    msg.body_plain = "Look:".into();

    let theme = Theme::default();
    let thumb_dims = (24u16, 16u16);
    let cell_px = (10u16, 20u16);
    let cache_key = AppState::image_cache_key(
        "m1",
        "hosted:1",
        thumb_dims.0,
        thumb_dims.1,
        cell_px,
        AppState::inline_image_bg(&theme),
    );
    let mut cache = HashMap::new();
    cache.insert(
        cache_key,
        crate::ui::app::tests::make_test_rendered_image(
            100,
            80,
            20,
            2,
            "PNG".into(),
            vec![Line::from("▀▄▀▄"), Line::from("▄▀▄▀")],
            img_preview::TerminalImageProtocol::Halfblock,
            None,
        ),
    );

    let view = ChatRender {
        messages: std::slice::from_ref(&msg),
        is_channel: false,
        selected_index: None,
    };
    let mut out = Vec::new();
    let _ranges = build_chat_body_lines(
        &mut out,
        &view,
        DensityMode::Cozy,
        None,
        "",
        None,
        None,
        None,
        &theme,
        80,
        Some(&cache),
        thumb_dims,
        cell_px,
        false,
        Vec::new(),
    );

    let thumb_lines: Vec<_> = out
        .iter()
        .filter(|l| {
            let text: String = l.line.spans.iter().map(|s| s.content.as_ref()).collect();
            text.contains("▀▄▀▄") || text.contains("click or Alt+v for HD preview")
        })
        .collect();
    assert_eq!(thumb_lines.len(), 2);
    for line in thumb_lines {
        assert_eq!(
            line.target,
            Some(HitTarget::Attachment {
                scope: MessageScope::Chat,
                msg_index: 0,
                attach_index: 0,
            })
        );
    }
}

#[test]
fn show_hrefs_toggle_appends_url_next_to_labeled_links_only() {
    let mut msg = sample_msg("m-link", None, 0);
    msg.attachments.clear();
    msg.reactions.clear();
    msg.body_html = r#"<p>Read <a href="https://example.com/guide">the guide</a> and <a href="https://bare.example.com">https://bare.example.com</a>.</p>"#.into();
    msg.body_plain = "Read the guide and https://bare.example.com.".into();

    let view = ChatRender {
        messages: std::slice::from_ref(&msg),
        is_channel: false,
        selected_index: None,
    };
    let theme = Theme::default();

    let mut hidden_out = Vec::new();
    build_chat_body_lines(
        &mut hidden_out,
        &view,
        DensityMode::Cozy,
        None,
        "",
        None,
        None,
        None,
        &theme,
        120,
        None,
        (0, 0),
        (10, 20),
        false,
        Vec::new(),
    );
    let hidden_text = plain_text(&hidden_out);
    assert!(hidden_text.contains("the guide"));
    assert!(!hidden_text.contains("(https://example.com/guide)"));

    let mut shown_out = Vec::new();
    build_chat_body_lines(
        &mut shown_out,
        &view,
        DensityMode::Cozy,
        None,
        "",
        None,
        None,
        None,
        &theme,
        120,
        None,
        (0, 0),
        (10, 20),
        true,
        Vec::new(),
    );
    let shown_text = plain_text(&shown_out);
    assert!(shown_text.contains("the guide (https://example.com/guide)"));
    assert!(!shown_text.contains("(https://bare.example.com)"));
}

#[test]
fn adaptive_card_and_plain_md_no_raw_leakage() {
    let card_json = r#"{
        "type": "AdaptiveCard",
        "body": [
            { "type": "TextBlock", "text": "**Deploy** Notice", "size": "Large", "weight": "Bolder" },
            { "type": "TextBlock", "text": "**Alert**: [Open](https://ex.com)\nLine 2" },
            { "type": "FactSet", "facts": [{ "title": "**Env**", "value": "`prod` · [Dash](https://ex.com/dash)" }] }
        ]
    }"#;
    let card_att = AttachmentInfo {
        id: "card-md-1".into(),
        content_type: crate::parser::card_in::ADAPTIVE_CARD_CONTENT_TYPE.into(),
        content_url: None,
        name: None,
        content_json: Some(card_json.into()),
        thumbnail_url: None,
    };

    let mut card_msg = sample_msg("m-card-md", None, 0);
    card_msg.attachments = vec![card_att.clone()];
    card_msg.reactions.clear();
    card_msg.body_html = "<attachment id=\"card-md-1\"></attachment>".into();
    card_msg.body_plain = String::new();

    let mut plain_md_msg = sample_msg("m-plain-md", None, 0);
    plain_md_msg.attachments.clear();
    plain_md_msg.reactions.clear();
    plain_md_msg.body_html = "Line 1\n- **item**".into();
    plain_md_msg.body_plain = "Line 1\n- **item**".into();

    // 1. Chat view rendering: 0 raw `**`, newlines preserved for both Adaptive Card and plain-text MD
    let msgs = vec![card_msg.clone(), plain_md_msg.clone()];
    let view = ChatRender {
        messages: &msgs,
        is_channel: false,
        selected_index: None,
    };
    let rendered = build_lines_with_hyperlinks(&view, &Theme::default(), 100, false);
    let text = plain_text(&rendered);
    assert!(
        !text.contains("**"),
        "raw `**` leaked in rendered chat view:\n{text}"
    );
    assert!(text.contains("Alert: Open"), "{text}");
    assert!(text.contains("Line 2"), "{text}");
    let alert_line = rendered
        .iter()
        .position(|l| {
            l.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("Alert: Open")
        })
        .expect("expected Alert: Open line");
    let line2_line = rendered
        .iter()
        .position(|l| {
            l.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("Line 2")
        })
        .expect("expected Line 2 line");
    assert!(
        line2_line > alert_line,
        "Adaptive Card newline must place Line 2 on a separate line ({alert_line} vs {line2_line})"
    );

    let plain_l1 = rendered
        .iter()
        .position(|l| {
            l.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("Line 1")
        })
        .expect("expected Line 1");
    let plain_item = rendered
        .iter()
        .position(|l| {
            let s: String = l.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.contains("• ") && s.contains("item")
        })
        .expect("expected bullet item");
    assert!(
        plain_item > plain_l1,
        "plain-text MD newline must separate Line 1 and list item ({plain_l1} vs {plain_item})"
    );

    // 2. adaptive_card_to_html renders card Markdown to HTML via pulldown-cmark
    let (_title, card_html) = crate::ui::overlays::html_preview::adaptive_card_to_html(&card_att)
        .expect("adaptive_card_to_html");
    let rendered_section = card_html.split("<details>").next().unwrap_or(&card_html);
    assert!(
        rendered_section.contains("<strong>Alert</strong>"),
        "{rendered_section}"
    );
    assert!(
        rendered_section.contains("<a href=\"https://ex.com\">Open</a>"),
        "{rendered_section}"
    );
    assert!(rendered_section.contains("Line 2"), "{rendered_section}");
    assert!(!rendered_section.contains("**"), "{rendered_section}");

    // 3. Plain-text conversion also preserves newlines and leaks 0 raw `**`
    let plain_out = crate::parser::html_and_cards_to_plain("Line 1\n- **item**", &[]);
    assert_eq!(plain_out, "Line 1\n- item");
}

#[test]
fn track_d_adaptive_card_and_connector_card_lossless_at_width_33() {
    let long_title = "첫째줄긴한글제목입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하\n둘째줄제목연속확인용긴문자열입니다테스트완료";
    let long_subtitle =
        "부제목첫줄긴한글설명입니다가나다라마바사아자차카타파하\n부제목둘째줄연속확인";
    let long_fact_val = "속성값첫줄긴한글데이터입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하\n속성값둘째줄연속확인용문자열";
    let long_body = "본문첫줄긴한글메시지입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하\n본문둘째줄연속확인용한글메시지";
    let long_action = "긴한글액션버튼라벨입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하끝";

    let adaptive_json = serde_json::json!({
        "type": "AdaptiveCard",
        "body": [
            { "type": "TextBlock", "text": long_title, "size": "Large", "weight": "Bolder" },
            { "type": "TextBlock", "text": long_subtitle, "isSubtle": true },
            { "type": "FactSet", "facts": [{ "title": "배포상태", "value": long_fact_val }] },
            { "type": "TextBlock", "text": long_body }
        ],
        "actions": [
            { "type": "Action.OpenUrl", "title": long_action, "url": "https://example.com/deploy" }
        ]
    })
    .to_string();

    let connector_json = serde_json::json!({
        "@type": "MessageCard",
        "title": long_title,
        "summary": long_subtitle,
        "sections": [{
            "facts": [{ "name": "커넥터항목", "value": long_fact_val }],
            "text": long_body
        }],
        "potentialAction": [{
            "name": long_action,
            "targets": [{ "uri": "https://example.com/logs" }]
        }]
    })
    .to_string();

    let theme = Theme::midnight_dark();

    for (kind, content_type, json) in [
        (
            "adaptive",
            crate::parser::card_in::ADAPTIVE_CARD_CONTENT_TYPE,
            adaptive_json,
        ),
        (
            "connector",
            crate::parser::card_in::CONNECTOR_CARD_CONTENT_TYPE,
            connector_json,
        ),
    ] {
        let mut msg = sample_msg("m-card", None, 0);
        msg.attachments = vec![AttachmentInfo {
            id: "card-1".into(),
            content_type: content_type.into(),
            content_url: None,
            name: None,
            content_json: Some(json),
            thumbnail_url: None,
        }];
        msg.reactions.clear();
        msg.body_html = "<attachment id=\"card-1\"></attachment>".into();
        msg.body_plain.clear();

        // Compact Medium width = 55 -> content_w = 55 - 22 = 33
        let view = ChatRender {
            messages: std::slice::from_ref(&msg),
            is_channel: false,
            selected_index: None,
        };
        let mut out = Vec::new();
        build_chat_body_lines(
            &mut out,
            &view,
            DensityMode::Compact,
            None,
            "",
            None,
            None,
            None,
            &theme,
            55,
            None,
            (0, 0),
            (10, 20),
            false,
            Vec::new(),
        );

        // Width invariant: every rendered line <= 55
        for r in &out {
            let w = line_display_width(&r.line);
            assert!(
                w <= 55,
                "{kind} card line exceeded width 55 (got {w}): {:?}",
                r.line
            );
        }

        // Collect card lines (those containing `┃ `) and verify bar + card_bg on every wrapped row
        let card_lines: Vec<&RenderedLine> = out
            .iter()
            .filter(|r| r.line.spans.iter().any(|s| s.content.as_ref() == "┃ "))
            .collect();
        assert!(
            card_lines.len() >= 10,
            "{kind} card should wrap across many lines at content_w=33, got {}",
            card_lines.len()
        );
        for cl in &card_lines {
            let bar_idx = cl
                .line
                .spans
                .iter()
                .position(|s| s.content.as_ref() == "┃ ")
                .unwrap();
            for s in &cl.line.spans[bar_idx..] {
                assert_eq!(
                    s.style.bg,
                    Some(theme.bg_card),
                    "{kind} card wrapped row missing card_bg on span {:?}",
                    s
                );
            }
        }

        // Reconstruct card text stripping rail and `┃ ` prefix; verify 100% lossless preservation
        let stripped: String = card_lines
            .iter()
            .map(|cl| {
                let bar_idx = cl
                    .line
                    .spans
                    .iter()
                    .position(|s| s.content.as_ref() == "┃ ")
                    .unwrap();
                cl.line.spans[bar_idx + 1..]
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("");

        for expected_part in [
            "첫째줄긴한글제목입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하",
            "둘째줄제목연속확인용긴문자열입니다테스트완료",
            "부제목첫줄긴한글설명입니다가나다라마바사아자차카타파하",
            "부제목둘째줄연속확인",
            "속성값첫줄긴한글데이터입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하",
            "속성값둘째줄연속확인용문자열",
            "본문첫줄긴한글메시지입니다가나다라마바사아자차카타파하가나다라마바사아자차카타파하가나다라마바사아자차카타파하",
            "본문둘째줄연속확인용한글메시지",
            long_action,
        ] {
            assert!(
                stripped.contains(expected_part),
                "{kind} card lost text at width=33:\nmissing: {expected_part}\nactual:  {stripped}"
            );
        }

        // Explicit `\n` in title and body must separate lines
        let row_texts: Vec<String> = card_lines
            .iter()
            .map(|cl| cl.line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let title_l1 = row_texts
            .iter()
            .position(|t| t.contains("첫째줄긴한글제목"))
            .unwrap();
        let title_l2 = row_texts
            .iter()
            .position(|t| t.contains("둘째줄제목연속"))
            .unwrap();
        assert!(
            title_l2 > title_l1,
            "{kind} card title newline did not split lines"
        );
        let body_l1 = row_texts
            .iter()
            .position(|t| t.contains("본문첫줄긴한글메시지"))
            .unwrap();
        let body_l2 = row_texts
            .iter()
            .position(|t| t.contains("본문둘째줄연속"))
            .unwrap();
        assert!(
            body_l2 > body_l1,
            "{kind} card body newline did not split lines"
        );
    }
}

#[test]
fn track_d_code_block_120_chars_lossless_at_width_33() {
    let long_code = "\tlet extremely_long_identifier_for_track_d_code_wrapping_test = compute_lossless_layout_result_with_korean_comment_테스트문자열완료(1234567890);";
    let blocks = vec![RichBlock::CodeBlock {
        lang: Some("rust".into()),
        code: long_code.into(),
    }];
    let theme = Theme::midnight_dark();
    let mut out = Vec::new();
    render_rich_blocks(&mut out, &blocks, "", false, None, &theme, 33, false);

    for r in &out {
        let w = line_display_width(&r.line);
        assert!(
            w <= 33,
            "CodeBlock line exceeded width 33 (got {w}): {:?}",
            r.line
        );
    }

    let code_lines: Vec<&RenderedLine> = out
        .iter()
        .filter(|r| {
            r.line
                .spans
                .first()
                .is_some_and(|s| s.content.as_ref() == "│ ")
        })
        .collect();
    assert!(
        code_lines.len() >= 4,
        "120+ char CodeBlock should wrap across >=4 lines at width 33, got {}",
        code_lines.len()
    );
    for cl in &code_lines {
        for s in &cl.line.spans {
            assert_eq!(
                s.style.bg,
                Some(theme.bg_code),
                "CodeBlock wrapped row missing code_bg: {:?}",
                s
            );
        }
    }

    let reconstructed: String = code_lines
        .iter()
        .map(|cl| {
            cl.line.spans[1..]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let expected: String = long_code.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(
        reconstructed, expected,
        "CodeBlock lost characters at width 33"
    );
}

#[test]
fn track_d_plain_text_three_lines_render_as_three_distinct_lines() {
    let raw_plain: crate::graph::client::GraphChatMessage =
        serde_json::from_value(serde_json::json!({
            "id": "m-plain-3",
            "createdDateTime": "2026-11-15T06:00:00Z",
            "from": { "user": { "id": "u1", "displayName": "Alice" } },
            "body": {
                "contentType": "text",
                "content": "첫째 줄 R&D 점검\n둘째 줄 a < b 확인\n셋째 줄 배포 완료"
            }
        }))
        .unwrap();
    let msg = crate::graph::client::normalize_chat_message("chat:c1", None, None, raw_plain);
    let view = ChatRender {
        messages: std::slice::from_ref(&msg),
        is_channel: false,
        selected_index: None,
    };
    let rendered = build_lines_with_hyperlinks(&view, &Theme::default(), 80, false);
    let row_texts: Vec<String> = rendered
        .iter()
        .map(|r| r.line.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    let l1 = row_texts
        .iter()
        .position(|t| t.contains("첫째 줄 R&D 점검"))
        .expect("missing line 1");
    let l2 = row_texts
        .iter()
        .position(|t| t.contains("둘째 줄 a < b 확인"))
        .expect("missing line 2");
    let l3 = row_texts
        .iter()
        .position(|t| t.contains("셋째 줄 배포 완료"))
        .expect("missing line 3");
    assert!(
        l1 < l2 && l2 < l3,
        "expected 3 distinct lines, got {l1}, {l2}, {l3}:\n{row_texts:#?}"
    );

    // Also test plain text without `<`/`&`
    let raw_simple: crate::graph::client::GraphChatMessage =
        serde_json::from_value(serde_json::json!({
            "id": "m-plain-simple",
            "createdDateTime": "2026-11-15T06:01:00Z",
            "from": { "user": { "id": "u1", "displayName": "Alice" } },
            "body": {
                "contentType": "text",
                "content": "Alpha line\nBeta line\nGamma line"
            }
        }))
        .unwrap();
    let simple_msg =
        crate::graph::client::normalize_chat_message("chat:c1", None, None, raw_simple);
    let simple_rendered = build_lines_with_hyperlinks(
        &ChatRender {
            messages: std::slice::from_ref(&simple_msg),
            is_channel: false,
            selected_index: None,
        },
        &Theme::default(),
        80,
        false,
    );
    let simple_rows: Vec<String> = simple_rendered
        .iter()
        .map(|r| r.line.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    let a = simple_rows
        .iter()
        .position(|t| t.contains("Alpha line"))
        .unwrap();
    let b = simple_rows
        .iter()
        .position(|t| t.contains("Beta line"))
        .unwrap();
    let g = simple_rows
        .iter()
        .position(|t| t.contains("Gamma line"))
        .unwrap();
    assert!(
        a < b && b < g,
        "expected 3 distinct lines, got {a}, {b}, {g}"
    );
}

#[test]
fn track_d_cozy_long_korean_author_and_subject_and_compact_reactions_preserve_metadata() {
    // 1. Cozy: long Korean author preserves timestamp + [URGENT] + (edited), and subject wraps losslessly
    let long_subject = "채널공지제목긴한글텍스트입니다가나다라마바사아자차카타파하배포일정안내끝";
    let mut cozy_msg = sample_msg("m-cozy", Some(long_subject), 0);
    cozy_msg.attachments.clear();
    cozy_msg.reactions.clear();
    cozy_msg.author_name = "김철수플랫폼개발본부아키텍처팀수석엔지니어".into();
    cozy_msg.importance = "urgent".into();
    cozy_msg.last_modified_at = Some("2026-11-15T06:05:00Z".into());
    cozy_msg.body_html = "본문".into();
    cozy_msg.body_plain = "본문".into();

    let expected_time = format_time(&cozy_msg.created_at);
    let cozy_lines = build_lines_with_hyperlinks(
        &ChatRender {
            messages: std::slice::from_ref(&cozy_msg),
            is_channel: true,
            selected_index: None,
        },
        &Theme::default(),
        42,
        false,
    );
    for r in &cozy_lines {
        let w = line_display_width(&r.line);
        assert!(
            w <= 42,
            "Cozy line exceeded width 42 (got {w}): {:?}",
            r.line
        );
    }
    let header_text: String = cozy_lines
        .iter()
        .find(|r| {
            let s: String = r.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.contains("[URGENT]")
        })
        .map(|r| r.line.spans.iter().map(|sp| sp.content.as_ref()).collect())
        .expect("expected Cozy header with [URGENT]");
    assert!(
        header_text.contains(&expected_time),
        "missing timestamp in {header_text}"
    );
    assert!(
        header_text.contains("[URGENT]"),
        "missing [URGENT] in {header_text}"
    );
    assert!(
        header_text.contains("(edited)"),
        "missing (edited) in {header_text}"
    );

    let subject_joined: String = cozy_lines
        .iter()
        .filter(|r| {
            let s: String = r.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.contains("◆ ") || (s.starts_with("      ") && !s.contains("본문"))
        })
        .map(|r| {
            let s: String = r.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.trim_start_matches(' ')
                .trim_start_matches("◆ ")
                .to_string()
        })
        .collect();
    assert_eq!(subject_joined, long_subject, "Cozy subject lost characters");

    // 2. Compact: many reactions preserve `↳ 3` thread pill & clickable OpenThread target
    let mut compact_msg = sample_msg("m-compact", Some(long_subject), 3);
    compact_msg.attachments.clear();
    compact_msg.body_html = "체크 부탁드립니다".into();
    compact_msg.body_plain = "체크 부탁드립니다".into();
    compact_msg.reactions = ["like", "heart", "laugh", "surprised", "sad", "angry"]
        .into_iter()
        .enumerate()
        .map(|(i, rt)| ReactionSummary {
            reaction_type: rt.into(),
            count: i + 1,
            me_reacted: i == 0,
            users: vec![],
        })
        .collect();

    let mut compact_out = Vec::new();
    build_chat_body_lines(
        &mut compact_out,
        &ChatRender {
            messages: std::slice::from_ref(&compact_msg),
            is_channel: true,
            selected_index: None,
        },
        DensityMode::Compact,
        None,
        "",
        None,
        None,
        None,
        &Theme::default(),
        55, // content_w = 33
        None,
        (0, 0),
        (10, 20),
        false,
        Vec::new(),
    );
    for r in &compact_out {
        let w = line_display_width(&r.line);
        assert!(
            w <= 55,
            "Compact line exceeded width 55 (got {w}): {:?}",
            r.line
        );
    }
    let compact_joined = plain_text(&compact_out);
    assert!(
        compact_joined.contains("↳ 3"),
        "Compact mode dropped thread pill `↳ 3` with many reactions:\n{compact_joined}"
    );
    assert!(
        compact_out.iter().any(|r| r
            .inline_targets
            .iter()
            .any(|(_, _, t)| matches!(t, HitTarget::OpenThread { msg_index: 0 }))),
        "Compact mode missing HitTarget::OpenThread for `↳ 3`"
    );
    // Verify compact subject also preserved 100%
    let stripped_compact: String = compact_out
        .iter()
        .map(|r| {
            let s: String = r.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.split_once("│ ")
                .map(|(_, rhs)| rhs)
                .unwrap_or("")
                .trim()
                .trim_start_matches("◆ ")
                .to_string()
        })
        .collect();
    assert!(
        stripped_compact.contains(long_subject),
        "Compact subject lost characters: {stripped_compact}"
    );
}

#[test]
fn rich_headings_render_without_raw_markdown_hash_prefixes() {
    use crate::models::RichSpan;
    use ratatui::style::Modifier;

    let blocks: Vec<RichBlock> = (1..=3)
        .map(|level| RichBlock::Heading {
            level,
            spans: vec![RichSpan::plain(format!("Heading level {level}"))],
        })
        .collect();
    let theme = Theme::midnight_dark();
    let mut out = Vec::new();
    render_rich_blocks(&mut out, &blocks, "  ", false, None, &theme, 60, false);

    assert_eq!(out.len(), 3);
    for (i, r) in out.iter().enumerate() {
        let text: String = r.line.spans.iter().map(|s| s.content.as_ref()).collect();
        for raw in ["# ", "## ", "### "] {
            assert!(!text.contains(raw), "heading kept raw {raw:?}: {text:?}");
        }
        assert_eq!(text, format!("  Heading level {}", i + 1));
        let body = r.line.spans.last().expect("heading text span");
        assert!(body.style.add_modifier.contains(Modifier::BOLD));
    }
    let h1 = out[0].line.spans.last().unwrap().style;
    assert!(h1.add_modifier.contains(Modifier::UNDERLINED));
    assert_eq!(h1.fg, theme.accent_style().fg);
}
