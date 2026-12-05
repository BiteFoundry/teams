use bitefoundry_html::SourceKind;
use ratatui::{backend::TestBackend, text::Line, Terminal};

use super::*;

fn rendered_text(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(feature = "html-js")]
#[test]
fn button_onclick_mutates_dom_via_keyboard_and_click_at_and_raw_toggle() {
    let html = r#"<!DOCTYPE html>
<html>
<head><title>Interactive Counter</title></head>
<body>
  <h1 id="heading">Clicks: 0</h1>
  <button id="inc" onclick="window.__c=(window.__c||0)+1; document.getElementById('heading').textContent='Clicks: '+window.__c;">Increment</button>
  <details><summary>More Info</summary><p>Secret Panel</p></details>
</body>
</html>"#;

    let mut overlay = HtmlPreviewOverlay::new(None, html.to_string());
    assert!(overlay.session.js_active);
    assert_eq!(overlay.title(), "Interactive Counter");

    let theme = HtmlPreviewOverlay::html_theme(&Theme::midnight_dark());
    let r0 = overlay.session.render(80, &theme, false);
    assert!(rendered_text(&r0.lines).contains("Clicks: 0"));
    assert!(!rendered_text(&r0.lines).contains("Secret Panel"));
    let btn = r0.controls[0].clone();
    let details = r0.controls[1].clone();

    // 1. Activate button via mouse click_at(line, col)
    let click_effs = overlay.click_at(btn.line, btn.col_start + 1);
    assert!(click_effs.contains(&HtmlEffect::DomChanged));
    let r1 = overlay.session.render(80, &theme, false);
    assert!(rendered_text(&r1.lines).contains("Clicks: 1"));

    // 2. Focus and activate via Tab + Space / Enter
    assert_eq!(overlay.handle(&Action::Input(' ')), OverlayOutcome::Handled);
    let r2 = overlay.session.render(80, &theme, false);
    assert!(rendered_text(&r2.lines).contains("Clicks: 2"));

    // 3. Tab to <details> and open with Enter
    assert_eq!(overlay.handle(&Action::Tab), OverlayOutcome::Handled);
    assert_eq!(overlay.handle(&Action::Activate), OverlayOutcome::Handled);
    let r3 = overlay.session.render(80, &theme, false);
    assert!(rendered_text(&r3.lines).contains("Secret Panel"));

    // Click details summary again via click_at to collapse
    let _ = overlay.click_at(details.line, details.col_start + 1);
    let r4 = overlay.session.render(80, &theme, false);
    assert!(!rendered_text(&r4.lines).contains("Secret Panel"));

    // 4. Toggle Raw HTML via `m` (both Input('m') and ContextMenuCurrent keymap action)
    assert_eq!(overlay.handle(&Action::Input('m')), OverlayOutcome::Handled);
    assert!(overlay.session.raw_mode);
    let raw_r = overlay.session.render(80, &theme, false);
    assert!(rendered_text(&raw_r.lines).contains("<button id=\"inc\""));

    assert_eq!(
        overlay.handle(&Action::ContextMenuCurrent),
        OverlayOutcome::Handled
    );
    assert!(!overlay.session.raw_mode);

    // 5. `o` (both Input('o') and LoadOlder keymap action) dispatches ServeHtmlPreview
    assert_eq!(
        overlay.handle(&Action::Input('o')),
        OverlayOutcome::Dispatch(Action::ServeHtmlPreview)
    );
    assert_eq!(
        overlay.handle(&Action::LoadOlder),
        OverlayOutcome::Dispatch(Action::ServeHtmlPreview)
    );

    // 6. Scroll & close
    assert_eq!(overlay.handle(&Action::Input('j')), OverlayOutcome::Handled);
    assert_eq!(overlay.session.scroll_y, 2);
    assert_eq!(overlay.handle(&Action::Input('k')), OverlayOutcome::Handled);
    assert_eq!(overlay.session.scroll_y, 0);
    assert_eq!(overlay.handle(&Action::Input('q')), OverlayOutcome::Close);
    assert_eq!(overlay.handle(&Action::CloseOverlay), OverlayOutcome::Close);
}

