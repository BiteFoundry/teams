use super::composer::{format_osc52_sequence, save_pasted_png_in_dir};
use super::messages::open_url_decision;
use super::*;
use crate::models::ConversationTarget;
use crate::safe_text::is_openable_url;
use crate::sync::SyncCommand;
use crate::ui::hitmap::{ButtonId, HitTarget};
use crate::ui::nav_pane::{self, NavRow};
use crate::ui::overlays::html_preview::HtmlPreviewOverlay;
use crate::ui::overlays::image_preview::ImagePreviewOverlay;

#[test]
fn open_url_sink_allows_only_http_https_and_mailto() {
    for ok in [
        "https://x",
        "HTTP://x",
        "https://example.com/docs?q=1#frag",
        "  https://example.com  ",
        "mailto:a@b",
        "MAILTO:team@example.com?subject=hi",
    ] {
        assert!(is_openable_url(ok), "{ok:?} should open");
        assert_eq!(open_url_decision(ok), Ok(()));
    }
    for blocked in [
        "file:///c:/x",
        "javascript:alert(1)",
        "ms-msdt:/id PCWDiagnostic",
        "search-ms:query=x",
        "vscode://file/c:/x",
        r"\\srv\share\a.exe",
        r"C:\a.exe",
        "/usr/bin/true",
        "",
        "   ",
        "https://",
        "http://",
        "https:",
        "https:/x",
        "https:x",
        "mailto:",
        "example.com",
        "httpsx://example.com",
        "ht\ttps://example.com",
        "https://exa\nmple.com",
    ] {
        assert!(!is_openable_url(blocked), "{blocked:?} must be blocked");
        assert_eq!(
            open_url_decision(blocked),
            Err("Blocked link with unsupported scheme")
        );
    }
}

#[test]
fn format_osc52_sequence_plain_and_tmux() {
    assert_eq!(format_osc52_sequence("", false), "\x1b]52;c;\x07");
    assert_eq!(format_osc52_sequence("f", false), "\x1b]52;c;Zg==\x07");
    assert_eq!(format_osc52_sequence("fo", false), "\x1b]52;c;Zm8=\x07");
    assert_eq!(format_osc52_sequence("foo", false), "\x1b]52;c;Zm9v\x07");
    assert_eq!(
        format_osc52_sequence("hello", false),
        "\x1b]52;c;aGVsbG8=\x07"
    );
    assert_eq!(
        format_osc52_sequence("hello", true),
        "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\"
    );
}

#[test]
fn format_osc52_sequence_caps_oversized_utf8_cleanly() {
    // 3-byte Korean char repeated to exceed 74,994 bytes.
    let big = "가".repeat(30_000);
    let seq = format_osc52_sequence(&big, false);
    assert!(seq.starts_with("\x1b]52;c;"));
    assert!(seq.ends_with('\x07'));
    // 74,994 raw bytes -> 99,992 base64 bytes + 8 bytes framing = 100,000 bytes.
    assert!(seq.len() <= 100_000);
}

fn test_app_and_ui() -> (AppState, UiState) {
    let cfg = crate::config::AppConfig::default();
    let auth = crate::auth::AuthManager::from_tokens(
        cfg.clone(),
        crate::auth::StoredTokens {
            access_token: "test-token".into(),
            refresh_token: None,
            expires_at: 9_999_999_999,
            client_id: "test-client".into(),
            tenant_id: "test-tenant".into(),
            user_id: Some("u-test".into()),
            user_display_name: Some("Test User".into()),
            user_email: Some("test@example.com".into()),
            auth_mode: "access_token".into(),
        },
    );
    let graph = crate::graph::GraphClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = crate::storage::Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let sync_ctrl =
        crate::sync::spawn_sync_engine(cfg.clone(), graph.clone(), storage.clone(), event_tx);
    let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = AppState::new(cfg.clone(), auth, graph, storage, sync_ctrl, ui_tx);
    let ui = UiState::from_config(&cfg);
    (app, ui)
}

// T0-3: HTML preview in an empty chat underflowed `messages.len() - 1` and panicked.
#[tokio::test]
async fn regression_t0_3_html_preview_in_empty_chat_shows_toast() {
    let (mut app, mut ui) = test_app_and_ui();
    assert!(app.messages.is_empty());
    dispatch(Action::OpenHtmlPreview, &mut app, &mut ui);
    assert_eq!(
        ui.toasts.current().map(|t| t.message.as_str()),
        Some("No message selected for HTML preview")
    );
}

// TEAMS-25: a search hit that is cached but older than the 80-row window.
#[tokio::test]
async fn regression_teams_25_jump_to_search_hit_outside_window() {
    let (mut app, mut ui) = test_app_and_ui();
    let base = chrono::DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z").unwrap();
    let ts = |i: usize| {
        (base + chrono::Duration::minutes(i as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let id = |i: usize| format!("m{i:04}");
    let seed = |app: &AppState, conv: &str, count: usize| {
        let msgs: Vec<crate::models::MessageItem> = (0..count)
            .map(|i| crate::models::MessageItem {
                msg_key: crate::models::MessageItem::make_msg_key(conv, &id(i)),
                conv_key: conv.to_string(),
                msg_id: id(i),
                parent_msg_id: None,
                reply_to_id: None,
                reply_to_author: None,
                reply_to_preview: None,
                subject: None,
                author_id: Some("u2".to_string()),
                author_name: "Alice".to_string(),
                is_me: false,
                created_at: ts(i),
                last_modified_at: None,
                deleted: false,
                importance: "normal".to_string(),
                message_type: "message".to_string(),
                body_html: "<p>body</p>".to_string(),
                body_plain: "body".to_string(),
                attachments: Vec::new(),
                mentions: Vec::new(),
                reactions: Vec::new(),
                reply_count: 0,
                web_url: None,
                etag: None,
            })
            .collect();
        app.storage.upsert_messages(&msgs).unwrap();
    };
    let hit = |conv: &str, msg_id: String, created_at: String| crate::models::SearchHit {
        conv_key: conv.to_string(),
        conv_title: "Chat".to_string(),
        kind: crate::models::ConversationKind::OneOnOne,
        msg_id,
        parent_msg_id: None,
        author_name: "Alice".to_string(),
        created_at,
        snippet: "body".to_string(),
    };
    seed(&app, "chat:c1", 300);
    seed(&app, "chat:deep", 700);
    app.search_results = vec![
        hit("chat:c1", id(290), ts(290)),
        hit("chat:c1", id(10), ts(10)),
        hit("chat:deep", id(5), ts(5)),
        hit("chat:deep", "not-cached".to_string(), ts(3)),
    ];

    // In-window hit: selected in place, window untouched.
    dispatch(Action::JumpToSearchHit(0), &mut app, &mut ui);
    assert_eq!(app.messages.len(), 80);
    assert_eq!(ui.chat_scroll.selected_idx, Some(70));
    assert!(ui.pending_reveal_selection);

    // Out-of-window hit: the cached span down to the hit is loaded and the hit selected.
    dispatch(Action::JumpToSearchHit(1), &mut app, &mut ui);
    assert_eq!(app.messages.len(), 290);
    assert_eq!(app.messages[0].msg_id, id(10));
    assert_eq!(ui.chat_scroll.selected_idx, Some(0));
    assert!(app
        .messages
        .windows(2)
        .all(|w| w[0].created_at < w[1].created_at));
    assert!(ui.pending_reveal_selection);

    // Beyond the span cap: nothing is loaded, the user is told what to do.
    ui.toasts.clear();
    dispatch(Action::JumpToSearchHit(2), &mut app, &mut ui);
    assert_eq!(app.active_conv_key.as_deref(), Some("chat:deep"));
    assert_eq!(app.messages.len(), 80);
    assert_eq!(ui.chat_scroll.selected_idx, None);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.contains("outside the loaded history")));

    // A hit whose row is not in the cache: same message, no panic.
    ui.toasts.clear();
    dispatch(Action::JumpToSearchHit(3), &mut app, &mut ui);
    assert_eq!(app.messages.len(), 80);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.contains("outside the loaded history")));

    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[tokio::test]
