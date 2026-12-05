use super::*;

fn teams_msg_with_attachments() -> MessageItem {
    MessageItem {
        msg_key: "chat:c1|msg-9".to_string(),
        conv_key: "chat:c1".to_string(),
        msg_id: "msg-9".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Tester".to_string(),
        is_me: false,
        created_at: "2026-11-15T10:00:00Z".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: String::new(),
        body_plain: String::new(),
        attachments: vec![
            AttachmentInfo {
                id: "att-pdf".to_string(),
                content_type: "application/pdf".to_string(),
                content_url: None,
                name: Some("doc.pdf".to_string()),
                content_json: None,
                thumbnail_url: None,
            },
            AttachmentInfo {
                id: "att-png".to_string(),
                content_type: "image/png".to_string(),
                content_url: None,
                name: Some("shot1.png".to_string()),
                content_json: None,
                thumbnail_url: None,
            },
            AttachmentInfo {
                id: "att-jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                content_url: None,
                name: Some("photo2.jpg".to_string()),
                content_json: None,
                thumbnail_url: None,
            },
        ],
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    }
}

#[test]
fn filters_only_images_and_cycles_and_zooms() {
    let msg = teams_msg_with_attachments();
    let mut overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(2)).unwrap();
    assert_eq!(overlay.items.len(), 2);
    assert_eq!(overlay.index, 1);
    assert_eq!(overlay.current().unwrap().att_id(), "att-jpg");

    assert!(matches!(
        overlay.handle(&Action::Input('[')),
        OverlayOutcome::Dispatch(Action::LoadPreviewImage)
    ));
    assert_eq!(overlay.index, 0);
    assert_eq!(overlay.current().unwrap().att_id(), "att-png");

    overlay.handle(&Action::Input('+'));
    assert_eq!(overlay.zoom_pct, 125);
    let fit_125 = overlay.fit_box(120, 40);
    overlay.handle(&Action::Input('-'));
    let fit_100 = overlay.fit_box(120, 40);
    assert_eq!(fit_125.view_cols, fit_100.view_cols);
    assert_eq!(fit_125.view_rows, fit_100.view_rows);
    assert_eq!(fit_125.zoom_pct, 125);
    assert_eq!(fit_100.zoom_pct, 100);
    assert!(fit_125.scrollable && fit_100.scrollable);
    overlay.handle(&Action::Input('-'));
    assert_eq!(overlay.zoom_pct, 75);

    assert!(matches!(
        overlay.handle(&Action::Input('d')),
        OverlayOutcome::Dispatch(Action::DownloadPreviewImage)
    ));
    assert!(matches!(
        overlay.handle(&Action::Input('v')),
        OverlayOutcome::Close
    ));
}