#[test]
fn static_html_keeps_js_inactive_and_supports_text_input_editing_and_screen_click() {
    let html = r#"<p>Search:</p><input type="text" name="q" value="ab" /><a href="https://example.com/docs">Docs</a>"#;
    let mut overlay = HtmlPreviewOverlay::new(Some("Static Doc".into()), html.into());
    assert!(!overlay.session.js_active);

    let mut ui = UiState::new();
    let area = Rect::new(0, 0, 100, 28);
    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut hitmap = HitMap::default();
    terminal
        .draw(|frame| {
            overlay.draw(frame, area, &mut ui, &mut hitmap);
        })
        .unwrap();

    let content_area = overlay.last_layout.viewport;
    assert!(content_area.width > 0);
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::HtmlToggleRaw))
        .is_some());
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::HtmlOpenBrowser))
        .is_some());
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
        .is_some());

    // Focus text input with Tab, activate to edit, type chars, finish with Enter
    overlay.handle(&Action::Tab);
    overlay.handle(&Action::Activate);
    assert!(overlay.is_editing_input());
    overlay.handle(&Action::Input('c'));
    overlay.handle(&Action::Backspace);
    overlay.handle(&Action::Input('z'));
    // Esc exits input editing rather than closing the modal
    assert_eq!(
        overlay.handle(&Action::CloseOverlay),
        OverlayOutcome::Handled
    );
    assert!(!overlay.is_editing_input());

    // Click the link via screen coordinates
    let theme = HtmlPreviewOverlay::html_theme(&ui.theme);
    let link_ctrl = overlay
        .session
        .render(content_area.width, &theme, false)
        .controls[1]
        .clone();
    let screen_x = content_area.x + link_ctrl.col_start + 1;
    let screen_y = content_area.y + (link_ctrl.line as u16);
    assert_eq!(
        overlay.handle_screen_click(screen_x, screen_y),
        OverlayOutcome::Dispatch(Action::OpenUrl("https://example.com/docs".to_string()))
    );
}

#[test]
fn adaptive_card_message_builds_interactive_html() {
    let card_json = r#"{
        "type": "AdaptiveCard",
        "body": [
            { "type": "TextBlock", "text": "Deploy Approval", "size": "Large", "weight": "Bolder" },
            { "type": "FactSet", "facts": [{ "title": "Env", "value": "Prod" }] }
        ],
        "actions": [
            { "type": "Action.OpenUrl", "title": "View Pipeline", "url": "https://ci.example.com/123" }
        ]
    }"#;
    let msg = MessageItem {
        msg_key: "chat:c1|m-card".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m-card".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "DeployBot".into(),
        is_me: false,
        created_at: "2026-11-20T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: "<attachment id=\"card-1\"></attachment>".into(),
        body_plain: String::new(),
        attachments: vec![AttachmentInfo {
            id: "card-1".into(),
            content_type: card_in::ADAPTIVE_CARD_CONTENT_TYPE.into(),
            content_url: None,
            name: None,
            content_json: Some(card_json.into()),
            thumbnail_url: None,
        }],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    };

    let mut overlay = HtmlPreviewOverlay::from_teams_message(&msg).unwrap();
    assert_eq!(overlay.title(), "Deploy Approval");
    assert!(overlay.raw_html().contains("https://ci.example.com/123"));
    assert!(overlay.raw_html().contains("Prod"));

    let theme = HtmlPreviewOverlay::html_theme(&Theme::midnight_dark());
    let rendered = overlay.session.render(80, &theme, false);
    let text = rendered_text(&rendered.lines);
    assert!(text.contains("Deploy Approval"));
    assert!(text.contains("Prod"));
    assert!(text.contains("View Pipeline"));
}

