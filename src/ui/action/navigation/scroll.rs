//! Message selection, stream scrolling, autoload-on-top, and activation actions.

use crate::models::ConversationTarget;

use super::nav_pane_actions::move_nav_selection;
use crate::ui::action::{dispatch, mouse, Action};
use crate::ui::app::{AppState, Focus, UiState};
use crate::ui::hitmap::MessageScope;

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::SelectMessage { scope, msg_index } => match scope {
            MessageScope::Chat => {
                if msg_index < app.messages.len() {
                    ui.chat_scroll.selected_idx = Some(msg_index);
                    ui.set_focus(Focus::Chat);
                }
            }
            MessageScope::ThreadRoot => {
                if app.active_thread.is_some() {
                    ui.thread_scroll.selected_idx = Some(0);
                    ui.set_focus(Focus::Thread);
                }
            }
            MessageScope::ThreadReply => {
                if app
                    .active_thread
                    .as_ref()
                    .is_some_and(|t| msg_index < t.replies.len())
                {
                    ui.thread_scroll.selected_idx = Some(msg_index + 1);
                    ui.set_focus(Focus::Thread);
                }
            }
        },
        Action::MoveUp => move_selection(app, ui, -1),
        Action::MoveDown => move_selection(app, ui, 1),
        Action::ScrollUp => {
            if ui.focus() == Focus::Composer {
                scroll_active_stream_from_composer(app, ui, -3);
            } else {
                scroll_focused_and_autoload(app, ui, -3);
            }
        }
        Action::ScrollDown => {
            if ui.focus() == Focus::Composer {
                scroll_active_stream_from_composer(app, ui, 3);
            } else {
                scroll_focused_and_autoload(app, ui, 3);
            }
        }
        Action::ScrollPageUp => {
            let half = active_stream_half_page(ui);
            if ui.focus() == Focus::Composer {
                scroll_active_stream_from_composer(app, ui, -half);
            } else {
                scroll_focused_and_autoload(app, ui, -half);
            }
        }
        Action::ScrollPageDown => {
            let half = active_stream_half_page(ui);
            if ui.focus() == Focus::Composer {
                scroll_active_stream_from_composer(app, ui, half);
            } else {
                scroll_focused_and_autoload(app, ui, half);
            }
        }
        Action::ScrollTop => match ui.focus() {
            Focus::Nav => {
                let _ = dispatch(Action::NavFirst, app, ui);
            }
            Focus::Thread => ui.thread_scroll.top(),
            _ => {
                ui.pending_append_anchor = None;
                ui.chat_scroll.top();
                if !app.oldest_reached && !app.loading_older && app.active_conv_key.is_some() {
                    app.load_older_auto(ui);
                }
            }
        },
        Action::ScrollBottom => match ui.focus() {
            Focus::Nav => {
                let _ = dispatch(Action::NavLast, app, ui);
            }
            Focus::Thread => ui.thread_scroll.bottom(),
            _ => {
                ui.pending_append_anchor = None;
                ui.chat_scroll.bottom();
            }
        },
        Action::PreviewScrollDown => {
            scroll_chat_with_autoload(app, ui, 3);
        }
        Action::PreviewScrollUp => {
            scroll_chat_with_autoload(app, ui, -3);
        }
        Action::PreviewScrollHalfPageDown => {
            let half = (ui.chat_scroll.area.height / 2).max(1) as i32;
            scroll_chat_with_autoload(app, ui, half);
        }
        Action::PreviewScrollHalfPageUp => {
            let half = (ui.chat_scroll.area.height / 2).max(1) as i32;
            scroll_chat_with_autoload(app, ui, -half);
        }
        Action::MouseScroll { delta, column, row } => {
            mouse::handle_mouse_scroll(app, ui, delta, column, row);
        }
        Action::Activate => handle_activate(app, ui),
        other => return Err(other),
    }

    Ok(false)
}

pub(in crate::ui::action) fn selected_chat_index(app: &AppState, ui: &UiState) -> Option<usize> {
    if app.messages.is_empty() {
        return None;
    }
    Some(
        ui.chat_scroll
            .selected_idx
            .unwrap_or(app.messages.len().saturating_sub(1))
            .min(app.messages.len() - 1),
    )
}

pub(in crate::ui::action) fn selected_thread_scope_and_index(
    app: &AppState,
    ui: &UiState,
) -> Option<(MessageScope, usize)> {
    let thread = app.active_thread.as_ref()?;
    let total = 1 + thread.replies.len();
    let sel = ui
        .thread_scroll
        .selected_idx
        .unwrap_or(total.saturating_sub(1))
        .min(total.saturating_sub(1));
    if sel == 0 {
        Some((MessageScope::ThreadRoot, 0))
    } else {
        Some((MessageScope::ThreadReply, sel - 1))
    }
}

pub(in crate::ui::action) fn selected_message_scope_and_index(
    app: &AppState,
    ui: &UiState,
) -> Option<(MessageScope, usize)> {
    match ui.focus() {
        Focus::Thread => selected_thread_scope_and_index(app, ui),
        _ => selected_chat_index(app, ui).map(|i| (MessageScope::Chat, i)),
    }
}

