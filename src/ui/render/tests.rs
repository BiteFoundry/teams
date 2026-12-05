use ratatui::layout::Rect;

use crate::ui::app::NarrowPane;

use super::*;

#[test]
fn responsive_layout_breakpoints() {
    assert_eq!(layout_mode(140), LayoutMode::Wide);
    assert_eq!(layout_mode(120), LayoutMode::Wide);
    assert_eq!(layout_mode(119), LayoutMode::Medium);
    assert_eq!(layout_mode(80), LayoutMode::Medium);
    assert_eq!(layout_mode(79), LayoutMode::Narrow);
}

#[test]
fn wide_layout_includes_thread_drawer_when_open() {
    let area = Rect::new(0, 0, 140, 40);
    let closed = compute_layout(area, true, false, true, NarrowPane::Chat, 4);
    assert!(closed.top_bar.is_none());
    assert!(closed.rail.is_none());
    assert_eq!(closed.nav.map(|r| r.width), Some(28));
    assert!(closed.chat.is_some());
    assert_eq!(closed.nav.unwrap().right() + 1, closed.chat.unwrap().x);
    assert!(closed.thread.is_none());

    let open = compute_layout(area, true, true, true, NarrowPane::Chat, 4);
    assert!(open.chat.is_some());
    assert!(open.thread.is_some());
    assert_eq!(open.chat.unwrap().right() + 1, open.thread.unwrap().x);
    assert!(open.composer.is_some());
}

#[test]
fn minimal_chrome_layout_supports_two_row_composer_and_medium_breakpoints() {
    let wide = Rect::new(0, 0, 140, 40);
    let min_comp =
        compute_layout_with_options(wide, false, false, true, NarrowPane::Chat, 2, true, true);
    assert!(min_comp.top_bar.is_none());
    assert!(min_comp.rail.is_none());
    assert!(min_comp.nav.is_none());
    assert_eq!(min_comp.composer.map(|r| r.height), Some(2));

    let med100 = compute_layout(
        Rect::new(0, 0, 100, 30),
        true,
        false,
        true,
        NarrowPane::Chat,
        2,
    );
    assert_eq!(med100.nav.map(|r| r.width), Some(26));
    assert_eq!(med100.nav.unwrap().right() + 1, med100.chat.unwrap().x);

    let med85 = compute_layout(
        Rect::new(0, 0, 85, 30),
        true,
        false,
        true,
        NarrowPane::Chat,
        2,
    );
    assert_eq!(med85.nav.map(|r| r.width), Some(24));
    assert_eq!(med85.nav.unwrap().right() + 1, med85.chat.unwrap().x);
}

#[test]
fn narrow_layout_switches_single_pane() {
    let area = Rect::new(0, 0, 72, 24);
    let list = compute_layout(area, true, true, true, NarrowPane::List, 3);
    assert!(list.nav.is_some());
    assert!(list.chat.is_none());
    assert!(list.composer.is_none());

    let chat = compute_layout(area, true, true, true, NarrowPane::Chat, 3);
    assert!(chat.nav.is_none());
    assert!(chat.chat.is_some());
    assert!(chat.composer.is_some());

    let thread = compute_layout(area, true, true, true, NarrowPane::Thread, 3);
    assert!(thread.thread.is_some());
    assert!(thread.composer.is_some());
}

#[tokio::test]
async fn draw_resets_hidden_pane_rects_and_medium_thread_scrolls_thread() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
    let conv = "chan:t1:ch1";
    app.active_conv_key = Some(conv.to_string());
    app.active_target = Some(crate::models::ConversationTarget::Channel {
        team_id: "t1".to_string(),
        channel_id: "ch1".to_string(),
    });
    let root = crate::models::MessageItem {
        msg_key: format!("{conv}|r1"),
        conv_key: conv.to_string(),
        msg_id: "r1".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Alice".to_string(),
        is_me: false,
        created_at: "2026-11-20T00:00:00Z".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: "<p>root</p>".to_string(),
        body_plain: "root".to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 1,
        web_url: None,
        etag: None,
    };
    app.messages = vec![root.clone()];
    app.active_thread = Some(crate::models::ThreadView {
        conv_key: conv.to_string(),
        root,
        replies: Vec::new(),
    });

    let mut wide_term = Terminal::new(TestBackend::new(140, 30)).unwrap();
    wide_term
        .draw(|f| {
            draw(f, &mut app, &mut ui);
        })
        .unwrap();
    assert!(ui.nav_area.width > 0);
    assert!(ui.chat_scroll.area.width > 0);
    assert_eq!(ui.thread_scroll.area, Rect::default());

    ui.show_nav_rail = false;
    wide_term
        .draw(|f| {
            draw(f, &mut app, &mut ui);
        })
        .unwrap();
    assert_eq!(ui.nav_area, Rect::default());
    assert!(ui.chat_scroll.area.width > 0);

    ui.show_nav_rail = true;
    ui.thread_drawer_open = true;
    let mut med_term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    med_term
        .draw(|f| {
            draw(f, &mut app, &mut ui);
        })
        .unwrap();
    assert_eq!(ui.chat_scroll.area, Rect::default());
    assert!(ui.thread_scroll.area.width > 0);

    ui.thread_scroll.total_lines = 40;
    ui.chat_scroll.total_lines = 40;
    ui.thread_scroll.bottom();
    ui.chat_scroll.bottom();
    let composer_x = ui.thread_scroll.area.x + 2;
    let composer_y = 27;
    crate::ui::action::dispatch(
        crate::ui::action::Action::MouseScroll {
            delta: -3,
            column: composer_x,
            row: composer_y,
        },
        &mut app,
        &mut ui,
    );
    assert!(
        ui.thread_scroll.scroll_up > 0,
        "Medium thread mode should scroll Thread"
    );
    assert_eq!(
        ui.chat_scroll.scroll_up, 0,
        "Hidden Chat must not be scrolled"
    );

    app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}