#[cfg(all(feature = "svg-graphics", feature = "html-js"))]
#[test]
fn inline_svg_renders_halfblocks_in_slot_and_preserves_button_click_coordinates() {
    use crate::img_preview::{self, TerminalImageProtocol};

    let html = r##"<!DOCTYPE html>
<html>
<body>
  <p>Chart Report</p>
  <svg width="80" height="40"><rect width="80" height="40" fill="#e11d48"/></svg>
  <button id="act" onclick="alert('clicked-below-svg')">Approve</button>
</body>
</html>"##;

    let mut overlay = HtmlPreviewOverlay::new(Some("SVG Report".into()), html.into());
    let mut ui = UiState::new();
    ui.graphics_caps = img_preview::TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Halfblock,
        cell_px: (8, 16),
        cell_px_exact: true,
    };

    let area = Rect::new(0, 0, 100, 32);
    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut hitmap = HitMap::default();
    terminal
        .draw(|frame| {
            overlay.draw(frame, area, &mut ui, &mut hitmap);
        })
        .unwrap();

    let content_area = overlay.last_layout.viewport;
    assert!(content_area.width > 0 && content_area.height > 0);
    let html_theme = HtmlPreviewOverlay::html_theme(&ui.theme);
    let rendered = overlay
        .session
        .render(content_area.width, &html_theme, ui.show_hrefs);
    assert_eq!(rendered.graphics.len(), 1);
    let graphic = &rendered.graphics[0];
    assert!(graphic.line_count >= 1);

    // Reserved graphic slot must contain Halfblock '▀' glyphs in the rendered TestBackend buffer.
    let buf = terminal.backend().buffer();
    let mut halfblock_cells = 0usize;
    for doc_line in graphic.line_start..graphic.line_start + graphic.line_count {
        let screen_y = content_area.y + (doc_line as u16);
        if screen_y < content_area.bottom() {
            for x in content_area.left()..content_area.right() {
                if buf[(x, screen_y)].symbol() == "▀" {
                    halfblock_cells += 1;
                }
            }
        }
    }
    assert!(
        halfblock_cells > 0,
        "expected Halfblock '▀' glyphs in reserved SVG slot lines {}..{}",
        graphic.line_start,
        graphic.line_start + graphic.line_count
    );

    // Button located below the SVG must still hit accurately via click_at(line, col) & screen click.
    let btn = rendered
        .controls
        .iter()
        .find(|c| c.label.contains("Approve"))
        .expect("expected Approve button control")
        .clone();
    assert!(
        btn.line >= graphic.line_start + graphic.line_count,
        "button line {} must be below SVG slot end {}",
        btn.line,
        graphic.line_start + graphic.line_count
    );
    let effects = overlay.click_at(btn.line, btn.col_start + 1);
    assert!(
        effects.contains(&HtmlEffect::Toast("clicked-below-svg".to_string())),
        "expected button click toast, got {effects:?}"
    );

    // Also verify pixel protocol (Sixel) pushes PendingPixelGraphic and marks skip on active frame.
    ui.graphics_caps.protocol = TerminalImageProtocol::Sixel;
    ui.pending_pixel_graphics.clear();
    ui.active_pixel_graphics.clear();
    terminal
        .draw(|frame| {
            overlay.draw(frame, area, &mut ui, &mut hitmap);
        })
        .unwrap();
    assert_eq!(ui.pending_pixel_graphics.len(), 1);
    let pg = ui.pending_pixel_graphics[0].clone();
    assert_eq!(pg.protocol, TerminalImageProtocol::Sixel);
    assert!(pg
        .payload
        .as_deref()
        .is_some_and(|p| p.starts_with("\x1bP")));

    ui.active_pixel_graphics = vec![(pg.cache_key.clone(), pg.rect, pg.protocol)];
    let mut skipped = 0usize;
    terminal
        .draw(|frame| {
            ui.pending_pixel_graphics.clear();
            overlay.draw(frame, area, &mut ui, &mut hitmap);
            let b = frame.buffer_mut();
            for y in pg.rect.top()..pg.rect.bottom() {
                for x in pg.rect.left()..pg.rect.right() {
                    if b[(x, y)].diff_option == ratatui::buffer::CellDiffOption::Skip {
                        skipped += 1;
                    }
                }
            }
        })
        .unwrap();
    assert_eq!(
        skipped,
        (pg.rect.width as usize) * (pg.rect.height as usize)
    );
}