async fn composer_scroll_paths_keep_composer_focus() {
    let (mut app, mut ui) = test_app_and_ui();
    ui.set_focus(Focus::Composer);
    ui.chat_scroll.area = ratatui::layout::Rect::new(0, 0, 80, 20);
    ui.chat_scroll.total_lines = 100;

    // Path 1: PageUp / PageDown
    dispatch(Action::ScrollPageUp, &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Composer);
    assert_eq!(ui.chat_scroll.scroll_up, 10);
    assert!(!ui.chat_scroll.follow_tail);

    dispatch(Action::ScrollPageDown, &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Composer);
    assert_eq!(ui.chat_scroll.scroll_up, 0);
    assert!(ui.chat_scroll.follow_tail);

    // Path 2: Ctrl+Up / Ctrl+Down even with multiline text
    ui.composer.load_text("line1\nline2");
    dispatch(Action::ScrollUp, &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Composer);
    assert_eq!(ui.chat_scroll.scroll_up, 3);

    // Path 3: Up/Down when composer has text moves cursor, NOT stream scroll
    let cursor_before = ui.composer.cursor();
    dispatch(Action::CursorUp, &mut app, &mut ui);
    assert!(ui.composer.cursor() < cursor_before);
    assert_eq!(ui.chat_scroll.scroll_up, 3);

    // Path 3b: Up/Down when composer has NO text scrolls stream, keeping Focus::Composer
    ui.composer.load_text("");
    dispatch(Action::CursorUp, &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Composer);
    assert_eq!(ui.chat_scroll.scroll_up, 6);

    dispatch(Action::CursorDown, &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Composer);
    assert_eq!(ui.chat_scroll.scroll_up, 3);

    // Overscrolling past the top clamps to max_off (80), so a single wheel-down immediately moves.
    for _ in 0..40 {
        dispatch(
            Action::MouseScroll {
                delta: -3,
                column: 10,
                row: 10,
            },
            &mut app,
            &mut ui,
        );
    }
    assert_eq!(ui.chat_scroll.scroll_up, 80);
    dispatch(
        Action::MouseScroll {
            delta: 3,
            column: 10,
            row: 10,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.chat_scroll.scroll_up, 77);
    assert_eq!(ui.chat_scroll.offset(20), 3);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn ctrl_c_confirms_exit_with_a_subject_only_draft() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, mut ui) = test_app_and_ui();
    ui.set_focus(Focus::Chat);
    assert!(ui.composer.is_empty());
    ui.composer.subject = "Release status".into();
    assert!(!ui.composer.is_empty());

    let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let action = crate::ui::event::resolve_key_with_leader(key, &mut ui).unwrap();
    assert_eq!(action, Action::QuitConfirm);
    assert!(!dispatch(action, &mut app, &mut ui));
    assert_eq!(ui.overlays.last().unwrap().kind(), OverlayKind::Confirm);
    assert!(dispatch(Action::Activate, &mut app, &mut ui));

    ui.set_focus(Focus::Composer);
    assert_eq!(
        crate::ui::event::resolve_key_with_leader(key, &mut ui),
        Some(Action::Copy)
    );
    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn quit_confirm_opens_modal_when_draft_nonempty_and_overlay_body_blocks_dismiss() {
    let (mut app, mut ui) = test_app_and_ui();
    ui.composer.load_text("unsent draft");
    let should_quit = dispatch(Action::QuitConfirm, &mut app, &mut ui);
    assert!(!should_quit);
    assert_eq!(ui.overlays.len(), 1);
    assert_eq!(ui.overlays[0].kind(), OverlayKind::Confirm);

    ui.hitmap.clear();
    ui.hitmap.add(
        ratatui::layout::Rect::new(10, 5, 40, 8),
        HitTarget::OverlayBody,
    );
    // Clicking inside OverlayBody keeps modal open
    assert!(!dispatch(
        Action::Click { column: 15, row: 7 },
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.overlays.len(), 1);

    // Clicking outside closes modal
    assert!(!dispatch(
        Action::Click { column: 0, row: 0 },
        &mut app,
        &mut ui
    ));
    assert!(ui.overlays.is_empty());

    // Empty composer exits immediately on Ctrl+Q
    ui.composer.load_text("");
    assert!(dispatch(Action::QuitConfirm, &mut app, &mut ui));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn narrow_bar_buttons_and_thread_composer_click_targets() {
    let (mut app, mut ui) = test_app_and_ui();
    ui.term_width = 140;
    ui.thread_drawer_open = true;
    ui.composer_target_thread = true;
    app.active_thread = Some(crate::models::ThreadView {
        conv_key: "chan:t1:c1".to_string(),
        root: crate::models::MessageItem {
            msg_key: "chan:t1:c1|r1".to_string(),
            conv_key: "chan:t1:c1".to_string(),
            msg_id: "r1".to_string(),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: None,
            author_name: "Alice".to_string(),
            is_me: false,
            created_at: "2026-11-18T00:00:00Z".to_string(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: String::new(),
            body_plain: "hi".to_string(),
            attachments: vec![],
            mentions: vec![],
            reactions: vec![],
            reply_count: 0,
            web_url: None,
            etag: None,
        },
        replies: vec![],
    });

    ui.hitmap.clear();
    ui.hitmap.add(
        ratatui::layout::Rect::new(80, 30, 40, 5),
        HitTarget::ThreadComposer,
    );
    dispatch(
        Action::Click {
            column: 90,
            row: 32,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.composer_target_thread);
    assert_eq!(ui.focus(), Focus::Composer);

    dispatch(
        Action::SelectNarrowPane(NarrowPane::List),
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.narrow_pane, NarrowPane::List);
    assert_eq!(ui.focus(), Focus::Nav);

    dispatch(
        Action::SelectNarrowPane(NarrowPane::Chat),
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.narrow_pane, NarrowPane::Chat);
    assert_eq!(ui.focus(), Focus::Composer);

    dispatch(
        Action::SelectNarrowPane(NarrowPane::Thread),
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.narrow_pane, NarrowPane::Thread);
    assert_eq!(ui.focus(), Focus::Thread);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn image_preview_cycle_protocol_dispatch_and_ui_draw_integration() {
    use crate::img_preview::TerminalImageProtocol;
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    ui.term_width = 100;
    ui.term_height = 30;
    ui.graphics_caps.protocol = TerminalImageProtocol::Halfblock;

    let msg = crate::models::MessageItem {
        msg_key: "chat:c1|m-img".to_string(),
        conv_key: "chat:c1".to_string(),
        msg_id: "m-img".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".to_string(),
        is_me: false,
        created_at: "2026-11-18T00:00:00Z".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: String::new(),
        body_plain: String::new(),
        attachments: vec![crate::models::AttachmentInfo {
            id: "att-1".to_string(),
            content_type: "image/png".to_string(),
            content_url: None,
            name: Some("pic.png".to_string()),
            content_json: None,
            thumbnail_url: None,
        }],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    };
    let overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(0)).unwrap();
    let fit = overlay.fit_box(ui.term_width, ui.term_height);
    ui.push_overlay(Overlay::ImagePreview(overlay));

    // Pressing 'p' cycles protocol from Halfblock -> next_manual() and queues LoadPreviewImage.
    let expected_next = TerminalImageProtocol::Halfblock.next_manual();
    assert!(!dispatch(Action::Input('p'), &mut app, &mut ui));
    assert_eq!(ui.graphics_caps.protocol, expected_next);

    // Cache a pixel payload for the new protocol and verify ui::draw populates pending_pixel_graphic.
    let key = AppState::preview_image_cache_key(
        "m-img",
        "att-1",
        fit.view_cols,
        fit.view_rows,
        fit.zoom_pct,
        ui.graphics_caps.cell_px,
        expected_next,
    );
    app.insert_image_cache(
        key.clone(),
        crate::ui::app::tests::make_test_rendered_image(
            100,
            80,
            20,
            8,
            "PNG".to_string(),
            Vec::new(),
            expected_next,
            Some("PIXEL_PAYLOAD".to_string()),
        ),
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();
    assert_eq!(
        ui.pending_pixel_graphics
            .first()
            .map(|p| (&p.cache_key, p.protocol)),
        Some((&key, expected_next))
    );

    // Closing overlay resets pending_pixel_graphics to empty on the next ui::draw.
    assert!(!dispatch(Action::CloseOverlay, &mut app, &mut ui));
    terminal
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();
    assert!(ui.pending_pixel_graphics.is_empty());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn click_attachment_opens_preview_for_hosted_image_and_downloads_for_pdf() {
    let (mut app, mut ui) = test_app_and_ui();
    app.messages = vec![
        crate::models::MessageItem {
            msg_key: "chat:c1|m1".to_string(),
            conv_key: "chat:c1".to_string(),
            msg_id: "m1".to_string(),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: None,
            author_name: "Alice".to_string(),
            is_me: false,
            created_at: "2026-11-18T00:00:00Z".to_string(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: "<p>Look:</p><img src=\"https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/1/$value\">".to_string(),
            body_plain: "Look:".to_string(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            reactions: Vec::new(),
            reply_count: 0,
            web_url: None,
            etag: None,
        },
        crate::models::MessageItem {
            msg_key: "chat:c1|m2".to_string(),
            conv_key: "chat:c1".to_string(),
            msg_id: "m2".to_string(),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: None,
            author_name: "Bob".to_string(),
            is_me: false,
            created_at: "2026-11-18T00:01:00Z".to_string(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: String::new(),
            body_plain: String::new(),
            attachments: vec![crate::models::AttachmentInfo {
                id: "att-pdf".to_string(),
                content_type: "application/pdf".to_string(),
                content_url: Some("https://contoso.sharepoint.com/report.pdf".to_string()),
                name: Some("report.pdf".to_string()),
                content_json: None,
                thumbnail_url: None,
            }],
            mentions: Vec::new(),
            reactions: Vec::new(),
            reply_count: 0,
            web_url: None,
            etag: None,
        },
    ];

    ui.hitmap.clear();
    ui.hitmap.add_line(
        2,
        5,
        20,
        HitTarget::Attachment {
            scope: MessageScope::Chat,
            msg_index: 0,
            attach_index: 0,
        },
    );
    ui.hitmap.add_line(
        2,
        8,
        20,
        HitTarget::Attachment {
            scope: MessageScope::Chat,
            msg_index: 1,
            attach_index: 0,
        },
    );

    // Clicking inline hosted image attachment opens Overlay::ImagePreview focused on hosted:1.
    assert!(!dispatch(
        Action::Click { column: 4, row: 5 },
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.chat_scroll.selected_idx, Some(0));
    assert_eq!(ui.attach_index, 0);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p))
            if p.items.len() == 1 && p.current().is_some_and(|t| t.att_id() == "hosted:1")
    ));

    // Close preview, then click a PDF attachment -> triggers download instead of ImagePreview.
    ui.overlays.clear();
    assert!(!dispatch(
        Action::Click { column: 4, row: 8 },
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.chat_scroll.selected_idx, Some(1));
    assert!(ui.overlays.is_empty());
    assert!(ui
        .tasks
        .first_running()
        .is_some_and(|t| t.label.contains("Download: report.pdf")));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[test]
fn alt_v_in_composer_maps_to_open_image_preview() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let keymap = crate::ui::keymap::Keymap::default_teams();
    let action = crate::ui::event::key_to_action(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::ALT),
        Focus::Composer,
        &keymap,
        true,
    );
    assert_eq!(action, Some(Action::OpenImagePreview));
}

#[test]
fn save_pasted_png_in_dir_writes_valid_png_file() {
    let dir = tempfile::tempdir().unwrap();
    let rgba = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let (path, png_bytes) =
        save_pasted_png_in_dir(dir.path(), 2, 2, rgba, 1_700_000_000_123).unwrap();
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("teams-pasted-1700000000123.png")
    );
    assert!(path.exists());
    assert_eq!(std::fs::read(&path).unwrap(), png_bytes);
    let decoded = image::load_from_memory(&png_bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (2, 2));
}

#[tokio::test]
async fn toggle_show_hrefs_and_open_links_dispatch() {
    let (mut app, mut ui) = test_app_and_ui();
    assert!(!ui.show_hrefs);
    assert!(!dispatch(Action::ToggleShowHrefs, &mut app, &mut ui));
    assert!(ui.show_hrefs);
    assert!(!dispatch(Action::ToggleShowHrefs, &mut app, &mut ui));
    assert!(!ui.show_hrefs);

    app.messages.push(crate::models::MessageItem {
        msg_key: "chat:c1|m-links".to_string(),
        conv_key: "chat:c1".to_string(),
        msg_id: "m-links".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".to_string(),
        is_me: false,
        created_at: "2026-11-18T00:00:00Z".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: r#"<p>Check <a href="https://example.com/pr/42">PR #42</a></p>"#.to_string(),
        body_plain: "Check PR #42".to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    });
    ui.set_focus(Focus::Chat);
    ui.chat_scroll.selected_idx = Some(0);

    assert!(!dispatch(Action::OpenLinks, &mut app, &mut ui));
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::Links(l)) if l.links.len() == 1 && l.links[0].url == "https://example.com/pr/42"
    ));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wired_buttons_register_in_hitmap_and_dispatch_on_click() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let ch_target = ConversationTarget::Channel {
        team_id: "t1".into(),
        channel_id: "ch1".into(),
    };
    app.conversations.push(crate::models::ConversationSummary {
        conv_key: "channel:t1:ch1".into(),
        target: ch_target.clone(),
        kind: crate::models::ConversationKind::Channel,
        team_id: Some("t1".into()),
        team_name: Some("Engineering".into()),
        title: "General".into(),
        topic: None,
        unread_count: 0,
        last_read_at: None,
        last_msg_id: None,
        last_msg_author: None,
        last_msg_preview: None,
        last_updated_at: None,
        pinned: false,
        peer_user_id: None,
        web_url: None,
    });
    app.active_conv_key = Some("channel:t1:ch1".into());
    app.active_target = Some(ch_target);
    app.messages.push(crate::models::MessageItem {
        msg_key: "channel:t1:ch1|m1".into(),
        conv_key: "channel:t1:ch1".into(),
        msg_id: "m1".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-18T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: String::new(),
        body_plain: "Here is a screenshot".into(),
        attachments: vec![crate::models::AttachmentInfo {
            id: "att-1".into(),
            content_type: "image/png".into(),
            content_url: None,
            name: Some("shot.png".into()),
            content_json: None,
            thumbnail_url: None,
        }],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    });
    ui.set_focus(Focus::Chat);

    // Draw Wide layout (140x40) and verify SendFile, Settings, Presence, SubjectToggle, ImagePreview
    let mut wide_term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    wide_term
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();

    let click_btn = |btn: ButtonId, app: &mut AppState, ui: &mut UiState| {
        let rect = ui
            .hitmap
            .region_of(HitTarget::Button(btn))
            .unwrap_or_else(|| panic!("expected ButtonId::{btn:?} in hitmap"));
        dispatch(
            Action::Click {
                column: rect.x,
                row: rect.y,
            },
            app,
            ui,
        );
    };

    // 1. SendFile -> opens PathInput overlay
    click_btn(ButtonId::SendFile, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::PathInput)
    );
    ui.close_top_overlay();

    // 2. Settings -> opens Settings overlay
    click_btn(ButtonId::Settings, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::Settings)
    );
    ui.close_top_overlay();

    // 3. Presence -> opens Presence overlay
    click_btn(ButtonId::Presence, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::Presence)
    );
    ui.close_top_overlay();

    // 4. SubjectToggle -> toggles ui.show_subject on channel root post
    assert!(!ui.show_subject);
    click_btn(ButtonId::SubjectToggle, &mut app, &mut ui);
    assert!(ui.show_subject);

    // 5. ImagePreview -> opens ImagePreview overlay
    click_btn(ButtonId::ImagePreview, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::ImagePreview)
    );
    ui.close_top_overlay();

    // 6. Narrow layout (70x24) -> NarrowToggle pill registered and toggles narrow_pane
    ui.narrow_pane = NarrowPane::List;
    let mut narrow_term = Terminal::new(TestBackend::new(70, 24)).unwrap();
    narrow_term
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();
    click_btn(ButtonId::NarrowToggle, &mut app, &mut ui);
    assert_eq!(ui.narrow_pane, NarrowPane::Chat);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn html_preview_entry_points_onclick_raw_toggle_and_native_axum_serving() {
    use ratatui::{backend::TestBackend, Terminal};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let cfg = crate::config::AppConfig::default();
    let auth = crate::auth::AuthManager::from_tokens(
        cfg.clone(),
        crate::auth::StoredTokens {
            access_token: "test-token".into(),
            refresh_token: None,
            expires_at: 9_999_999_999,
            client_id: "test-client".into(),
            tenant_id: "test-tenant".into(),
            user_id: Some("u-test".into()),
            user_display_name: Some("Test User".into()),
            user_email: Some("test@example.com".into()),
            auth_mode: "access_token".into(),
        },
    );
    let graph = crate::graph::GraphClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = crate::storage::Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let sync_ctrl =
        crate::sync::spawn_sync_engine(cfg.clone(), graph.clone(), storage.clone(), event_tx);
    let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = AppState::new(cfg.clone(), auth, graph, storage, sync_ctrl, ui_tx);
    let mut ui = UiState::from_config(&cfg);

    app.active_conv_key = Some("chat:c-html".into());
    app.active_target = Some(ConversationTarget::Chat {
        chat_id: "c-html".into(),
    });
    app.messages.push(crate::models::MessageItem {
        msg_key: "chat:c-html|m1".into(),
        conv_key: "chat:c-html".into(),
        msg_id: "m1".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: Some("Release Report".into()),
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-20T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: r#"<div><p id="status">Pending</p><button onclick="document.getElementById('status').textContent='Approved';">Approve</button></div>"#.into(),
        body_plain: "Pending Approve".into(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    });
    ui.set_focus(Focus::Chat);
    ui.chat_scroll.selected_idx = Some(0);

    // Draw chat and verify both header `[H: HTML]` pill and inline `[H: HTML]` pill exist
    let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
    terminal
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();
    let header_btn = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::HtmlPreview))
        .expect("expected header [H: HTML] ButtonId::HtmlPreview");
    let inline_chip = ui
        .hitmap
        .region_of(HitTarget::InlineAction {
            scope: MessageScope::Chat,
            msg_index: 0,
            action: crate::ui::hitmap::InlineActionKind::HtmlPreview,
        })
        .expect("expected inline [H: HTML] chip on selected message");
    assert!(inline_chip.width > 0);

    // Click header `[H: HTML]` pill -> opens Overlay::HtmlPreview with QuickJS active
    dispatch(
        Action::Click {
            column: header_btn.x,
            row: header_btn.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::HtmlPreview)
    );

    // Draw overlay so hitmap and last_content_area are populated
    terminal
        .draw(|frame| {
            let _ = crate::ui::draw(frame, &mut app, &mut ui);
        })
        .unwrap();

    // Click the <button onclick> using screen coordinates -> Action::Click -> click_at
    let (btn_x, btn_y) = match ui.overlays.last_mut().unwrap() {
        Overlay::HtmlPreview(preview) => {
            assert!(preview.session.js_active);
            let theme = HtmlPreviewOverlay::html_theme(&ui.theme);
            let area = preview.last_layout.viewport;
            let ctrl = preview.session.render(area.width, &theme, false).controls[0].clone();
            (area.x + ctrl.col_start + 1, area.y + (ctrl.line as u16))
        }
        _ => unreachable!(),
    };
    dispatch(
        Action::Click {
            column: btn_x,
            row: btn_y,
        },
        &mut app,
        &mut ui,
    );

    // Verify DOM updated from "Pending" to "Approved"
    match ui.overlays.last_mut().unwrap() {
        Overlay::HtmlPreview(preview) => {
            let theme = HtmlPreviewOverlay::html_theme(&ui.theme);
            let r = preview.session.render(80, &theme, false);
            let text: String = r
                .lines
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("Approved"), "expected Approved in:\n{text}");
        }
        _ => unreachable!(),
    }

    // Toggle Raw mode via `m` (ContextMenuCurrent from keymap) and back
    dispatch(Action::ContextMenuCurrent, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::HtmlPreview(p)) if p.session.raw_mode
    ));
    dispatch(Action::Input('m'), &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::HtmlPreview(p)) if !p.session.raw_mode
    ));

    // Press `o` -> native Axum serving via NativeHtmlServer::serve_html
    dispatch(Action::Input('o'), &mut app, &mut ui);
    let mut served_url = None;
    for _ in 0..10 {
        if let Some(msg) = tokio::time::timeout(std::time::Duration::from_secs(3), ui_rx.recv())
            .await
            .ok()
            .flatten()
        {
            if let crate::ui::app::UiMsg::HtmlServed { ref url } = msg {
                served_url = Some(url.clone());
            }
            app.handle_ui_msg(&mut ui, msg);
            if served_url.is_some() {
                break;
            }
        }
    }
    let url = served_url.expect("expected UiMsg::HtmlServed from NativeHtmlServer");
    assert!(url.starts_with("http://127.0.0.1:"));

    // Fetch the served URL over TCP and confirm 200 OK + HTML payload
    let without_scheme = url.strip_prefix("http://").unwrap();
    let (host_port, path_tail) = without_scheme.split_once('/').unwrap();
    let mut stream = TcpStream::connect(host_port).await.unwrap();
    let req =
        format!("GET /{path_tail} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.unwrap();
    assert!(
        resp.starts_with("HTTP/1.1 200 OK"),
        "unexpected response: {resp}"
    );
    assert!(resp.contains("Release Report"));
    assert!(resp.contains("Approve"));

    // Click outside modal -> closes HtmlPreview (dropping QuickJS session)
    dispatch(Action::Click { column: 0, row: 0 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());

    app.html_server.shutdown();
    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn image_preview_sniffs_html_bytes_and_auto_routes_to_html_preview() {
    use axum::{http::StatusCode, routing::get, Router};

    let mock_app = Router::new()
        .route(
            "/fake-image.png",
            get(|| async {
                (
                    StatusCode::OK,
                    "<!DOCTYPE html><html><head><title>SSO Gate</title></head><body><h1>Sign in required</h1></body></html>",
                )
            }),
        )
        .route(
            "/report.html",
            get(|| async {
                (
                    StatusCode::OK,
                    "<!DOCTYPE html><html><head><title>Weekly HTML</title></head><body><p>Attached report</p></body></html>",
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://127.0.0.1:{}", addr.port()),
        ..Default::default()
    };
    let auth = crate::auth::AuthManager::from_tokens(
        cfg.clone(),
        crate::auth::StoredTokens {
            access_token: "test-token".into(),
            refresh_token: None,
            expires_at: 9_999_999_999,
            client_id: "test-client".into(),
            tenant_id: "test-tenant".into(),
            user_id: Some("u-test".into()),
            user_display_name: Some("Test User".into()),
            user_email: Some("test@example.com".into()),
            auth_mode: "access_token".into(),
        },
    );
    let graph = crate::graph::GraphClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = crate::storage::Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let sync_ctrl =
        crate::sync::spawn_sync_engine(cfg.clone(), graph.clone(), storage.clone(), event_tx);
    let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = AppState::new(cfg.clone(), auth, graph, storage, sync_ctrl, ui_tx);
    let mut ui = UiState::from_config(&cfg);

    // 1. Image attachment whose URL actually serves HTML -> must auto-route to Overlay::HtmlPreview
    let fake_png_url = format!("http://127.0.0.1:{}/fake-image.png", addr.port());
    let html_att_url = format!("http://127.0.0.1:{}/report.html", addr.port());
    app.messages.push(crate::models::MessageItem {
        msg_key: "chat:c1|m-sniff".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m-sniff".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-20T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: String::new(),
        body_plain: String::new(),
        attachments: vec![
            crate::models::AttachmentInfo {
                id: "hosted:fake1".into(),
                content_type: "hostedContent".into(),
                content_url: Some(fake_png_url),
                name: Some("screenshot.png".into()),
                content_json: None,
                thumbnail_url: None,
            },
            crate::models::AttachmentInfo {
                id: "att-html".into(),
                content_type: "text/html".into(),
                content_url: Some(html_att_url),
                name: Some("report.html".into()),
                content_json: None,
                thumbnail_url: None,
            },
        ],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    });
    ui.set_focus(Focus::Chat);
    ui.chat_scroll.selected_idx = Some(0);

    // Open ImagePreview for fake PNG attachment
    dispatch(Action::OpenImagePreview, &mut app, &mut ui);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::ImagePreview)
    );

    // Pump UiMsgs until ImageAutoRoutedToHtml switches overlay to HtmlPreview
    for _ in 0..10 {
        if let Some(msg) = tokio::time::timeout(std::time::Duration::from_secs(3), ui_rx.recv())
            .await
            .ok()
            .flatten()
        {
            app.handle_ui_msg(&mut ui, msg);
            if ui.overlays.last().map(Overlay::kind) == Some(OverlayKind::HtmlPreview) {
                break;
            }
        }
    }
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::HtmlPreview(p)) if p.raw_html().contains("Sign in required")
    ));

    // 2. Clicking an explicit `.html` attachment fetches and opens Overlay::HtmlPreview
    ui.overlays.clear();
    ui.hitmap.clear();
    ui.hitmap.add_line(
        4,
        6,
        20,
        HitTarget::Attachment {
            scope: MessageScope::Chat,
            msg_index: 0,
            attach_index: 1,
        },
    );
    dispatch(Action::Click { column: 6, row: 6 }, &mut app, &mut ui);
    for _ in 0..10 {
        if let Some(msg) = tokio::time::timeout(std::time::Duration::from_secs(3), ui_rx.recv())
            .await
            .ok()
            .flatten()
        {
            app.handle_ui_msg(&mut ui, msg);
            if ui.overlays.last().map(Overlay::kind) == Some(OverlayKind::HtmlPreview) {
                break;
            }
        }
    }
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::HtmlPreview(p)) if p.raw_html().contains("Attached report")
    ));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn overlay_item_click_activates_list_overlays_and_file_picker_guards_files() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();

    // 1) Settings overlay: single-click row 0 toggles notify immediately.
    let before_notify = ui.notify;
    ui.push_overlay(Overlay::settings());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(5, 5, 30, HitTarget::OverlayItem { index: 0 });
    dispatch(Action::Click { column: 10, row: 5 }, &mut app, &mut ui);
    assert_ne!(ui.notify, before_notify, "Settings click must activate row");
    ui.overlays.clear();

    // 2) Presence overlay: single-click row 1 closes & sets presence.
    ui.push_overlay(Overlay::presence());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(5, 6, 30, HitTarget::OverlayItem { index: 1 });
    dispatch(Action::Click { column: 10, row: 6 }, &mut app, &mut ui);
    assert!(
        ui.overlays.is_empty(),
        "Presence click must activate and close"
    );

    // 3) RoomInfo overlay: single-click button 3 ("Close") closes overlay.
    ui.push_overlay(Overlay::room_info());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(5, 7, 15, HitTarget::OverlayItem { index: 3 });
    dispatch(Action::Click { column: 8, row: 7 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty(), "RoomInfo Close click must activate");

    // 4) NewChat overlay: single-click search result adds peer to selected_peers.
    app.user_search_results = vec![crate::models::UserProfile {
        id: "u-alice".into(),
        display_name: "Alice".into(),
        mail: Some("alice@example.com".into()),
        user_principal_name: Some("alice@example.com".into()),
    }];
    ui.push_overlay(Overlay::new_chat());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(5, 8, 30, HitTarget::OverlayItem { index: 0 });
    dispatch(Action::Click { column: 10, row: 8 }, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::NewChat(nc)) if nc.selected_peers == vec!["alice@example.com".to_string()]
    ));
    ui.overlays.clear();

    // 5) FilePicker overlay: directory activates on single-click; file requires second-click.
    let tmp = tempfile::tempdir().unwrap();
    let sub_dir = tmp.path().join("alpha_dir");
    std::fs::create_dir(&sub_dir).unwrap();
    let file_path = tmp.path().join("notes.txt");
    std::fs::write(&file_path, "hello").unwrap();

    let picker =
        super::super::overlays::file_picker::FilePickerOverlay::open_dir(tmp.path().to_path_buf());
    let dir_idx = picker
        .entries
        .iter()
        .position(|e| e.name == "alpha_dir")
        .expect("alpha_dir entry");
    let file_idx = picker
        .entries
        .iter()
        .position(|e| e.name == "notes.txt")
        .expect("notes.txt entry");
    ui.push_overlay(Overlay::FilePicker(picker));
    ui.hitmap.clear();
    ui.hitmap
        .add_line(5, 5, 30, HitTarget::OverlayItem { index: dir_idx }); // alpha_dir
    ui.hitmap
        .add_line(5, 6, 30, HitTarget::OverlayItem { index: file_idx }); // notes.txt

    // First click on file: selects only, does NOT close/send.
    dispatch(Action::Click { column: 10, row: 6 }, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::FilePicker(p)) if p.selected == file_idx
    ));

    // Second click on same file: activates & closes FilePicker.
    dispatch(Action::Click { column: 10, row: 6 }, &mut app, &mut ui);
    assert!(
        ui.overlays.is_empty(),
        "Second click on file must activate FilePicker"
    );

    // Reopen and single-click directory: enters directory immediately.
    let picker2 =
        super::super::overlays::file_picker::FilePickerOverlay::open_dir(tmp.path().to_path_buf());
    ui.push_overlay(Overlay::FilePicker(picker2));
    dispatch(Action::Click { column: 10, row: 5 }, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::FilePicker(p)) if p.current_dir == sub_dir
    ));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn subject_and_composer_clicks_set_focus_explicitly() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    ui.show_subject = true;
    ui.composer.subject_focused = false;
    ui.hitmap.clear();
    ui.hitmap.add_line(0, 10, 40, HitTarget::SubjectInput);
    ui.hitmap.add_line(0, 11, 40, HitTarget::Composer);

    // Clicking SubjectInput sets subject_focused = true (and clicking again does NOT toggle it off).
    dispatch(Action::Click { column: 5, row: 10 }, &mut app, &mut ui);
    assert!(ui.composer.subject_focused);
    assert_eq!(ui.focus(), Focus::Composer);
    dispatch(Action::Click { column: 5, row: 10 }, &mut app, &mut ui);
    assert!(
        ui.composer.subject_focused,
        "Repeated SubjectInput click must not toggle off"
    );

    // Clicking Composer body returns focus to message body (subject_focused = false).
    dispatch(Action::Click { column: 5, row: 11 }, &mut app, &mut ui);
    assert!(!ui.composer.subject_focused);
    assert_eq!(ui.focus(), Focus::Composer);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn mark_active_read_guards_against_sync_and_clears_unread_anchor() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    let target = ConversationTarget::Chat {
        chat_id: "c1".into(),
    };
    let conv_key = target.conv_key();
    let summary = crate::models::ConversationSummary {
        conv_key: conv_key.clone(),
        target: target.clone(),
        kind: crate::models::ConversationKind::OneOnOne,
        team_id: None,
        team_name: None,
        title: "Alice".into(),
        topic: None,
        unread_count: 3,
        last_read_at: None,
        last_msg_id: Some("m1".into()),
        last_msg_author: Some("Alice".into()),
        last_msg_preview: Some("hi".into()),
        last_updated_at: Some("2026-11-20T00:00:00Z".into()),
        pinned: false,
        peer_user_id: None,
        web_url: None,
    };
    app.conversations = vec![summary.clone()];
    app.active_conv_key = Some(conv_key.clone());
    app.active_target = Some(target);
    ui.unread_anchor = Some((conv_key.clone(), "2026-11-19T23:00:00Z".into()));

    dispatch(Action::MarkActiveRead, &mut app, &mut ui);
    assert!(app.active_marked_read_at.is_some());
    assert!(ui.unread_anchor.is_none());
    assert_eq!(app.conversations[0].unread_count, 0);

    // Stale BootstrapDone and OlderChatsLoaded must not flip unread_count back to 3.
    app.handle_ui_msg(
        &mut ui,
        super::super::app::UiMsg::BootstrapDone {
            error: None,
            me: None,
            presence: None,
            conversations: vec![summary.clone()],
            teams: Vec::new(),
            mentions: Vec::new(),
            presences: std::collections::HashMap::new(),
            scope_warning: None,
        },
    );
    assert_eq!(app.conversations[0].unread_count, 0);

    app.handle_ui_msg(
        &mut ui,
        super::super::app::UiMsg::OlderChatsLoaded {
            conversations: vec![summary],
            reached_eof: false,
        },
    );
    assert_eq!(app.conversations[0].unread_count, 0);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn right_click_blocked_over_modal_and_selects_message_with_effective_attachments_and_links() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    app.active_conv_key = Some("chat:c1".into());
    let msg0 = crate::models::MessageItem {
        msg_key: "chat:c1|m0".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m0".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-20T00:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: "<p>Check https://first.example.com</p>".into(),
        body_plain: "Check https://first.example.com".into(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    };
    let msg1 = crate::models::MessageItem {
        msg_key: "chat:c1|m1".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m1".into(),
        author_name: "Bob".into(),
        body_html: r#"<p>See <img src="https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/h1/$value" /> and https://second.example.com</p>"#.into(),
        body_plain: "See https://second.example.com".into(),
        ..msg0.clone()
    };
    app.messages = vec![msg0, msg1];
    ui.chat_scroll.selected_idx = Some(0);
    ui.hitmap.clear();
    ui.hitmap.add_line(
        4,
        8,
        10,
        HitTarget::InlineAction {
            scope: MessageScope::Chat,
            msg_index: 1,
            action: super::super::hitmap::InlineActionKind::React,
        },
    );

    // 1) Blocked when another modal (Settings) is open.
    ui.push_overlay(Overlay::settings());
    dispatch(
        Action::OpenContextMenuAt { column: 6, row: 8 },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.overlays.len(), 1);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::Settings)
    );
    ui.overlays.clear();

    // 2) Right-clicking InlineAction on msg 1 selects msg 1, offers Download Attachment (hosted image),
    //    and its Extract Links action targets msg 1 directly.
    dispatch(
        Action::OpenContextMenuAt { column: 6, row: 8 },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.chat_scroll.selected_idx, Some(1));
    let Some(Overlay::ContextMenu(menu)) = ui.overlays.last() else {
        panic!("expected ContextMenu");
    };
    assert!(
        menu.items.iter().any(|i| i.label == "Download Attachment"),
        "effective hosted attachment should appear in ContextMenu"
    );
    let links_action = menu
        .items
        .iter()
        .find(|i| i.label == "Extract Links (URLs)")
        .map(|i| i.action.clone())
        .expect("Extract Links item");
    assert_eq!(
        links_action,
        Action::OpenLinksForMessage {
            scope: MessageScope::Chat,
            msg_index: 1
        }
    );

    ui.overlays.clear();
    dispatch(links_action, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::Links(l)) if l.links.len() == 1 && l.links[0].url == "https://second.example.com"
    ));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