fn active_stream_half_page(ui: &UiState) -> i32 {
    let h = if (ui.thread_drawer_open && ui.composer_target_thread)
        || matches!(ui.focus(), Focus::Thread)
    {
        ui.thread_scroll.area.height
    } else {
        ui.chat_scroll.area.height
    };
    ((h / 2).max(5)) as i32
}

pub(in crate::ui::action) fn scroll_active_stream_from_composer(
    app: &mut AppState,
    ui: &mut UiState,
    delta: i32,
) {
    if ui.thread_drawer_open && ui.composer_target_thread {
        if delta < 0 {
            ui.thread_scroll.scroll_up((-delta) as u16);
        } else if delta > 0 {
            ui.thread_scroll.scroll_down(delta as u16);
        }
    } else {
        scroll_chat_with_autoload(app, ui, delta);
    }
}

fn chat_scroll_is_at_top(ui: &UiState) -> bool {
    let height = ui.chat_scroll.area.height as usize;
    if ui.chat_scroll.total_lines > 0 && height > 0 {
        ui.chat_scroll.offset(height) == 0
    } else {
        ui.chat_scroll.offset == 0
    }
}

pub(in crate::ui::action) fn scroll_chat_with_autoload(
    app: &mut AppState,
    ui: &mut UiState,
    delta: i32,
) {
    ui.pending_append_anchor = None;
    let was_at_top = chat_scroll_is_at_top(ui);
    if delta < 0 {
        ui.chat_scroll.scroll_up((-delta) as u16);
    } else if delta > 0 {
        ui.chat_scroll.scroll_down(delta as u16);
    }
    let now_at_top = chat_scroll_is_at_top(ui);
    if delta < 0 && (was_at_top || now_at_top) {
        app.maybe_autoload_older_on_scroll_top(ui);
    }
}

fn move_selection(app: &mut AppState, ui: &mut UiState, delta: i32) {
    match ui.focus() {
        Focus::Nav => {
            move_nav_selection(app, ui, delta);
        }
        Focus::Chat => {
            let len = app.messages.len();
            if len == 0 {
                if delta < 0 {
                    app.maybe_autoload_older_on_scroll_top(ui);
                }
                return;
            }
            let cur = ui.chat_scroll.selected_idx.unwrap_or(len - 1) as i32;
            let was_at_first = cur == 0;
            let next = (cur + delta).clamp(0, (len - 1) as i32) as usize;
            ui.chat_scroll.selected_idx = Some(next);
            let vh = ui.chat_scroll.area.height as usize;
            if delta < 0 && next == 0 {
                ui.chat_scroll.scroll_up(2);
                ui.chat_scroll.ensure_visible(next, vh);
                if was_at_first || chat_scroll_is_at_top(ui) {
                    app.maybe_autoload_older_on_scroll_top(ui);
                }
            } else if delta > 0 && next == len - 1 {
                ui.chat_scroll.bottom();
            } else {
                ui.chat_scroll.ensure_visible(next, vh);
            }
        }
        Focus::Thread => {
            let len = app
                .active_thread
                .as_ref()
                .map(|t| 1 + t.replies.len())
                .unwrap_or(0);
            if len == 0 {
                return;
            }
            let cur = ui.thread_scroll.selected_idx.unwrap_or(len - 1) as i32;
            let next = (cur + delta).clamp(0, (len - 1) as i32) as usize;
            ui.thread_scroll.selected_idx = Some(next);
            let vh = ui.thread_scroll.area.height as usize;
            if delta < 0 && next == 0 {
                ui.thread_scroll.scroll_up(2);
                ui.thread_scroll.ensure_visible(next, vh);
            } else if delta > 0 && next == len - 1 {
                ui.thread_scroll.bottom();
            } else {
                ui.thread_scroll.ensure_visible(next, vh);
            }
        }
        Focus::Composer | Focus::Overlay => {}
    }
}

fn scroll_focused_and_autoload(app: &mut AppState, ui: &mut UiState, delta: i32) {
    match ui.focus() {
        Focus::Nav => {
            move_nav_selection(app, ui, delta);
        }
        Focus::Thread => {
            if delta < 0 {
                ui.thread_scroll.scroll_up((-delta) as u16);
            } else if delta > 0 {
                ui.thread_scroll.scroll_down(delta as u16);
            }
        }
        _ => scroll_chat_with_autoload(app, ui, delta),
    }
}

fn handle_activate(app: &mut AppState, ui: &mut UiState) {
    match ui.focus() {
        Focus::Nav => {
            let idx = ui.nav_selected;
            app.select_nav_row(ui, idx);
        }
        Focus::Chat => {
            if let Some(idx) = selected_chat_index(app, ui) {
                if app
                    .active_target
                    .as_ref()
                    .is_some_and(ConversationTarget::is_channel)
                {
                    app.open_thread(ui, idx);
                } else {
                    let _ = dispatch(
                        Action::ReplyTo {
                            scope: MessageScope::Chat,
                            msg_index: idx,
                        },
                        app,
                        ui,
                    );
                }
            }
        }
        Focus::Thread => {
            ui.composer_target_thread = true;
            ui.set_focus(Focus::Composer);
        }
        Focus::Composer | Focus::Overlay => {}
    }
}