fn make_test_app_and_ui() -> (AppState, UiState) {
    let cfg = crate::config::AppConfig::default();
    let auth = crate::auth::AuthManager::new(cfg.clone()).unwrap();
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

#[test]
fn zoom_reset_protocol_cycle_and_scroll_wheel_controls() {
    let msg = teams_msg_with_attachments();
    let mut overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(1)).unwrap();
    assert_eq!(overlay.zoom_pct, 100);
    assert_eq!(overlay.scroll_y, 0);

    // Mouse scroll down / j / PgDn scroll vertically; scroll up / k / g scroll back up.
    assert_eq!(
        overlay.handle(&Action::MouseScroll {
            delta: 3,
            column: 10,
            row: 10,
        }),
        OverlayOutcome::Handled
    );
    assert_eq!(overlay.scroll_y, 3);
    assert_eq!(overlay.handle(&Action::Input('j')), OverlayOutcome::Handled);
    assert_eq!(overlay.scroll_y, 5);
    assert_eq!(overlay.handle(&Action::Input('k')), OverlayOutcome::Handled);
    assert_eq!(overlay.scroll_y, 3);
    assert_eq!(
        overlay.handle(&Action::MouseScroll {
            delta: -3,
            column: 10,
            row: 10,
        }),
        OverlayOutcome::Handled
    );
    assert_eq!(overlay.scroll_y, 0);

    // '+'/'-'/'0' control zoom; '0' resets zoom and scroll offsets.
    assert_eq!(
        overlay.handle(&Action::Input('+')),
        OverlayOutcome::Dispatch(Action::LoadPreviewImage)
    );
    assert_eq!(overlay.zoom_pct, 125);
    overlay.handle(&Action::Input('j'));
    assert_eq!(
        overlay.handle(&Action::Input('0')),
        OverlayOutcome::Dispatch(Action::LoadPreviewImage)
    );
    assert_eq!(overlay.zoom_pct, 100);
    assert_eq!(overlay.scroll_y, 0);

    // 'p' dispatches CycleImageProtocol; internal dispatch actions pass through as NotHandled.
    assert_eq!(
        overlay.handle(&Action::Input('p')),
        OverlayOutcome::Dispatch(Action::CycleImageProtocol)
    );
    assert_eq!(
        overlay.handle(&Action::CycleImageProtocol),
        OverlayOutcome::NotHandled
    );
    assert_eq!(
        overlay.handle(&Action::LoadPreviewImage),
        OverlayOutcome::NotHandled
    );
    assert_eq!(
        overlay.handle(&Action::DownloadPreviewImage),
        OverlayOutcome::NotHandled
    );
}

