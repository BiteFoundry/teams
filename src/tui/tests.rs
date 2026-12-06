use std::time::{Duration, Instant};

use bitefoundry_media::pixel_layer::{
    mark_always_update_rects, parse_pixel_key, PixelLayerTracker,
};
use bitefoundry_tui_chrome::{
    event_invalidates_hitmap, PasteBurstDetector, TermEventBacklog, WHICH_KEY_TIMEOUT,
};
use bitefoundry_tui_mouse::{
    write_disable_mouse as write_vt_mouse_disable, write_enable_mouse_any as write_vt_mouse_enable,
    VT_DISABLE_MOUSE, VT_ENABLE_MOUSE_ANY,
};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    Event as CrosstermEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use tokio::sync::mpsc;

use crate::img_preview::{ActivePixelGraphic, TerminalImageProtocol};
use crate::sync::SyncCommand;
use crate::ui::{self, overlays::Overlay};

use super::input::{process_terminal_event_with_burst, EventLoopState};
use super::{
    next_ui_deadline, pixel_graphics_allowed_for_overlays, LayoutSnapshot, SPINNER_TICK_INTERVAL,
};

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn paste_burst_detector_coalesces_multiline_burst() {
    let mut d = PasteBurstDetector::default();
    for ch in ['h', 'i'] {
        let k = press(KeyCode::Char(ch), KeyModifiers::NONE);
        assert!(PasteBurstDetector::is_candidate_key(&k));
        d.push(k);
    }
    let altgr_at = press(
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert!(PasteBurstDetector::is_candidate_key(&altgr_at));
    d.push(altgr_at);
    d.push(press(KeyCode::Enter, KeyModifiers::NONE));
    d.push(press(KeyCode::Char('b'), KeyModifiers::SHIFT));
    assert_eq!(d.into_paste_or_keys(), Ok("hi@\nb".to_string()));
}

#[test]
fn paste_burst_detector_preserves_single_enter_and_plain_typing() {
    let mut single_enter = PasteBurstDetector::default();
    single_enter.push(press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(single_enter.into_paste_or_keys().is_err());

    let mut plain_typing = PasteBurstDetector::default();
    plain_typing.push(press(KeyCode::Char('a'), KeyModifiers::NONE));
    plain_typing.push(press(KeyCode::Char('b'), KeyModifiers::NONE));
    assert!(plain_typing.into_paste_or_keys().is_err());

    let mut only_enters = PasteBurstDetector::default();
    only_enters.push(press(KeyCode::Enter, KeyModifiers::NONE));
    only_enters.push(press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(only_enters.into_paste_or_keys().is_err());

    assert!(!PasteBurstDetector::is_candidate_key(&press(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL
    )));
    assert!(!PasteBurstDetector::is_candidate_key(&press(
        KeyCode::Enter,
        KeyModifiers::ALT
    )));
}

// F-2: keys the runner already queued are typed before newer keys still in the channel
// (`abcdef` used to arrive as `acdefb`).
#[tokio::test]
async fn regression_f2_burst_typing_drains_backlog_before_channel() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    ui.set_focus(crate::ui::app::Focus::Composer);
    let key = |c| CrosstermEvent::Key(press(KeyCode::Char(c), KeyModifiers::NONE));
    let mut backlog = TermEventBacklog::new();
    backlog.push(key('a'));
    backlog.push(key('b'));
    let (tx, mut rx) = mpsc::unbounded_channel();
    for c in ['c', 'd', 'e', 'f'] {
        tx.send(key(c)).unwrap();
    }
    let mut loop_state = EventLoopState {
        dirty: false,
        pending_cell_px_refresh: false,
        last_activity_sent: None,
        window_focused: None,
    };
    // Same order as the runner's backlog drain.
    while let Some(ev) = backlog.pop() {
        process_terminal_event_with_burst(
            ev,
            &mut backlog,
            &mut rx,
            &mut app,
            &mut ui,
            &mut loop_state,
        )
        .await;
    }
    assert_eq!(ui.composer.text(), "abcdef");
    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[test]
fn mark_always_update_rects_forces_diff_for_identical_cells() {
    let prev = Buffer::with_lines(["hello world", "second line"]);
    let mut next = Buffer::with_lines(["hello world", "second line"]);
    assert!(prev.diff(&next).is_empty());

    mark_always_update_rects(&mut next, &[Rect::new(2, 0, 3, 1)]);
    let repainted: Vec<(u16, u16)> = prev.diff(&next).iter().map(|&(x, y, _)| (x, y)).collect();
    // Mirrors the pixel erase: 1 col left (CJK edge), +2 cols right and +2 rows down, clipped to
    // the 2-row buffer -> cols 1..=6 on both rows (12 cells); every other cell stays untouched.
    let expected: Vec<(u16, u16)> = (0..2).flat_map(|y| (1..=6).map(move |x| (x, y))).collect();
    assert_eq!(repainted, expected);
}

#[test]
fn test_parse_pixel_key_extracts_base_and_crop() {
    assert_eq!(
        parse_pixel_key("m1:att1:92x140:sixel#crop:2,10,80,25").as_tuple(),
        ("m1:att1:92x140:sixel", Some((2, 10, 80, 25)))
    );
    assert_eq!(
        parse_pixel_key("m1:att1:92x140:sixel").as_tuple(),
        ("m1:att1:92x140:sixel", None)
    );
    assert_eq!(
        parse_pixel_key("m1:att1:92x140:sixel#crop:bad").as_tuple(),
        ("m1:att1:92x140:sixel#crop:bad", None)
    );
}

#[test]
fn test_pixel_tracker_erase_switch_sixel_crop_and_resize() {
    let mut tracker = PixelLayerTracker::default();
    let img_a = ActivePixelGraphic {
        cache_key: "m1:att1:80x120:sixel#crop:0,0,80,24".to_string(),
        rect: Rect::new(4, 2, 80, 24),
        protocol: TerminalImageProtocol::Sixel,
        cols: 80,
        rows: 24,
        payload_len: 4096,
    };
    tracker.commit(vec![img_a.clone()], (120, 36));

    // Same graphic & size -> skip erase and emit
    let noop = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36));
    assert!(!noop.erase_and_redraw);
    assert!(!noop.emit_desired);

    // Sixel crop-only scroll on exact same rect -> emit without full-screen clear flicker
    let img_a_scrolled = ActivePixelGraphic {
        cache_key: "m1:att1:80x120:sixel#crop:0,6,80,24".to_string(),
        ..img_a.clone()
    };
    let scroll_plan = tracker.plan_transition(&[img_a_scrolled], (120, 36));
    assert!(!scroll_plan.erase_and_redraw);
    assert!(scroll_plan.emit_desired);

    // Closing modal / switching chat -> erase previous rect and redraw
    let close_plan = tracker.plan_transition(&[], (120, 36));
    assert!(close_plan.erase_and_redraw);
    assert!(!close_plan.delete_kitty);
    assert_eq!(close_plan.erase_rects, vec![img_a.rect]);
    assert!(!close_plan.emit_desired);

    // Terminal resize with same graphic still forces erase + redraw + re-emit
    let resize_plan = tracker.plan_transition(&[img_a], (130, 36));
    assert!(resize_plan.erase_and_redraw);
    assert!(resize_plan.emit_desired);
}

#[test]
fn test_overlay_z_order_guard_blocks_pixels_under_other_modals() {
    assert!(!pixel_graphics_allowed_for_overlays(&[]));
    assert!(!pixel_graphics_allowed_for_overlays(&[
        Overlay::command_palette()
    ]));

    let preview = crate::ui::overlays::image_preview::ImagePreviewOverlay {
        items: Vec::new(),
        index: 0,
        zoom_pct: 100,
        scroll_y: 0,
        scroll_x: 0,
        error: None,
    };
    assert!(pixel_graphics_allowed_for_overlays(&[
        Overlay::ImagePreview(preview.clone())
    ]));
    assert!(pixel_graphics_allowed_for_overlays(&[
        Overlay::html_preview(None, "<p>hi</p>".to_string())
    ]));
    assert!(!pixel_graphics_allowed_for_overlays(&[
        Overlay::ImagePreview(preview),
        Overlay::confirm("Quit?", None),
    ]));
    assert!(!pixel_graphics_allowed_for_overlays(&[
        Overlay::html_preview(None, "<p>hi</p>".to_string()),
        Overlay::confirm("Quit?", None),
    ]));
}

#[test]
fn test_vt_mouse_enable_and_disable_ansi_sequences() {
    let mut enable_buf = Vec::new();
    write_vt_mouse_enable(&mut enable_buf).unwrap();
    assert_eq!(String::from_utf8(enable_buf).unwrap(), VT_ENABLE_MOUSE_ANY);
    assert!(VT_ENABLE_MOUSE_ANY.contains("\x1b[?1003h"));

    let mut disable_buf = Vec::new();
    write_vt_mouse_disable(&mut disable_buf).unwrap();
    assert_eq!(String::from_utf8(disable_buf).unwrap(), VT_DISABLE_MOUSE);
    assert!(VT_DISABLE_MOUSE.contains("\x1b[?1003l"));
}

#[test]
fn event_invalidates_hitmap_for_clicks_scrolls_and_resizes() {
    let click = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 10,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    let wheel = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 10,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    let moved = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 10,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    assert!(event_invalidates_hitmap(&click));
    assert!(event_invalidates_hitmap(&wheel));
    assert!(event_invalidates_hitmap(&CrosstermEvent::Resize(100, 30)));
    assert!(!event_invalidates_hitmap(&moved));
    assert!(!event_invalidates_hitmap(&CrosstermEvent::Key(press(
        KeyCode::Char('a'),
        KeyModifiers::NONE
    ))));
}

#[tokio::test]
async fn event_reader_channel_try_recv_is_non_blocking_and_wakes_immediately() {
    let (tx, mut rx) = mpsc::unbounded_channel::<CrosstermEvent>();

    // Empty queue returns immediately without blocking.
    let t0 = Instant::now();
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(t0.elapsed() < Duration::from_millis(5));

    // Async recv wakes immediately on single keystroke without waiting for any tick.
    let tx_bg = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let _ = tx_bg.send(CrosstermEvent::Key(press(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        )));
    });
    let t1 = Instant::now();
    let ev = tokio::time::timeout(Duration::from_millis(100), rx.recv())
        .await
        .expect("recv must wake immediately");
    assert!(matches!(
        ev,
        Some(CrosstermEvent::Key(KeyEvent {
            code: KeyCode::Char('a'),
            ..
        }))
    ));
    assert!(t1.elapsed() < Duration::from_millis(80));

    // Subsequent try_recv does not poison future async recv wakers.
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    let _ = tx.send(CrosstermEvent::Key(press(
        KeyCode::Char('b'),
        KeyModifiers::NONE,
    )));
    let ev2 = tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .expect("second recv must wake immediately after try_recv");
    assert!(matches!(
        ev2,
        Some(CrosstermEvent::Key(KeyEvent {
            code: KeyCode::Char('b'),
            ..
        }))
    ));

    // Dropping all senders reports clean EOF.
    drop(tx);
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn next_ui_deadline_returns_none_when_idle_and_earliest_when_active() {
    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    let now = Instant::now();

    // Completely idle: no spinner, no running task, no toasts -> None (0 wakeups/sec).
    assert_eq!(next_ui_deadline(&app, &ui, now), None);

    // Syncing active -> 120ms spinner deadline.
    app.syncing = true;
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );
    app.syncing = false;

    // Poll retrying active -> 120ms spinner deadline.
    ui.poll_retrying = true;
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );
    ui.poll_retrying = false;

    // Running background task -> 120ms spinner deadline.
    ui.tasks.begin("Loading history");
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );
    ui.tasks.finish("Loading history", None);
    assert_eq!(next_ui_deadline(&app, &ui, now), None);

    // Toast active while otherwise idle -> exact toast expiry deadline.
    let toast_expiry = now + Duration::from_secs(4);
    ui.toasts.push(crate::ui::toast::Toast {
        message: "Saved".to_string(),
        level: crate::ui::toast::ToastKind::Success,
        created_at: now,
        ttl: Duration::from_secs(4),
    });
    assert_eq!(next_ui_deadline(&app, &ui, now), Some(toast_expiry));

    // Both spinner (120ms) and toast (4s) active -> earliest deadline (spinner).
    app.syncing = true;
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );

    // Toast expiring sooner than 120ms wins over spinner.
    let soon_expiry = now + Duration::from_millis(40);
    ui.toasts.push(crate::ui::toast::Toast {
        message: "Urgent".to_string(),
        level: crate::ui::toast::ToastKind::Info,
        created_at: now,
        ttl: Duration::from_millis(40),
    });
    assert_eq!(next_ui_deadline(&app, &ui, now), Some(soon_expiry));

    // Leader popup expiry is wired into `next_ui_deadline` (0% idle CPU when cleared).
    app.syncing = false;
    ui.toasts.clear();
    assert_eq!(next_ui_deadline(&app, &ui, now), None);
    ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new('g', now));
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + WHICH_KEY_TIMEOUT)
    );
    ui.leader = None;
    assert_eq!(next_ui_deadline(&app, &ui, now), None);
    app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn layout_snapshot_is_copy_and_tracks_active_conv_epoch() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<LayoutSnapshot>();

    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    let snap1 = LayoutSnapshot::capture(&app, &ui);
    let snap1_copy = snap1;
    assert_eq!(snap1, snap1_copy);

    app.set_active_conv_key(Some("chat:alpha".to_string()));
    let snap2 = LayoutSnapshot::capture(&app, &ui);
    assert_ne!(snap1, snap2);
    assert_eq!(snap2.active_conv_epoch, snap1.active_conv_epoch + 1);

    // Setting the exact same key does not spuriously bump the epoch.
    app.set_active_conv_key(Some("chat:alpha".to_string()));
    assert_eq!(LayoutSnapshot::capture(&app, &ui), snap2);

    app.set_active_conv_key(Some("chat:beta".to_string()));
    let snap3 = LayoutSnapshot::capture(&app, &ui);
    assert_ne!(snap2, snap3);

    // Toggling zoom or opening a leader popup forces immediate hitmap refresh.
    ui.zoomed_pane = Some(ui::app::Focus::Chat);
    let snap4 = LayoutSnapshot::capture(&app, &ui);
    assert_ne!(snap3, snap4);

    ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new(
        'g',
        Instant::now(),
    ));
    let snap5 = LayoutSnapshot::capture(&app, &ui);
    assert_ne!(snap4, snap5);
    app.sync_ctrl.request(SyncCommand::Shutdown);
}