fn track5_team(id: &str, name: &str, channels: &[(&str, &str)]) -> crate::models::TeamSummary {
    crate::models::TeamSummary {
        id: id.to_string(),
        display_name: name.to_string(),
        description: None,
        channels: channels
            .iter()
            .map(|(ch_id, ch_name)| crate::models::ChannelSummary {
                id: ch_id.to_string(),
                team_id: id.to_string(),
                team_name: name.to_string(),
                display_name: ch_name.to_string(),
                description: None,
                membership_type: "standard".to_string(),
                web_url: None,
            })
            .collect(),
    }
}

// Track 5: Space on a team header collapses or expands it; on other rows it does nothing.
#[tokio::test]
async fn space_toggles_team_header_collapse_in_nav() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let keymap = crate::ui::keymap::Keymap::default_teams();
    assert_eq!(
        keymap.resolve(
            Focus::Nav,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)
        ),
        Some(Action::NavToggleCollapse)
    );

    let (mut app, mut ui) = test_app_and_ui();
    app.teams = vec![
        track5_team("t1", "Core", &[("ch1", "General"), ("ch2", "Random")]),
        track5_team("t2", "Infra", &[("ch3", "Alerts")]),
    ];
    ui.active_nav_tab = nav_pane::TAB_TEAMS;
    ui.nav_unread_only = false;
    ui.collapsed_team_ids.clear();
    ui.set_focus(Focus::Nav);
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 5);

    ui.nav_selected = 0;
    assert!(matches!(
        nav_pane::nav_row_at(&app, &ui, 0),
        Some(NavRow::TeamHeader { ref team_id, .. }) if team_id == "t1"
    ));
    dispatch(Action::NavToggleCollapse, &mut app, &mut ui);
    assert!(ui.collapsed_team_ids.contains("t1"));
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 3);
    dispatch(Action::NavToggleCollapse, &mut app, &mut ui);
    assert!(!ui.collapsed_team_ids.contains("t1"));
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 5);

    // A channel row is not a header: nothing collapses.
    ui.nav_selected = 1;
    assert!(matches!(
        nav_pane::nav_row_at(&app, &ui, 1),
        Some(NavRow::TeamChannel { .. })
    ));
    dispatch(Action::NavToggleCollapse, &mut app, &mut ui);
    assert!(ui.collapsed_team_ids.is_empty());
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 5);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