#[tokio::test]
async fn draw_sync_renders_protocol_badges_sets_pending_and_skips_active_cells() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = make_test_app_and_ui();
    let msg = teams_msg_with_attachments();
    let mut overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(1)).unwrap();
    let area = Rect::new(0, 0, 100, 30);
    let fit = overlay.fit_box(area.width, area.height);

    // Verify title protocol badge across all 4 protocols.
    for (proto, badge) in [
        (img_preview::TerminalImageProtocol::Sixel, "[Sixel]"),
        (img_preview::TerminalImageProtocol::Kitty, "[Kitty]"),
        (img_preview::TerminalImageProtocol::ITerm2, "[iTerm2]"),
        (img_preview::TerminalImageProtocol::Halfblock, "[Halfblock]"),
    ] {
        ui.graphics_caps.protocol = proto;
        ui.active_pixel_graphics.clear();
        ui.pending_pixel_graphics.clear();
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::default();
        terminal
            .draw(|frame| {
                overlay.draw_sync(frame, area, &app, &mut ui, &mut hitmap);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let top_row: String = (0..area.width).map(|x| buf[(x, 1)].symbol()).collect();
        assert!(
            top_row.contains(badge),
            "expected {badge} in title row: {top_row}"
        );
    }

    // Insert a cached Sixel image and verify pending_pixel_graphic + set_skip(true).
    let proto = img_preview::TerminalImageProtocol::Sixel;
    ui.graphics_caps.protocol = proto;
    let cur = overlay.current().unwrap();
    let cache_key = AppState::preview_image_cache_key(
        cur.owner_id(),
        cur.att_id(),
        fit.view_cols,
        fit.view_rows,
        fit.zoom_pct,
        ui.graphics_caps.cell_px,
        proto,
    );
    app.insert_image_cache(
        cache_key.clone(),
        crate::ui::app::tests::make_test_rendered_image(
            320,
            200,
            40,
            12,
            "PNG".to_string(),
            Vec::new(),
            proto,
            Some("\x1bPq#0;2;100;0;0#0!\x1b\\".to_string()),
        ),
    );

    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut hitmap = HitMap::default();

    // First frame (active_pixel_graphic = None): pending is populated, cells NOT skipped.
    terminal
        .draw(|frame| {
            overlay.draw_sync(frame, area, &app, &mut ui, &mut hitmap);
        })
        .unwrap();
    let pending = ui
        .pending_pixel_graphics
        .first()
        .cloned()
        .expect("pending_pixel_graphics must be populated for pixel protocol");
    assert_eq!(pending.cache_key, cache_key);
    assert_eq!(pending.protocol, proto);
    assert_eq!(pending.rect.width, 40);
    assert_eq!(pending.rect.height, 12);

    // Simulate tui.rs painting the graphic and recording active_pixel_graphics.
    ui.active_pixel_graphics = vec![(pending.cache_key.clone(), pending.rect, pending.protocol)];

    // Second frame with matching active_pixel_graphic: cells inside rect MUST have skip == true.
    let mut skipped_inside = 0usize;
    let mut unskipped_border = 0usize;
    terminal
        .draw(|frame| {
            overlay.draw_sync(frame, area, &app, &mut ui, &mut hitmap);
            let buf = frame.buffer_mut();
            for y in pending.rect.top()..pending.rect.bottom() {
                for x in pending.rect.left()..pending.rect.right() {
                    if buf[(x, y)].diff_option == ratatui::buffer::CellDiffOption::Skip {
                        skipped_inside += 1;
                    }
                }
            }
            let modal = ImagePreviewOverlay::modal_rect(area);
            if buf[(modal.x, modal.y)].diff_option != ratatui::buffer::CellDiffOption::Skip {
                unskipped_border += 1;
            }
        })
        .unwrap();
    assert_eq!(
        skipped_inside,
        (pending.rect.width as usize) * (pending.rect.height as usize)
    );
    assert_eq!(unskipped_border, 1);

    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[test]
fn from_teams_message_extracts_inline_hosted_content_screenshot() {
    let mut msg = teams_msg_with_attachments();
    msg.msg_id = "m1".to_string();
    msg.attachments.clear();
    msg.body_html =
        "<p>Look:</p><img src=\"https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/1/$value\">"
            .to_string();

    let overlay = ImagePreviewOverlay::from_teams_message(&msg, None)
        .expect("inline hostedContents img must produce preview overlay");
    assert_eq!(overlay.items.len(), 1);
    assert_eq!(overlay.current().unwrap().att_id(), "hosted:1");
}

#[tokio::test]
async fn tall_image_scroll_clamps_and_renders_scrollbar_and_close_pill() {
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
    use ratatui::{backend::TestBackend, Terminal};
    use std::io::Cursor;

    let img: RgbaImage = ImageBuffer::from_fn(400, 2000, |x, y| {
        Rgba([((x * 255) / 400) as u8, ((y * 255) / 2000) as u8, 160, 255])
    });
    let mut png_buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut png_buf, ImageFormat::Png)
        .unwrap();
    let png = png_buf.into_inner();

    let area = Rect::new(0, 0, 100, 30);
    let msg = teams_msg_with_attachments();

    for proto in [
        TerminalImageProtocol::Halfblock,
        TerminalImageProtocol::Sixel,
    ] {
        let (mut app, mut ui) = make_test_app_and_ui();
        ui.graphics_caps = img_preview::TerminalGraphicsCaps {
            protocol: proto,
            cell_px: (8, 16),
            cell_px_exact: true,
        };

        let mut overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(1)).unwrap();
        let fit = overlay.fit_box(area.width, area.height);
        let rendered =
            img_preview::decode_and_render_for_protocol(&png, fit, (25, 25, 25), ui.graphics_caps)
                .unwrap();
        let total_rows = if proto == TerminalImageProtocol::Halfblock {
            rendered.lines.len() as u16
        } else {
            rendered.rows
        };
        let rect = ImagePreviewOverlay::modal_rect(area);
        let img_area = Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(3),
        );
        let expected_max_scroll = bitefoundry_tui_preview::compute_image_viewport(
            img_area,
            rendered.cols,
            total_rows,
            0,
            0,
            false,
        )
        .max_pan_y;
        assert!(
            expected_max_scroll > 0,
            "expected scrollable tall image for {proto:?}"
        );

        let cur = overlay.current().unwrap();
        let base_key = AppState::preview_image_cache_key(
            cur.owner_id(),
            cur.att_id(),
            fit.view_cols,
            fit.view_rows,
            fit.zoom_pct,
            ui.graphics_caps.cell_px,
            proto,
        );
        app.insert_image_cache(base_key.clone(), rendered);

        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|frame| {
                ui.pending_pixel_graphics.clear();
                hitmap.clear();
                overlay.draw_sync(frame, area, &app, &mut ui, &mut hitmap);
            })
            .unwrap();

        // [✕ Esc] close pill registered
        let close_region = hitmap
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .expect("expected [✕ Esc] close pill hit target");
        assert_eq!(close_region.y, rect.y);

        // Scrollbar rendered on right inner column
        let sb_x = rect.right() - 2;
        let buf = terminal.backend().buffer();
        let has_sb =
            (rect.y + 1..rect.bottom() - 2).any(|y| !buf[(sb_x, y)].symbol().trim().is_empty());
        assert!(has_sb, "expected scrollbar glyph for {proto:?}");

        if proto == TerminalImageProtocol::Sixel {
            let pg0 = ui
                .pending_pixel_graphics
                .first()
                .cloned()
                .expect("pending sixel");
            assert!(pg0.cache_key.starts_with(&format!("{base_key}#crop:0,0,")));
        }

        // Scroll to bottom -> clamps in-place on draw
        overlay.handle(&Action::NavLast);
        assert_eq!(overlay.scroll_y, u16::MAX);
        terminal
            .draw(|frame| {
                ui.pending_pixel_graphics.clear();
                hitmap.clear();
                overlay.draw_sync(frame, area, &app, &mut ui, &mut hitmap);
            })
            .unwrap();
        assert_eq!(overlay.scroll_y, expected_max_scroll);

        if proto == TerminalImageProtocol::Sixel {
            let pg_bot = ui
                .pending_pixel_graphics
                .first()
                .cloned()
                .expect("pending sixel bottom");
            assert!(pg_bot
                .cache_key
                .starts_with(&format!("{base_key}#crop:0,{expected_max_scroll},")));
        }

        app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
    }
}