#[tokio::test]
async fn markdown_attachment_preview_icon_dispatch_raw_toggle_and_serve_html() {
    use crate::ui::hitmap::MessageScope;
    use crate::ui::overlays::attachments::{AttachmentRow, AttachmentsState};
    use crate::ui::overlays::Overlay;

    // 1. Both text/markdown and application/octet-stream fallback for README.md show [MD]
    let md_mime_att = AttachmentInfo {
        id: "md-1".into(),
        content_type: "text/markdown".into(),
        content_url: Some("https://contoso.sharepoint.com/README.md".into()),
        name: Some("README.md".into()),
        content_json: None,
        thumbnail_url: None,
    };
    let md_octet_att = AttachmentInfo {
        id: "md-2".into(),
        content_type: "application/octet-stream".into(),
        content_url: Some("https://contoso.sharepoint.com/README.md".into()),
        name: Some("README.md".into()),
        content_json: None,
        thumbnail_url: None,
    };
    assert!(HtmlPreviewOverlay::is_markdown_attachment(&md_mime_att));
    assert!(HtmlPreviewOverlay::is_previewable_markup_attachment(
        &md_mime_att
    ));
    assert!(HtmlPreviewOverlay::is_markdown_attachment(&md_octet_att));
    assert!(HtmlPreviewOverlay::is_previewable_markup_attachment(
        &md_octet_att
    ));

    let row_mime = AttachmentRow {
        scope: MessageScope::Chat,
        msg_index: 0,
        attach_index: 0,
        name: "README.md".into(),
        content_type: "text/markdown".into(),
        author_name: "Alice".into(),
    };
    let row_octet = AttachmentRow {
        scope: MessageScope::Chat,
        msg_index: 0,
        attach_index: 1,
        name: "README.md".into(),
        content_type: "application/octet-stream".into(),
        author_name: "Alice".into(),
    };
    assert_eq!(row_mime.icon(), "[MD]");
    assert_eq!(row_octet.icon(), "[MD]");

    // 2. AttachmentsState dispatches PreviewAttachment on Enter and v for .md rows
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    app.active_conv_key = Some("chat:c1".into());
    app.messages.push(MessageItem {
        msg_key: "chat:c1|m-md".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m-md".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-25T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: String::new(),
        body_plain: String::new(),
        attachments: vec![md_mime_att, md_octet_att],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    });

    let mut tray = AttachmentsState { selected: 1 };
    assert_eq!(
        tray.handle(&Action::Activate, &app),
        OverlayOutcome::CloseAndDispatch(Action::PreviewAttachment {
            scope: MessageScope::Chat,
            msg_index: 0,
            attach_index: 0,
        })
    );
    tray.selected = 2;
    assert_eq!(
        tray.handle(&Action::Input('v'), &app),
        OverlayOutcome::CloseAndDispatch(Action::PreviewAttachment {
            scope: MessageScope::Chat,
            msg_index: 0,
            attach_index: 1,
        })
    );
    assert_eq!(
        tray.handle(&Action::OpenImagePreview, &app),
        OverlayOutcome::CloseAndDispatch(Action::PreviewAttachment {
            scope: MessageScope::Chat,
            msg_index: 0,
            attach_index: 1,
        })
    );

    // 3. Loading sniffed Markdown bytes opens Overlay::HtmlPreview with SourceKind::Markdown
    let raw_md = "# Title\n\n**bold** | [link](https://example.com)";
    let sniffed_kind = bitefoundry_html::sniff_content_kind(
        Some("application/octet-stream"),
        Some("README.md"),
        Some(raw_md.as_bytes()),
    );
    assert_eq!(sniffed_kind, ContentKind::Markdown);

    app.html_fetch_seq = 1;
    app.handle_ui_msg(
        &mut ui,
        crate::ui::app::UiMsg::HtmlAttachmentLoaded {
            req_seq: 1,
            conv_key: Some("chat:c1".into()),
            title: "README.md".into(),
            html: raw_md.into(),
            kind: sniffed_kind,
        },
    );
    let Some(Overlay::HtmlPreview(overlay)) = ui.overlays.last_mut() else {
        panic!("expected Overlay::HtmlPreview to be opened for .md attachment");
    };
    assert_eq!(overlay.session.source_kind(), SourceKind::Markdown);
    assert!(!overlay.session.js_active);
    assert_eq!(overlay.title(), "README.md");

    let theme = HtmlPreviewOverlay::html_theme(&Theme::midnight_dark());
    let rendered = overlay.session.render(80, &theme, false);
    let text = rendered_text(&rendered.lines);
    assert!(
        text.contains("Title"),
        "rendered markdown missing title:\n{text}"
    );
    assert!(
        text.contains("bold"),
        "rendered markdown missing bold text:\n{text}"
    );
    assert!(
        text.contains("link"),
        "rendered markdown missing link text:\n{text}"
    );
    assert!(
        !text.contains("**"),
        "raw ** leaked in rendered markdown:\n{text}"
    );

    // 4. `r` toggles raw mode showing `# Title`
    assert_eq!(overlay.handle(&Action::Input('r')), OverlayOutcome::Handled);
    assert!(overlay.session.raw_mode);
    let raw_rendered = overlay.session.render(80, &theme, false);
    let raw_text = rendered_text(&raw_rendered.lines);
    assert!(
        raw_text.contains("# Title"),
        "raw mode must show `# Title`, got:\n{raw_text}"
    );

    // 5. `serve_html()` produces valid standalone HTML document
    let served = overlay.serve_html();
    assert!(
        served.contains("<!DOCTYPE html>") || served.contains("<html"),
        "serve_html() must return valid HTML document:\n{served}"
    );
    assert!(served.contains("<strong>bold</strong>"), "{served}");
    assert!(served.contains("https://example.com"), "{served}");
    assert!(!served.contains("**bold**"), "{served}");

    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[test]
fn copy_raw_uses_original_html_and_markdown_source() {
    for (mut overlay, source) in [
        (
            HtmlPreviewOverlay::new(None, "<p>source</p>".into()),
            "<p>source</p>",
        ),
        (
            HtmlPreviewOverlay::new_markdown(None, "**source**".into()),
            "**source**",
        ),
    ] {
        assert!(
            matches!(overlay.handle(&Action::Input('y')), OverlayOutcome::Dispatch(Action::CopyText(text)) if text == source)
        );
    }
}