// Track 5: a TeamsUpdated that shortens the Teams tab must not leave the selection past
// the last row; a row that still exists keeps the selection.
#[tokio::test]
async fn teams_updated_keeps_or_clamps_nav_selection() {
    let (mut app, mut ui) = test_app_and_ui();
    app.teams = vec![
        track5_team("t1", "Core", &[("ch1", "General"), ("ch2", "Random")]),
        track5_team("t2", "Infra", &[("ch3", "Alerts"), ("ch4", "Oncall")]),
    ];
    ui.active_nav_tab = nav_pane::TAB_TEAMS;
    ui.nav_unread_only = false;
    ui.collapsed_team_ids.clear();
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 6);

    // Alerts (row 4) survives a refresh that drops team t1: it is now row 1.
    ui.nav_selected = 4;
    app.handle_core_event(
        &mut ui,
        crate::models::CoreEvent::TeamsUpdated(vec![track5_team(
            "t2",
            "Infra",
            &[("ch3", "Alerts"), ("ch4", "Oncall")],
        )]),
    );
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 3);
    assert_eq!(ui.nav_selected, 1);
    assert!(matches!(
        nav_pane::nav_row_at(&app, &ui, ui.nav_selected),
        Some(NavRow::TeamChannel { ref conv_key, .. }) if conv_key == "chan:t2:ch3"
    ));

    // The selected row (Oncall, row 2) disappears with a shorter list: clamp in range.
    ui.nav_selected = 2;
    app.handle_core_event(
        &mut ui,
        crate::models::CoreEvent::TeamsUpdated(vec![track5_team(
            "t1",
            "Core",
            &[("ch1", "General")],
        )]),
    );
    let rows = nav_pane::nav_row_count(&app, &ui);
    assert_eq!(rows, 2);
    assert!(
        ui.nav_selected < rows,
        "selection {} past {rows} rows",
        ui.nav_selected
    );
    assert!(nav_pane::nav_row_at(&app, &ui, ui.nav_selected).is_some());

    // Every team gone: the selection resets to 0.
    ui.nav_selected = 1;
    app.handle_core_event(&mut ui, crate::models::CoreEvent::TeamsUpdated(Vec::new()));
    assert_eq!(nav_pane::nav_row_count(&app, &ui), 0);
    assert_eq!(ui.nav_selected, 0);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn theme_picker_live_previews_reverts_on_esc_and_saves_on_enter() {
    let (mut app, mut ui) = test_app_and_ui();
    let orig_accent = ui.theme.accent;
    let orig_config_theme = app.config.theme_name.clone();

    // Open ThemePicker with builtin catalog for deterministic order
    ui.theme_preview_backup = Some(ui.theme.clone());
    let catalog = bitefoundry_theme::discover_themes(&[]);
    ui.push_overlay(Overlay::theme_picker(
        bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark"),
    ));

    // Move down -> live preview switches immediately to obsidian-dark without saving
    dispatch(Action::MoveDown, &mut app, &mut ui);
    assert_eq!(ui.theme.accent, bitefoundry_theme::obsidian_dark().accent);
    assert_eq!(app.config.theme_name, orig_config_theme);

    // Filter via '/' -> type "drac" -> live previews Dracula
    dispatch(Action::OpenSearch, &mut app, &mut ui);
    assert!(ui.accepts_text_input());
    for ch in ['d', 'r', 'a', 'c'] {
        dispatch(Action::Input(ch), &mut app, &mut ui);
    }
    assert_eq!(ui.theme.accent, bitefoundry_theme::dracula().accent);

    // First Esc clears filter while keeping overlay open
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert_eq!(ui.overlays.len(), 1);
    assert!(!ui.accepts_text_input());

    // Second Esc closes overlay and reverts theme without saving config
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme.accent, orig_accent);
    assert_eq!(app.config.theme_name, orig_config_theme);

    // Re-open, filter "nord", press Enter -> applies, saves theme_name, and emits toast
    ui.theme_preview_backup = Some(ui.theme.clone());
    let catalog = bitefoundry_theme::discover_themes(&[]);
    ui.push_overlay(Overlay::theme_picker(
        bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark"),
    ));
    dispatch(Action::Input('/'), &mut app, &mut ui);
    for ch in ['n', 'o', 'r', 'd'] {
        dispatch(Action::Input(ch), &mut app, &mut ui);
    }
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme.accent, bitefoundry_theme::nord().accent);
    assert_eq!(ui.theme_name.as_deref(), Some("nord"));
    assert_eq!(app.config.theme_name.as_deref(), Some("nord"));
    assert!(ui.theme_preview_backup.is_none());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn stacked_modal_hitmap_isolates_top_overlay_with_backdrop() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();

    // Stack a large Help overlay underneath a smaller Confirm dialog on top.
    ui.push_overlay(Overlay::help());
    ui.push_overlay(Overlay::confirm("Discard draft?", Some(Action::Quit)));

    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    // Top Confirm modal's buttons and body are hit-testable.
    let ok_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ConfirmOk))
        .expect("ConfirmOk must be registered");
    let cancel_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
        .expect("ConfirmCancel must be registered");
    let confirm_body = ui
        .hitmap
        .region_of(HitTarget::OverlayBody)
        .expect("Confirm OverlayBody must be registered");
    assert_eq!(
        ui.hitmap.hit(ok_rect.y, ok_rect.x),
        Some(HitTarget::Button(ButtonId::ConfirmOk))
    );
    assert_eq!(
        ui.hitmap.hit(cancel_rect.y, cancel_rect.x),
        Some(HitTarget::Button(ButtonId::ConfirmCancel))
    );

    // Every workspace target and lower-overlay target outside the top Confirm modal
    // must resolve strictly to HitTarget::OverlayBackdrop (zero bleed-through!).
    assert!(
        ui.hitmap.region_of(HitTarget::NavTab(0)).is_none(),
        "workspace NavTab must be cleared when top modal renders"
    );
    assert!(
        ui.hitmap.region_of(HitTarget::Composer).is_none(),
        "workspace Composer must be cleared when top modal renders"
    );
    // Point (15, 8) lies inside the lower Help modal (96x24 centered) but outside the smaller Confirm modal.
    assert!(!confirm_body.contains(ratatui::layout::Position::new(15, 8)));
    assert_eq!(
        ui.hitmap.hit(8, 15),
        Some(HitTarget::OverlayBackdrop),
        "lower Help modal region must resolve to OverlayBackdrop, not OverlayBody"
    );
    // Corner (0, 0) (workspace nav tab area) also resolves to OverlayBackdrop.
    assert_eq!(ui.hitmap.hit(0, 0), Some(HitTarget::OverlayBackdrop));

    // Clicking the backdrop closes ONLY the top Confirm dialog and never leaks through.
    dispatch(Action::Click { column: 15, row: 8 }, &mut app, &mut ui);
    assert_eq!(ui.overlays.len(), 1);
    assert_eq!(
        ui.overlays.last().map(Overlay::kind),
        Some(OverlayKind::Help)
    );

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn divider_hover_redraws_only_when_hovered_target_changes() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let div = ui
        .hitmap
        .region_of(HitTarget::PaneDivider(crate::ui::hitmap::DividerId::Nav))
        .expect("Nav PaneDivider must be registered");
    let (x, y) = (div.x + 1, div.y + 1);
    let outside = div.x + div.width + 5;

    let _ = handle_mouse_move(outside, y, &mut ui);
    // Entering the divider repaints its hover highlight.
    assert!(handle_mouse_move(x, y, &mut ui));
    // Moving along the same divider keeps the same highlight: no redraw.
    assert!(!handle_mouse_move(x, y + 1, &mut ui));
    // Leaving the divider clears the highlight.
    assert!(handle_mouse_move(outside, y + 1, &mut ui));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn theme_picker_mouse_hover_filter_preview_confirm_and_backdrop_cancel() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let orig_accent = ui.theme.accent;
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();

    ui.theme_preview_backup = Some(ui.theme.clone());
    let catalog = bitefoundry_theme::discover_themes(&[]);
    ui.push_overlay(Overlay::theme_picker(
        bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark"),
    ));

    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    let layout = ui.theme_picker_layout.clone();
    assert!(layout.modal_area.width > 0);
    assert!(layout.row_rects.len() >= 4);

    // 1) Hovering row 2 updates theme_picker_hover and requests redraw.
    let (target_idx, target_rect) = layout.row_rects[2];
    assert!(handle_mouse_move(target_rect.x + 2, target_rect.y, &mut ui));
    assert_eq!(ui.theme_picker_hover, Some(target_idx));
    // Redundant move on same cell coalesces (returns false).
    assert!(!handle_mouse_move(
        target_rect.x + 2,
        target_rect.y,
        &mut ui
    ));

    // 2) Clicking filter bar activates filter_active.
    let fx = layout.filter_area.x + 1;
    let fy = layout.filter_area.y;
    dispatch(
        Action::Click {
            column: fx,
            row: fy,
        },
        &mut app,
        &mut ui,
    );
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ThemePicker(p)) if p.filter_active
    ));

    // 3) Single-click on an unselected row selects & live-previews without closing.
    let (preview_idx, preview_rect) = layout.row_rects[3];
    dispatch(
        Action::Click {
            column: preview_rect.x + 2,
            row: preview_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.overlays.len(), 1);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ThemePicker(p)) if p.selected == preview_idx
    ));

    // 4) Clicking outside modal (OverlayBackdrop) closes and reverts theme preview.
    dispatch(Action::Click { column: 0, row: 0 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme.accent, orig_accent);
    assert_eq!(ui.theme_picker_hover, None);

    // 5) Re-open, single-click row 2 to live-preview, then click it again to confirm & save.
    ui.theme_preview_backup = Some(ui.theme.clone());
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let expected_id = catalog.entries[2].id.clone();
    ui.push_overlay(Overlay::theme_picker(
        bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark"),
    ));
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let (_, row2_rect) = ui.theme_picker_layout.row_rects[2];
    dispatch(
        Action::Click {
            column: row2_rect.x + 2,
            row: row2_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.overlays.len(), 1);
    dispatch(
        Action::Click {
            column: row2_rect.x + 2,
            row: row2_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme_name.as_deref(), Some(expected_id.as_str()));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn image_preview_toolbar_pills_navigate_zoom_fit_and_cycle_protocol() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let msg = crate::models::MessageItem {
        msg_key: "chat:c1|m-img".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m-img".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-19T10:00:00Z".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: String::new(),
        body_plain: String::new(),
        attachments: vec![
            crate::models::AttachmentInfo {
                id: "img1".into(),
                content_type: "image/png".into(),
                content_url: None,
                name: Some("a.png".into()),
                content_json: None,
                thumbnail_url: None,
            },
            crate::models::AttachmentInfo {
                id: "img2".into(),
                content_type: "image/png".into(),
                content_url: None,
                name: Some("b.png".into()),
                content_json: None,
                thumbnail_url: None,
            },
        ],
        mentions: vec![],
        reactions: vec![],
        reply_count: 0,
        web_url: None,
        etag: None,
    };
    let preview = ImagePreviewOverlay::from_teams_message(&msg, Some(0)).unwrap();
    ui.push_overlay(Overlay::ImagePreview(preview));

    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    let click_btn = |btn: ButtonId, app: &mut AppState, ui: &mut UiState| {
        let r = ui
            .hitmap
            .region_of(HitTarget::Button(btn))
            .unwrap_or_else(|| panic!("expected ImagePreview toolbar pill {btn:?}"));
        dispatch(
            Action::Click {
                column: r.x,
                row: r.y,
            },
            app,
            ui,
        );
    };

    // [→] next, [←] prev
    click_btn(ButtonId::ImageNext, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p)) if p.index == 1
    ));
    click_btn(ButtonId::ImagePrev, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p)) if p.index == 0
    ));

    // [+], [-], [+], [Fit]
    click_btn(ButtonId::ImageZoomIn, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p)) if p.zoom_pct == 125
    ));
    click_btn(ButtonId::ImageZoomOut, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p)) if p.zoom_pct == 100
    ));
    click_btn(ButtonId::ImageZoomIn, &mut app, &mut ui);
    click_btn(ButtonId::ImageFit, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::ImagePreview(p)) if p.zoom_pct == 100
    ));

    // [Protocol]
    let proto_before = ui.graphics_caps.protocol;
    click_btn(ButtonId::ImageProtocol, &mut app, &mut ui);
    assert_ne!(ui.graphics_caps.protocol, proto_before);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn drag_selection_persists_after_mouse_up_and_copies_on_y_or_ctrl_c() {
    use ratatui::{backend::TestBackend, style::Modifier, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    app.active_conv_key = Some("chat:c1".into());
    app.active_target = Some(ConversationTarget::Chat {
        chat_id: "c1".into(),
    });
    app.messages = vec![crate::models::MessageItem {
        msg_key: "chat:c1|m1".into(),
        conv_key: "chat:c1".into(),
        msg_id: "m1".into(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: Some("u2".into()),
        author_name: "Alice".into(),
        is_me: false,
        created_at: "2026-11-19T09:00:00".into(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".into(),
        message_type: "message".into(),
        body_html: "<p>Hello universal drag copy!</p>".into(),
        body_plain: "Hello universal drag copy!".into(),
        attachments: vec![],
        mentions: vec![],
        reactions: vec![],
        reply_count: 0,
        web_url: None,
        etag: None,
    }];

    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let chat_rect = ui.chat_scroll.area;
    assert!(chat_rect.width > 20 && chat_rect.height > 4);

    // Find the row containing "Hello universal drag copy!" in the buffer.
    let buf = term.backend().buffer();
    let (start_x, target_y) = (chat_rect.top()..chat_rect.bottom())
        .find_map(|y| {
            let row_text: String = (chat_rect.left()..chat_rect.right())
                .map(|x| buf[(x, y)].symbol())
                .collect();
            row_text
                .find("Hello")
                .map(|off| (chat_rect.left() + off as u16, y))
        })
        .expect("message text must be rendered inside chat pane");

    // 1) Press inside chat pane -> Pending (0-1 cell jitter does NOT activate).
    dispatch(
        Action::Click {
            column: start_x,
            row: target_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.is_pending());
    assert!(!handle_mouse_drag(start_x + 1, target_y, &mut app, &mut ui));
    assert!(!ui.drag_selection.is_active());

    // 2) Drag >= 2 cells -> Active selection & highlight renders REVERSED modifier.
    let end_x = start_x + 14;
    assert!(handle_mouse_drag(end_x, target_y, &mut app, &mut ui));
    assert!(ui.drag_selection.is_active());
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    assert!(term.backend().buffer()[(start_x, target_y)]
        .modifier
        .contains(Modifier::REVERSED));

    // 3) Release -> commits a persistent `Selected` highlight with NO auto-copy.
    ui.toasts.clear();
    dispatch(
        Action::MouseUp {
            column: end_x,
            row: target_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    assert!(ui.toasts.current().is_none(), "mouse-up must not auto-copy");
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    assert!(term.backend().buffer()[(start_x, target_y)]
        .modifier
        .contains(Modifier::REVERSED));
    assert_eq!(
        ui.drag_selection.selected_text().as_deref(),
        Some("Hello universal")
    );

    // 4) `y` (read mode only) and Ctrl+C copy without quitting; the selection stays.
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let resolve = |ui: &mut UiState, code: KeyCode, mods: KeyModifiers| {
        crate::ui::event::resolve_key_with_leader(KeyEvent::new(code, mods), ui)
    };
    let y = resolve(&mut ui, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(y, Some(Action::CopyDragSelection));
    assert!(!dispatch(y.unwrap(), &mut app, &mut ui));
    let toast = ui.toasts.current().expect("y must copy the selection");
    assert_eq!(toast.message, "Copied selection (15 chars)");
    assert!(ui.drag_selection.has_selection());
    ui.toasts.clear();
    let ctrl_c = resolve(&mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(ctrl_c, Some(Action::CopyDragSelection));
    assert!(
        !dispatch(ctrl_c.unwrap(), &mut app, &mut ui),
        "Ctrl+C with a selection must copy, not quit"
    );
    assert!(ui.toasts.current().is_some());
    ui.set_focus(Focus::Composer);
    assert_ne!(
        resolve(&mut ui, KeyCode::Char('y'), KeyModifiers::NONE),
        Some(Action::CopyDragSelection),
        "y inside the composer must stay text input"
    );
    ui.set_focus(Focus::Chat);

    // 5) Esc clears (consumed); afterwards Ctrl+C is quit-confirm again.
    let esc = resolve(&mut ui, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(esc, Some(Action::ClearDragSelection));
    dispatch(esc.unwrap(), &mut app, &mut ui);
    assert!(!ui.drag_selection.has_selection());
    assert_eq!(
        resolve(&mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL),
        Some(Action::QuitConfirm)
    );

    // 6) A plain click replaces a committed selection (reset the tracker: no double-click reply).
    ui.clicks.reset();
    dispatch(
        Action::Click {
            column: start_x,
            row: target_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(end_x, target_y, &mut app, &mut ui));
    dispatch(
        Action::MouseUp {
            column: end_x,
            row: target_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    ui.clicks.reset();
    dispatch(
        Action::Click {
            column: start_x,
            row: target_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.is_pending() && !ui.drag_selection.has_selection());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn pane_divider_drag_scrollbar_and_alt_m_toggle() {
    use crate::ui::hitmap::{DividerId, ScrollId};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let conv = "chan:t1:ch1";
    app.active_conv_key = Some(conv.into());
    app.active_target = Some(ConversationTarget::Channel {
        team_id: "t1".into(),
        channel_id: "ch1".into(),
    });
    // Seed enough messages to make the chat pane scrollable.
    app.messages = (0..30)
        .map(|i| crate::models::MessageItem {
            msg_key: format!("{conv}|m{i}"),
            conv_key: conv.into(),
            msg_id: format!("m{i}"),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: Some("u2".into()),
            author_name: format!("User{i}"),
            is_me: false,
            created_at: format!("2026-11-19T09:{:02}:00", i % 60),
            last_modified_at: None,
            deleted: false,
            importance: "normal".into(),
            message_type: "message".into(),
            body_html: format!("<p>Scrollable line number {i}</p>"),
            body_plain: format!("Scrollable line number {i}"),
            attachments: vec![],
            mentions: vec![],
            reactions: vec![],
            reply_count: 0,
            web_url: None,
            etag: None,
        })
        .collect();
    app.active_thread = Some(crate::models::ThreadView {
        conv_key: conv.into(),
        root: app.messages[0].clone(),
        replies: vec![],
    });
    ui.thread_drawer_open = true;

    let mut term = Terminal::new(TestBackend::new(140, 24)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    // 1) PaneDivider(Nav) drag right resizes nav_width_override and clamps cleanly.
    let nav_div = ui
        .hitmap
        .region_of(HitTarget::PaneDivider(DividerId::Nav))
        .expect("Nav PaneDivider must be registered");
    assert_eq!(nav_div.width, 3);
    let div_x = nav_div.x + 1;
    let initial_nav_w = ui.nav_area.width;
    dispatch(
        Action::Click {
            column: div_x,
            row: nav_div.y + 2,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.divider_drag.active_id(), Some(DividerId::Nav));
    assert!(handle_mouse_drag(
        div_x + 6,
        nav_div.y + 2,
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.nav_width_override, Some(initial_nav_w + 6));
    // Drag past left edge clamps to min 16.
    assert!(handle_mouse_drag(0, nav_div.y + 2, &mut app, &mut ui));
    assert_eq!(ui.nav_width_override, Some(16));
    dispatch(
        Action::MouseUp {
            column: 0,
            row: nav_div.y + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.divider_drag.is_dragging());

    // 2) PaneDivider(Thread) drag left widens thread_width_override (reversed).
    let thread_div = ui
        .hitmap
        .region_of(HitTarget::PaneDivider(DividerId::Thread))
        .expect("Thread PaneDivider must be registered");
    let t_x = thread_div.x + 1;
    let initial_thread_w = ui.thread_scroll.area.width;
    dispatch(
        Action::Click {
            column: t_x,
            row: thread_div.y + 2,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.divider_drag.active_id(), Some(DividerId::Thread));
    assert!(handle_mouse_drag(
        t_x - 5,
        thread_div.y + 2,
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.thread_width_override, Some(initial_thread_w + 5));
    dispatch(
        Action::MouseUp {
            column: t_x - 5,
            row: thread_div.y + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.divider_drag.is_dragging());

    // 3) Chat Scrollbar track click (PageUp) and thumb drag.
    let (sb_rect, sb_geom) = ui
        .hitmap
        .regions()
        .find_map(|(r, t)| match *t {
            HitTarget::Scrollbar {
                id: ScrollId::Chat,
                geom,
            } => Some((*r, geom)),
            _ => None,
        })
        .expect("Scrollable Chat must register HitTarget::Scrollbar");
    assert!(sb_geom.is_scrollable());
    // At tail (bottom), clicking top of track triggers PageUp.
    dispatch(
        Action::Click {
            column: sb_rect.x,
            row: sb_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.chat_scroll.scroll_up > 0);
    // Grab thumb and drag all the way to top (offset 0).
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let cur_geom = ui
        .hitmap
        .regions()
        .find_map(|(_, t)| match *t {
            HitTarget::Scrollbar {
                id: ScrollId::Chat,
                geom,
            } => Some(geom),
            _ => None,
        })
        .unwrap();
    dispatch(
        Action::Click {
            column: cur_geom.track.x,
            row: cur_geom.thumb_top,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.scrollbar_drag.active_id(), Some(ScrollId::Chat));
    assert!(handle_mouse_drag(
        cur_geom.track.x,
        cur_geom.track.y,
        &mut app,
        &mut ui
    ));
    assert_eq!(ui.chat_scroll.offset, 0);
    dispatch(
        Action::MouseUp {
            column: cur_geom.track.x,
            row: cur_geom.track.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.scrollbar_drag.is_dragging());

    // 4) Alt+M toggles mouse capture & queues sync.
    assert!(ui.hover.capture_enabled);
    assert_eq!(
        ui.keymap.resolve(
            Focus::Chat,
            ratatui::crossterm::event::KeyEvent::new(
                ratatui::crossterm::event::KeyCode::Char('m'),
                ratatui::crossterm::event::KeyModifiers::ALT,
            ),
        ),
        Some(Action::ToggleMouseCapture)
    );
    dispatch(Action::ToggleMouseCapture, &mut app, &mut ui);
    assert!(!ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture_sync, Some(false));
    dispatch(Action::ToggleMouseCapture, &mut app, &mut ui);
    assert!(ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture_sync, Some(true));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[test]
fn click_tracker_enforces_450ms_window_and_jitter() {
    use bitefoundry_tui_mouse::{ClickKind, ClickTracker};
    use ratatui::layout::Position;
    use std::time::{Duration, Instant};

    let mut tracker = ClickTracker::new();
    let t0 = Instant::now();
    assert_eq!(
        tracker.record_at(Position::new(10, 5), t0),
        ClickKind::Single
    );
    assert_eq!(
        tracker.record_at(Position::new(11, 5), t0 + Duration::from_millis(450)),
        ClickKind::Double
    );
    // Beyond 450ms resets to Single.
    assert_eq!(
        tracker.record_at(Position::new(11, 5), t0 + Duration::from_millis(901)),
        ClickKind::Single
    );
}

#[tokio::test]
async fn wave_s2_pane_zoom_with_z_korean_ime_and_esc_unzoom() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    ui.focus = Focus::Chat;
    app.active_conv_key = Some("chat:c1".to_string());
    assert_eq!(ui.zoomed_pane, None);

    // 'z' zooms Chat
    let act = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(act, Some(Action::ToggleZoom));
    dispatch(act.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, Some(Focus::Chat));

    // Render zoomed Chat: nav is hidden, chat fills full width, ZOOM + [z] Unzoom visible.
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    assert_eq!(ui.nav_area, ratatui::layout::Rect::default());
    assert_eq!(ui.chat_scroll.area.width, 120);
    let rendered: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(rendered.contains("ZOOM"), "rendered:\n{rendered}");
    assert!(rendered.contains("[z] Unzoom"), "rendered:\n{rendered}");

    // Esc exits zoom cleanly when no overlay/leader is open.
    let esc = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(esc, Some(Action::CloseOverlay));
    dispatch(esc.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, None);

    // Korean 2-beolsik 'ㅋ' -> 'z' toggles zoom on, and Shift+'ㅋ' -> 'Z' toggles zoom off!
    let ko_z = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅋ'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(ko_z, Some(Action::ToggleZoom));
    dispatch(ko_z.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, Some(Focus::Chat));

    let ko_shift_z = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅋ'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(ko_shift_z, Some(Action::ToggleZoom));
    dispatch(ko_shift_z.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, None);

    // While typing in Composer, 'z' inserts text instead of toggling zoom.
    ui.set_focus(Focus::Composer);
    let in_comp = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(in_comp, Some(Action::Input('z')));

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wave_s2_list_focus_preview_scroll_and_korean_ime() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, mut ui) = test_app_and_ui();
    ui.set_focus(Focus::Nav);
    ui.chat_scroll.area = ratatui::layout::Rect::new(29, 1, 90, 20);
    ui.chat_scroll.total_lines = 100;
    ui.chat_scroll.bottom();
    assert_eq!(ui.chat_scroll.scroll_up, 0);

    // Shift+K scrolls preview UP 3 lines without leaving Nav
    let k_up = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(k_up, Some(Action::PreviewScrollUp));
    dispatch(k_up.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 3);

    // Korean Shift+ㅏ -> K scrolls UP another 3 lines (total 6)
    let ko_k = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅏ'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(ko_k, Some(Action::PreviewScrollUp));
    dispatch(ko_k.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 6);

    // Shift+J and Korean Shift+ㅓ -> J scroll DOWN 3 lines each (back to 0)
    let j_dn = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(j_dn, Some(Action::PreviewScrollDown));
    dispatch(j_dn.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 3);

    let ko_j = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(ko_j, Some(Action::PreviewScrollDown));
    dispatch(ko_j.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 0);

    // Ctrl+U and Korean Ctrl+ㅕ scroll UP by half viewport (20 / 2 = 10)
    let ctrl_u = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(ctrl_u, Some(Action::PreviewScrollHalfPageUp));
    dispatch(ctrl_u.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 10);

    let ko_ctrl_u = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(ko_ctrl_u, Some(Action::PreviewScrollHalfPageUp));
    dispatch(ko_ctrl_u.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 20);

    // Ctrl+D and Korean Ctrl+ㅇ scroll DOWN by half viewport (10 each)
    let ctrl_d = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(ctrl_d, Some(Action::PreviewScrollHalfPageDown));
    dispatch(ctrl_d.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 10);

    let ko_ctrl_d = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(ko_ctrl_d, Some(Action::PreviewScrollHalfPageDown));
    dispatch(ko_ctrl_d.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert_eq!(ui.chat_scroll.scroll_up, 0);

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wave_s2_which_key_leader_chords_and_popup_rendering() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    ui.theme = crate::ui::theme::Theme::midnight_dark();
    ui.set_focus(Focus::Chat);
    ui.chat_scroll.area = ratatui::layout::Rect::new(29, 1, 90, 20);
    ui.chat_scroll.total_lines = 100;
    ui.chat_scroll.bottom();

    // Press 'g' -> opens `g · Go` leader state & renders docked popup
    let g_act = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(g_act, Some(Action::BeginLeader('g')));
    dispatch(g_act.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.leader.map(|l| l.leader), Some('g'));

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let popup_text: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(popup_text.contains("g · Go"), "popup:\n{popup_text}");
    assert!(popup_text.contains("Go to Sidebar"), "popup:\n{popup_text}");
    assert!(popup_text.contains("Esc Cancel"), "popup:\n{popup_text}");

    // Follow up with 's' -> focuses Sidebar (`Focus::Nav`) and clears leader
    let s_act = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(s_act, Some(Action::LeaderChord('s')));
    dispatch(s_act.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Nav);
    assert!(ui.leader.is_none());

    // Korean 'ㅎ' + 'ㅊ' -> `gc` -> focuses Chat
    let ko_g = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅎ'), KeyModifiers::NONE),
        &mut ui,
    );
    dispatch(ko_g.unwrap(), &mut app, &mut ui);
    let ko_c = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅊ'), KeyModifiers::NONE),
        &mut ui,
    );
    dispatch(ko_c.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.focus(), Focus::Chat);
    assert!(ui.leader.is_none());

    // `gg` jumps to top, `G` jumps to bottom
    ui.chat_scroll.area = ratatui::layout::Rect::new(29, 1, 90, 20);
    ui.chat_scroll.total_lines = 100;
    ui.chat_scroll.bottom();
    let g1 = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    );
    dispatch(g1.unwrap(), &mut app, &mut ui);
    let g2 = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    );
    dispatch(g2.unwrap(), &mut app, &mut ui);
    assert!(!ui.chat_scroll.follow_tail);
    assert!(ui.chat_scroll.scroll_up > 0);

    let big_g = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(big_g, Some(Action::ScrollBottom));
    dispatch(big_g.unwrap(), &mut app, &mut ui);
    assert!(ui.chat_scroll.follow_tail);
    assert_eq!(ui.chat_scroll.scroll_up, 0);

    // Press 'y' -> renders `y · Yank` popup, Esc cancels cleanly
    let y_act = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        &mut ui,
    );
    dispatch(y_act.unwrap(), &mut app, &mut ui);
    assert_eq!(ui.leader.map(|l| l.leader), Some('y'));
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let yank_text: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(yank_text.contains("y · Yank"), "popup:\n{yank_text}");
    assert!(yank_text.contains("Copy deep link"), "popup:\n{yank_text}");

    let esc = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(esc, Some(Action::CancelLeader));
    dispatch(esc.unwrap(), &mut app, &mut ui);
    assert!(ui.leader.is_none());

    // Registry SSOT sanity checks
    assert!(!TEAMS_ACTIONS.help_groups().is_empty());
    assert!(!TEAMS_ACTIONS.hint_items(TeamsActionScope::Chat).is_empty());
    assert!(!TEAMS_ACTIONS
        .palette_items(TeamsActionScope::Chat, "zoom")
        .is_empty());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wave_s2_delete_message_requires_destructive_uppercase_y() {
    use bitefoundry_tui_chrome::ConfirmFriction;

    let (mut app, mut ui) = test_app_and_ui();
    app.active_conv_key = Some("chat:c1".to_string());
    app.messages = vec![crate::models::MessageItem {
        msg_key: "chat:c1|m-del".to_string(),
        conv_key: "chat:c1".to_string(),
        msg_id: "m-del".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: Some("me".to_string()),
        author_name: "Me".to_string(),
        is_me: true,
        created_at: "2026-11-19T09:00:00".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: "<p>Delete me</p>".to_string(),
        body_plain: "Delete me".to_string(),
        attachments: vec![],
        mentions: vec![],
        reactions: vec![],
        reply_count: 0,
        web_url: None,
        etag: None,
    }];
    ui.set_focus(Focus::Chat);
    ui.chat_scroll.selected_idx = Some(0);

    dispatch(Action::RequestDeleteSelectedMessage, &mut app, &mut ui);
    assert_eq!(ui.overlays.len(), 1);
    let Overlay::Confirm(ref dialog) = ui.overlays[0] else {
        panic!("expected Confirm overlay");
    };
    assert_eq!(dialog.spec.friction, ConfirmFriction::DestructiveUppercaseY);
    assert!(!dialog.spec.blast_radius.is_empty());

    // Enter and lowercase 'y' MUST keep modal open!
    dispatch(Action::Activate, &mut app, &mut ui);
    assert_eq!(ui.overlays.len(), 1);
    dispatch(Action::Input('y'), &mut app, &mut ui);
    assert_eq!(ui.overlays.len(), 1);

    // Esc cancels cleanly.
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wave_s2_four_color_tiers_and_ascii_icons_render_matrix_cleanly() {
    use bitefoundry_tui_chrome::ASCII_ICONS;
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    app.syncing = true;
    app.sync_summary = "Syncing".to_string();
    app.my_presence = Some(crate::models::PresenceStatus {
        user_id: "me".to_string(),
        availability: "Available".to_string(),
        activity: "Available".to_string(),
    });

    let themes = [
        ("TrueColor", crate::ui::theme::Theme::midnight_dark()),
        ("Ansi256", crate::ui::theme::Theme::ansi256()),
        ("Ansi16", crate::ui::theme::Theme::ansi16()),
        ("NoColor", crate::ui::theme::Theme::no_color()),
    ];

    for (name, theme) in themes {
        for ascii in [false, true] {
            ui.theme = theme.clone();
            ui.icons = if ascii {
                ASCII_ICONS
            } else {
                bitefoundry_tui_chrome::UNICODE_ICONS
            };
            ui.zoomed_pane = if ascii { Some(Focus::Chat) } else { None };
            let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
            term.draw(|f| {
                crate::ui::draw(f, &mut app, &mut ui);
            })
            .unwrap_or_else(|e| panic!("draw failed for {name} ascii={ascii}: {e}"));
            let text: String = term
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            if ascii {
                assert!(
                    text.contains("[Z] ZOOM"),
                    "{name} ASCII mode must render ASCII zoom icon: {text}"
                );
            }
        }
    }

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

fn make_drag_test_conversations() -> Vec<crate::models::ConversationSummary> {
    let mk = |id: &str, title: &str, unread: i32| crate::models::ConversationSummary {
        conv_key: format!("chat:{id}"),
        target: ConversationTarget::Chat {
            chat_id: id.to_string(),
        },
        kind: crate::models::ConversationKind::OneOnOne,
        title: title.to_string(),
        topic: None,
        team_id: None,
        team_name: None,
        peer_user_id: Some(format!("u-{id}")),
        last_msg_id: None,
        last_updated_at: Some("2026-11-30T10:00:00Z".to_string()),
        last_msg_author: Some(title.to_string()),
        last_msg_preview: Some("hello".to_string()),
        unread_count: unread,
        pinned: false,
        last_read_at: None,
        web_url: None,
    };
    vec![
        mk("c1", "Zoe", 0),
        mk("c2", "Alice", 0),
        mk("c3", "Mike", 0),
        mk("c4", "Bob", 2),
    ]
}

fn find_chat_row_rect(
    app: &AppState,
    ui: &UiState,
    target_key: &str,
) -> (usize, ratatui::layout::Rect) {
    let rows = nav_pane::nav_rows_cached(app, ui);
    let idx = rows
        .iter()
        .position(|r| matches!(r, NavRow::Chat { conv_key, .. } if conv_key == target_key))
        .unwrap_or_else(|| panic!("chat {target_key} not found in nav rows: {rows:?}"));
    let rect = ui
        .hitmap
        .region_of(HitTarget::NavRow(idx))
        .unwrap_or_else(|| panic!("NavRow({idx}) not found in hitmap"));
    (idx, rect)
}

#[tokio::test]
async fn wave_dd_pin_reorder_unpin_via_drag_and_preserve_order() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    app.conversations = make_drag_test_conversations();
    app.bump_conversations_gen();
    ui.active_nav_tab = nav_pane::TAB_CHATS;
    ui.set_focus(Focus::Nav);

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let draw_once = |term: &mut Terminal<TestBackend>, app: &mut AppState, ui: &mut UiState| {
        term.draw(|f| {
            crate::ui::draw(f, app, ui);
        })
        .unwrap();
    };

    draw_once(&mut term, &mut app, &mut ui);

    // 1. Pin via drag when 0 chats are pinned: drag "Zoe" -> activates virtual PINNED drop zone -> drop!
    let (_, zoe_rect) = find_chat_row_rect(&app, &ui, "chat:c1");
    dispatch(
        Action::Click {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());
    assert!(!ui.drag_selection.is_pending() && !ui.drag_selection.is_active());

    // Move >= 2 cells to activate drag.
    assert!(handle_mouse_drag(
        zoe_rect.x + 5,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    assert!(ui.item_drag.is_active());

    // Redraw while active: compact top PINNED drop zone must appear and register HitTarget::NavPinDropZone.
    draw_once(&mut term, &mut app, &mut ui);
    let drop_zone = ui
        .hitmap
        .region_of(HitTarget::NavPinDropZone)
        .expect("empty-pinned virtual PINNED drop zone must be registered while dragging");
    let frame_text: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        frame_text.contains("PINNED (Drop"),
        "expected drop zone banner in frame:\n{frame_text}"
    );

    // Drag onto virtual drop zone and release -> pins Zoe!
    assert!(handle_mouse_drag(
        drop_zone.x + 2,
        drop_zone.y,
        &mut app,
        &mut ui
    ));
    dispatch(
        Action::MouseUp {
            column: drop_zone.x + 2,
            row: drop_zone.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(ui.pinned_convs, vec!["chat:c1"]);
    assert_eq!(app.config.pinned_convs, vec!["chat:c1"]);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message == "Pinned Zoe"));

    // 2. Pin "Mike" and "Alice" via TogglePinSelected -> verify exact non-alphabetical order ["c1", "c3", "c2"]!
    draw_once(&mut term, &mut app, &mut ui);
    let (mike_idx, _) = find_chat_row_rect(&app, &ui, "chat:c3");
    ui.nav_selected = mike_idx;
    dispatch(Action::TogglePinSelected, &mut app, &mut ui);
    draw_once(&mut term, &mut app, &mut ui);
    let (alice_idx, _) = find_chat_row_rect(&app, &ui, "chat:c2");
    ui.nav_selected = alice_idx;
    dispatch(Action::TogglePinSelected, &mut app, &mut ui);
    assert_eq!(ui.pinned_convs, vec!["chat:c1", "chat:c3", "chat:c2"]);
    assert_eq!(
        app.config.pinned_convs,
        vec!["chat:c1", "chat:c3", "chat:c2"]
    );

    // Verify nav_rows_cached respects exact pinned_convs order (Zoe, Mike, Alice).
    let rows_before_reorder = nav_pane::nav_rows_cached(&app, &ui);
    let pinned_keys_before: Vec<&str> = rows_before_reorder
        .iter()
        .skip(1)
        .take(3)
        .filter_map(|r| match r {
            NavRow::Chat { conv_key, .. } => Some(conv_key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(pinned_keys_before, vec!["chat:c1", "chat:c3", "chat:c2"]);

    // 3. Reorder pinned chats via drag: drag "Alice" (3rd pinned) UP onto "Zoe" (1st pinned) -> ["c2", "c1", "c3"]!
    draw_once(&mut term, &mut app, &mut ui);
    let (_, alice_rect) = find_chat_row_rect(&app, &ui, "chat:c2");
    let (_, zoe_rect) = find_chat_row_rect(&app, &ui, "chat:c1");
    dispatch(
        Action::Click {
            column: alice_rect.x + 2,
            row: alice_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        zoe_rect.x + 2,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    // Redraw while dragging to verify drag-drop overlay renders insertion bar + ghost cleanly.
    draw_once(&mut term, &mut app, &mut ui);
    dispatch(
        Action::MouseUp {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.pinned_convs, vec!["chat:c2", "chat:c1", "chat:c3"]);
    assert_eq!(
        app.config.pinned_convs,
        vec!["chat:c2", "chat:c1", "chat:c3"]
    );
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message == "Reordered pinned chats"));

    // Verify order persists across nav rebuild AND UiState::from_config reconstruction!
    let rows_after_reorder = nav_pane::nav_rows_cached(&app, &ui);
    let pinned_keys_after: Vec<&str> = rows_after_reorder
        .iter()
        .skip(1)
        .take(3)
        .filter_map(|r| match r {
            NavRow::Chat { conv_key, .. } => Some(conv_key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(pinned_keys_after, vec!["chat:c2", "chat:c1", "chat:c3"]);
    let reloaded_ui = UiState::from_config(&app.config);
    assert_eq!(
        reloaded_ui.pinned_convs,
        vec!["chat:c2", "chat:c1", "chat:c3"]
    );

    // 4. Reorder pinned chat DOWNWARD: drag "Alice" (1st) onto "Mike" (3rd) -> ["c1", "c3", "c2"]!
    draw_once(&mut term, &mut app, &mut ui);
    let (_, alice_rect) = find_chat_row_rect(&app, &ui, "chat:c2");
    let (_, mike_rect) = find_chat_row_rect(&app, &ui, "chat:c3");
    dispatch(
        Action::Click {
            column: alice_rect.x + 2,
            row: alice_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        mike_rect.x + 2,
        mike_rect.y,
        &mut app,
        &mut ui
    ));
    dispatch(
        Action::MouseUp {
            column: mike_rect.x + 2,
            row: mike_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.pinned_convs, vec!["chat:c1", "chat:c3", "chat:c2"]);

    // 5. Unpin via drag: drag pinned "Mike" onto unpinned "Bob" -> unpins Mike!
    draw_once(&mut term, &mut app, &mut ui);
    let (_, mike_rect) = find_chat_row_rect(&app, &ui, "chat:c3");
    let (_, bob_rect) = find_chat_row_rect(&app, &ui, "chat:c4");
    dispatch(
        Action::Click {
            column: mike_rect.x + 2,
            row: mike_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        bob_rect.x + 2,
        bob_rect.y,
        &mut app,
        &mut ui
    ));
    dispatch(
        Action::MouseUp {
            column: bob_rect.x + 2,
            row: bob_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.pinned_convs, vec!["chat:c1", "chat:c2"]);
    assert_eq!(app.config.pinned_convs, vec!["chat:c1", "chat:c2"]);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message == "Unpinned Mike"));

    // 6. Esc, right-click, and opening an overlay cancel active drag cleanly.
    draw_once(&mut term, &mut app, &mut ui);
    let (_, zoe_rect) = find_chat_row_rect(&app, &ui, "chat:c1");
    dispatch(
        Action::Click {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        zoe_rect.x + 5,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    assert!(ui.item_drag.is_active());
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(ui.item_drag.is_idle());

    dispatch(
        Action::Click {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        zoe_rect.x + 5,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    dispatch(
        Action::OpenContextMenuAt {
            column: zoe_rect.x + 5,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(ui.overlays.is_empty());

    dispatch(
        Action::Click {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(handle_mouse_drag(
        zoe_rect.x + 5,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    ui.push_overlay(Overlay::help());
    assert!(ui.item_drag.is_idle());
    ui.close_top_overlay();

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn wave_dd_click_without_drag_selects_chat_and_text_selection_unaffected() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    app.conversations = make_drag_test_conversations();
    app.bump_conversations_gen();
    ui.active_nav_tab = nav_pane::TAB_CHATS;
    ui.set_focus(Focus::Nav);

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    // 1. Click without drag (< 2 cells) selects chat normally on MouseUp.
    let (_, bob_rect) = find_chat_row_rect(&app, &ui, "chat:c4");
    dispatch(
        Action::Click {
            column: bob_rect.x + 2,
            row: bob_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());
    // 1-cell jitter stays Pending (does not activate drag).
    assert!(!handle_mouse_drag(
        bob_rect.x + 3,
        bob_rect.y,
        &mut app,
        &mut ui
    ));
    assert!(ui.item_drag.is_pending());
    dispatch(
        Action::MouseUp {
            column: bob_rect.x + 3,
            row: bob_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(app.active_conv_key.as_deref(), Some("chat:c4"));
    assert!(ui.pinned_convs.is_empty());

    // 2. Chat-body drag text selection remains completely unaffected.
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    let chat_area = ui.chat_scroll.area;
    assert!(chat_area.width > 10 && chat_area.height > 4);
    dispatch(
        Action::Click {
            column: chat_area.x + 2,
            row: chat_area.y + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(ui.drag_selection.is_pending());
    assert!(handle_mouse_drag(
        chat_area.x + 8,
        chat_area.y + 1,
        &mut app,
        &mut ui
    ));
    assert!(ui.drag_selection.is_active());
    dispatch(
        Action::MouseUp {
            column: chat_area.x + 8,
            row: chat_area.y + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.drag_selection.is_pending() && !ui.drag_selection.is_active());

    // 3. Alt+Drag on a nav chat row still arms DragSelectionState instead of item_drag.
    let (_, zoe_rect) = find_chat_row_rect(&app, &ui, "chat:c1");
    dispatch(
        Action::AltClick {
            column: zoe_rect.x + 2,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(ui.drag_selection.is_pending());
    assert!(handle_mouse_drag(
        zoe_rect.x + 7,
        zoe_rect.y,
        &mut app,
        &mut ui
    ));
    assert!(ui.drag_selection.is_active());
    dispatch(
        Action::MouseUp {
            column: zoe_rect.x + 7,
            row: zoe_rect.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.drag_selection.is_pending() && !ui.drag_selection.is_active());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn drag_selection_edge_scroll_keeps_offscreen_lines_for_copy() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let conv = "chat:c1";
    app.active_conv_key = Some(conv.into());
    app.active_target = Some(ConversationTarget::Chat {
        chat_id: "c1".into(),
    });
    app.messages = (0..30)
        .map(|i| crate::models::MessageItem {
            msg_key: format!("{conv}|m{i}"),
            conv_key: conv.into(),
            msg_id: format!("m{i}"),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: Some("u2".into()),
            author_name: format!("User{i}"),
            is_me: false,
            created_at: format!("2026-11-19T09:{:02}:00", i % 60),
            last_modified_at: None,
            deleted: false,
            importance: "normal".into(),
            message_type: "message".into(),
            body_html: format!("<p>Scrollable line number {i}</p>"),
            body_plain: format!("Scrollable line number {i}"),
            attachments: vec![],
            mentions: vec![],
            reactions: vec![],
            reply_count: 0,
            web_url: None,
            etag: None,
        })
        .collect();

    let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let draw = |term: &mut Terminal<TestBackend>, app: &mut AppState, ui: &mut UiState| {
        term.draw(|f| {
            crate::ui::draw(f, app, ui);
        })
        .unwrap();
    };
    draw(&mut term, &mut app, &mut ui);
    let chat = ui.chat_scroll.area;
    assert!(chat.y > 0 && ui.chat_scroll.total_lines > usize::from(chat.height));

    let rows: Vec<String> = {
        let buf = term.backend().buffer();
        (chat.top()..chat.bottom())
            .map(|y| {
                (chat.left()..chat.right())
                    .map(|x| buf[(x, y)].symbol())
                    .collect()
            })
            .collect()
    };
    let first_visible = (0..30)
        .find(|i| {
            rows.iter()
                .any(|r| r.contains(&format!("Scrollable line number {i}")))
        })
        .expect("some message body is visible");
    assert!(first_visible > 0, "chat must start scrolled to the tail");
    let (anchor_rel, anchor_off) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.contains("Scrollable line number 29")
                .then(|| (y, r.find("Scrollable").unwrap()))
        })
        .expect("newest message is visible");
    let ax = chat.x + anchor_off as u16;
    let ay = chat.y + anchor_rel as u16;

    // Press on the newest message, then drag above the pane: each drag edge-scrolls one line.
    dispatch(
        Action::Click {
            column: ax,
            row: ay,
        },
        &mut app,
        &mut ui,
    );
    for _ in 0..12 {
        handle_mouse_drag(ax, chat.y - 1, &mut app, &mut ui);
        draw(&mut term, &mut app, &mut ui);
    }
    assert!(ui.drag_selection.is_active());
    assert!(
        !ui.chat_scroll.follow_tail,
        "edge drag must scroll the chat up"
    );
    dispatch(
        Action::MouseUp {
            column: ax,
            row: chat.y - 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());

    // Scrolling back to the tail keeps the committed selection, including lines that were
    // offscreen when the drag started.
    ui.chat_scroll.bottom();
    draw(&mut term, &mut app, &mut ui);
    let text = ui.drag_selection.selected_text().expect("selection text");
    assert!(
        text.contains(&format!("Scrollable line number {}", first_visible - 1)),
        "offscreen line missing from selection: {text}"
    );
    assert!(text.contains("Scrollable line number 28"), "{text}");

    // Switching nav tabs clears the selection.
    dispatch(Action::SelectNavTab(1), &mut app, &mut ui);
    assert!(!ui.drag_selection.has_selection());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn status_bar_mouse_off_pill_is_clickable_and_reenables_capture() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = test_app_and_ui();
    let mut term = Terminal::new(TestBackend::new(160, 24)).unwrap();
    dispatch(Action::ToggleMouseCapture, &mut app, &mut ui);
    assert!(!ui.hover.capture_enabled);
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();

    let pill = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::MouseCapture))
        .expect("[Mouse: OFF] pill must register a hit target");
    let cells: Vec<String> = {
        let buf = term.backend().buffer();
        (0..buf.area.width)
            .map(|x| buf[(x, pill.y)].symbol().to_string())
            .collect()
    };
    let label: String = cells[usize::from(pill.x)..usize::from(pill.right())].concat();
    assert_eq!(label, "[Mouse: OFF]");
    // Plain shortcut prefix text (`j/k ...`) stays non-clickable.
    let jk = (0..cells.len() - 2)
        .find(|&i| cells[i] == "j" && cells[i + 1] == "/" && cells[i + 2] == "k")
        .expect("full key hints visible at 160 columns");
    assert!(!matches!(
        ui.hitmap.hit(pill.y, jk as u16),
        Some(HitTarget::Button(_))
    ));

    dispatch(
        Action::Click {
            column: pill.x + 1,
            row: pill.y,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture_sync, Some(true));
    term.draw(|f| {
        crate::ui::draw(f, &mut app, &mut ui);
    })
    .unwrap();
    assert!(ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::MouseCapture))
        .is_none());

    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn read_modes_distinguish_sidebar_preview_and_open() {
    use crate::config::MarkReadMode;
    use ratatui::{backend::TestBackend, Terminal};
    for mode in [
        MarkReadMode::OnOpen,
        MarkReadMode::Manual,
        MarkReadMode::Immediate,
    ] {
        for double_click in [false, true] {
            let (mut app, mut ui, _rx) =
                crate::ui::app::tests::make_mock_graph_app("http://127.0.0.1:1");
            app.config.mark_read_mode = mode;
            app.conversations = make_drag_test_conversations();
            let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
            term.draw(|frame| {
                crate::ui::draw(frame, &mut app, &mut ui);
            })
            .unwrap();
            let (idx, _) = find_chat_row_rect(&app, &ui, "chat:c4");
            ui.nav_selected = idx - 1;
            dispatch(Action::MoveDown, &mut app, &mut ui);
            assert_eq!(app.active_conv_key.as_deref(), Some("chat:c4"));
            let preview_count = if mode == MarkReadMode::Immediate {
                0
            } else {
                2
            };
            assert_eq!(
                app.active_conversation().unwrap().unread_count,
                preview_count
            );
            term.draw(|frame| {
                crate::ui::draw(frame, &mut app, &mut ui);
            })
            .unwrap();
            let (_, rect) = find_chat_row_rect(&app, &ui, "chat:c4");
            let click = |app: &mut AppState, ui: &mut UiState| {
                dispatch(
                    Action::Click {
                        column: rect.x,
                        row: rect.y,
                    },
                    app,
                    ui,
                );
                dispatch(
                    Action::MouseUp {
                        column: rect.x,
                        row: rect.y,
                    },
                    app,
                    ui,
                );
            };
            click(&mut app, &mut ui);
            assert_eq!(
                app.active_conversation().unwrap().unread_count,
                preview_count
            );
            if double_click {
                click(&mut app, &mut ui);
            } else {
                dispatch(Action::Activate, &mut app, &mut ui);
            }
            assert_eq!(
                app.active_conversation().unwrap().unread_count,
                if mode == MarkReadMode::Manual { 2 } else { 0 }
            );
        }
    }
}

#[tokio::test]
async fn manual_toggle_rolls_back_failed_graph_writes_in_both_directions() {
    use crate::ui::app::UiMsg;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fail = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_write = fail.clone();
    let router = axum::Router::new().route(
        "/chats/c4/{action}",
        axum::routing::post(move || async move {
            if fail_write.load(std::sync::atomic::Ordering::Relaxed) {
                axum::http::StatusCode::FORBIDDEN
            } else {
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (mut app, mut ui, mut rx) = crate::ui::app::tests::make_mock_graph_app(&base);
    app.conversations = make_drag_test_conversations();
    let target = app.conversations[3].target.clone();
    app.active_conv_key = Some(target.conv_key());
    app.active_target = Some(target);
    ui.set_focus(Focus::Chat);
    app.storage
        .upsert_conversations(&app.conversations)
        .unwrap();
    for (before, reject) in [(2, false), (0, false), (1, true), (0, true)] {
        fail.store(reject, std::sync::atomic::Ordering::Relaxed);
        app.conversations[3].unread_count = before;
        let action = crate::ui::event::resolve_key_with_leader(
            KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
            &mut ui,
        )
        .unwrap();
        dispatch(action, &mut app, &mut ui);
        assert_eq!(app.conversations[3].unread_count, i32::from(before == 0));
        let done = rx.recv().await.unwrap();
        assert!(
            matches!(&done, UiMsg::ReadStateFinished {result, ..} if result.is_err() == reject)
        );
        app.handle_ui_msg(&mut ui, done);
        if !reject {
            assert_eq!(
                app.storage
                    .get_conversation("chat:c4")
                    .unwrap()
                    .unwrap()
                    .unread_count,
                i32::from(before == 0)
            );
            continue;
        }
        assert_eq!(app.conversations[3].unread_count, before);
        assert!(ui
            .toasts
            .current()
            .unwrap()
            .message
            .contains("Press m to retry"));
    }
}

#[tokio::test]
async fn ctrl_v_in_search_delegates_clipboard_and_routes_text_to_modal() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let (mut app, mut ui) = test_app_and_ui();
    ui.push_overlay(Overlay::search());
    let key = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL);
    let action = crate::ui::event::resolve_key_with_leader(key, &mut ui).unwrap();
    assert_eq!(action, Action::PasteClipboard);
    let mut modal = ui.overlays.pop().unwrap();
    assert!(matches!(
        modal.handle(&action, &app, &ui),
        OverlayOutcome::NotHandled
    ));
    ui.overlays.push(modal);
    dispatch(Action::Paste("clipboard text".into()), &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::Search(s)) if s.query == "clipboard text"));
    assert!(ui.composer.is_empty());
}