#[test]
fn viewport_dimensions_fit_box_and_cache_key_vary_by_cell_px_and_zoom() {
    let msg = teams_msg_with_attachments();
    let mut overlay = ImagePreviewOverlay::from_teams_message(&msg, Some(1)).unwrap();

    let (vw, vh) = ImagePreviewOverlay::viewport_dimensions(180, 30);
    assert_eq!(vw, 174);
    assert_eq!(vh, 25);

    let fit_100 = overlay.fit_box(180, 30);
    assert_eq!(
        fit_100,
        img_preview::FitBox {
            view_cols: 174,
            view_rows: 25,
            zoom_pct: 100,
            scrollable: true,
        }
    );

    overlay.zoom_in();
    let fit_125 = overlay.fit_box(180, 30);
    assert_eq!(fit_125.view_cols, vw);
    assert_eq!(fit_125.view_rows, vh);
    assert_eq!(fit_125.zoom_pct, 125);

    let k_a = AppState::preview_image_cache_key(
        "m1",
        "att1",
        fit_100.view_cols,
        fit_100.view_rows,
        fit_100.zoom_pct,
        (10, 20),
        TerminalImageProtocol::Sixel,
    );
    let k_b = AppState::preview_image_cache_key(
        "m1",
        "att1",
        fit_100.view_cols,
        fit_100.view_rows,
        fit_100.zoom_pct,
        (16, 32),
        TerminalImageProtocol::Sixel,
    );
    let k_c = AppState::preview_image_cache_key(
        "m1",
        "att1",
        fit_125.view_cols,
        fit_125.view_rows,
        fit_125.zoom_pct,
        (10, 20),
        TerminalImageProtocol::Sixel,
    );
    assert_ne!(k_a, k_b);
    assert_ne!(k_a, k_c);
}
