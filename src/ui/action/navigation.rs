//! Focus, layout, navigation pane, message selection, and scrolling actions.

use std::collections::HashSet;
use std::time::Instant;

use bitefoundry_tui_chrome::{LeaderState, WHICH_KEY_TIMEOUT};

use crate::models::ConversationTarget;

use super::super::app::{self, AppState, Focus, NarrowPane, UiState};
use super::super::hitmap::MessageScope;
use super::super::nav_pane::{self, NavRow, TAB_CHATS, TAB_COUNT};
use super::registry::{TeamsActionScope, TEAMS_ACTIONS};
use super::{dispatch, mouse, Action};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        // Focus & layout
        Action::Focus(focus) => {
            ui.set_focus(focus);
        }
        Action::NextFocus => cycle_focus(app, ui, true),
        Action::PrevFocus => cycle_focus(app, ui, false),
        Action::ToggleZoom => {
            if ui.zoomed_pane.is_some() {
                ui.zoomed_pane = None;
            } else {
                let target = if ui.focus() == Focus::Thread
                    && ui.thread_drawer_open
                    && app.active_thread.is_some()
                {
                    Focus::Thread
                } else {
                    if ui.focus() == Focus::Nav {
                        ui.set_focus(Focus::Chat);
                        ui.narrow_pane = NarrowPane::Chat;
                    }
                    Focus::Chat
                };
                ui.zoomed_pane = Some(target);
            }
        }
        Action::Unzoom => {
            ui.zoomed_pane = None;
        }
        Action::BeginLeader(ch) => {
            let scope = TeamsActionScope::from_focus(ui.focus());
            if TEAMS_ACTIONS.is_leader(ch, scope) {
                ui.leader = Some(LeaderState::new(ch, Instant::now()));
            }
        }
        Action::CancelLeader => {
            ui.leader = None;
        }
        Action::LeaderChord(chord) => {
            if let Some(leader) = ui.leader.take() {
                if !leader.is_expired(Instant::now(), WHICH_KEY_TIMEOUT) {
                    let scope = TeamsActionScope::from_focus(ui.focus());
                    if let Some(action_id) =
                        TEAMS_ACTIONS.resolve_leader_chord(leader.leader, chord, scope)
                    {
                        let quit = dispatch(action_id.to_action(), app, ui);
                        return Ok(quit);
                    }
                }
            }
        }
        Action::GoSidebar => {
            ui.zoomed_pane = None;
            ui.show_nav_rail = true;
            ui.narrow_pane = NarrowPane::List;
            ui.set_focus(Focus::Nav);
        }
        Action::GoChat => {
            if ui.zoomed_pane == Some(Focus::Thread) {
                ui.zoomed_pane = Some(Focus::Chat);
            }
            ui.narrow_pane = NarrowPane::Chat;
            ui.set_focus(Focus::Chat);
        }
        Action::GoThread => {
            if ui.thread_drawer_open && app.active_thread.is_some() {
                if ui.zoomed_pane == Some(Focus::Chat) {
                    ui.zoomed_pane = Some(Focus::Thread);
                }
                ui.narrow_pane = NarrowPane::Thread;
                ui.set_focus(Focus::Thread);
            } else if let Some(idx) = selected_chat_index(app, ui) {
                if app
                    .active_target
                    .as_ref()
                    .is_some_and(ConversationTarget::is_channel)
                {
                    app.open_thread(ui, idx);
                    ui.narrow_pane = NarrowPane::Thread;
                    ui.set_focus(Focus::Thread);
                } else {
                    ui.info("No open thread for this conversation");
                }
            } else {
                ui.info("No open thread");
            }
        }
        Action::ToggleNavRail => {
            ui.show_nav_rail = !ui.show_nav_rail;
            app.config.show_nav_rail = ui.show_nav_rail;
            let _ = app.config.save();
        }
        Action::ToggleAutoThreadPane => {
            ui.auto_thread_pane = !ui.auto_thread_pane;
            app.config.auto_thread_pane = ui.auto_thread_pane;
            let _ = app.config.save();
            ui.info(if ui.auto_thread_pane {
                "Auto thread pane: On"
            } else {
                "Auto thread pane: Off"
            });
        }
        Action::ToggleNarrowPane => {
            ui.narrow_pane = match ui.narrow_pane {
                NarrowPane::List => NarrowPane::Chat,
                NarrowPane::Chat => {
                    if ui.thread_drawer_open && app.active_thread.is_some() {
                        NarrowPane::Thread
                    } else {
                        NarrowPane::List
                    }
                }
                NarrowPane::Thread => NarrowPane::Chat,
            };
            match ui.narrow_pane {
                NarrowPane::List => ui.set_focus(Focus::Nav),
                NarrowPane::Chat => ui.set_focus(Focus::Chat),
                NarrowPane::Thread => ui.set_focus(Focus::Thread),
            }
        }
        Action::SelectNarrowPane(pane) => match pane {
            NarrowPane::List => {
                ui.narrow_pane = NarrowPane::List;
                ui.set_focus(Focus::Nav);
            }
            NarrowPane::Chat => {
                ui.narrow_pane = NarrowPane::Chat;
                ui.set_focus(Focus::Composer);
            }
            NarrowPane::Thread => {
                if ui.thread_drawer_open && app.active_thread.is_some() {
                    ui.narrow_pane = NarrowPane::Thread;
                    ui.set_focus(Focus::Thread);
                }
            }
        },

        // Navigation pane
        Action::SelectNavTab(tab) => {
            ui.show_nav_rail = true;
            ui.active_nav_tab = tab.min(TAB_COUNT - 1);
            let rows = nav_pane::nav_rows_cached(app, ui);
            ui.nav_selected = first_selectable_nav_row(&rows).unwrap_or(0);
            ui.narrow_pane = NarrowPane::List;
            ui.set_focus(Focus::Nav);
            app.ensure_tab_domain_activated(ui, ui.active_nav_tab);
        }
        Action::SelectNavRow(idx) => {
            app.select_nav_row(ui, idx);
        }
        Action::NavFirst => {
            let rows = nav_pane::nav_rows_cached(app, ui);
            if let Some(first) = first_selectable_nav_row(&rows) {
                ui.nav_selected = first;
            }
        }
        Action::NavLast => {
            let rows = nav_pane::nav_rows_cached(app, ui);
            if let Some(last) = last_selectable_nav_row(&rows) {
                ui.nav_selected = last;
                maybe_load_older_chats(app, ui);
            }
        }
        Action::NavCollapseOrParent => {
            let rows = nav_pane::nav_rows_cached(app, ui);
            match rows.get(ui.nav_selected) {
                Some(NavRow::TeamHeader {
                    team_id,
                    collapsed: false,
                    ..
                }) => {
                    ui.collapsed_team_ids.insert(team_id.clone());
                    ui.bump_nav_prefs_gen();
                }
                Some(NavRow::TeamChannel { .. }) => {
                    if let Some(parent_idx) = rows[..ui.nav_selected]
                        .iter()
                        .rposition(|r| matches!(r, NavRow::TeamHeader { .. }))
                    {
                        ui.nav_selected = parent_idx;
                    }
                }
                _ => {}
            }
        }
        Action::NavExpandOrOpen => {
            let rows = nav_pane::nav_rows_cached(app, ui);
            match rows.get(ui.nav_selected) {
                Some(NavRow::TeamHeader {
                    team_id,
                    collapsed: true,
                    ..
                }) => {
                    ui.collapsed_team_ids.remove(team_id);
                    ui.bump_nav_prefs_gen();
                }
                Some(
                    NavRow::Chat { .. }
                    | NavRow::TeamChannel { .. }
                    | NavRow::ActivityMention { .. },
                ) => {
                    app.select_nav_row(ui, ui.nav_selected);
                }
                _ => {}
            }
        }
        Action::NavToggleCollapse => {
            if let Some(NavRow::TeamHeader { team_id, .. }) =
                nav_pane::nav_row_at(app, ui, ui.nav_selected)
            {
                if !ui.collapsed_team_ids.remove(&team_id) {
                    ui.collapsed_team_ids.insert(team_id);
                }
                ui.bump_nav_prefs_gen();
            }
        }
        Action::TogglePinSelected => {
            let prev_row = nav_pane::nav_row_at(app, ui, ui.nav_selected);
            let conv_key = match prev_row.as_ref() {
                Some(NavRow::Chat { conv_key, .. })
                | Some(NavRow::TeamChannel { conv_key, .. }) => Some(conv_key.clone()),
                _ => None,
            };
            if let Some(key) = conv_key {
                let pinned_now = if ui.pinned_convs.remove(&key) {
                    false
                } else {
                    ui.pinned_convs.insert(key.clone());
                    true
                };
                ui.bump_nav_prefs_gen();
                app.config.pinned_convs = ui.pinned_convs.iter().cloned().collect();
                app.config.pinned_convs.sort();
                let _ = app.config.save();
                let _ = app.storage.set_conversation_pinned(&key, pinned_now);
                if let Some(conv) = app.conversations.iter_mut().find(|c| c.conv_key == key) {
                    conv.pinned = pinned_now;
                    app.bump_conversations_gen();
                }
                app::preserve_nav_selection(app, ui, prev_row);
                ui.info(if pinned_now {
                    "Pinned conversation"
                } else {
                    "Unpinned conversation"
                });
            }
        }
        Action::ToggleUnreadFilter => {
            ui.nav_unread_only = !ui.nav_unread_only;
            let rows = nav_pane::nav_rows_cached(app, ui);
            ui.nav_selected = first_selectable_nav_row(&rows).unwrap_or(0);
            ui.info(if ui.nav_unread_only {
                "Filter: Unread only"
            } else {
                "Filter: All conversations"
            });
        }
        Action::JumpNextUnread => {
            jump_unread(app, ui, true);
        }
        Action::JumpPrevUnread => {
            jump_unread(app, ui, false);
        }
        Action::ToggleLastConversation => {
            if let Some(last_key) = ui.last_conv_key.clone() {
                if Some(&last_key) != app.active_conv_key.as_ref() {
                    if let Some(target) = app.target_for_conv_key(&last_key) {
                        app.select_conversation(ui, target);
                    }
                }
            } else {
                ui.info("No previous conversation");
            }
        }
        Action::HistoryBack => {
            app.history_back(ui);
        }
        Action::HistoryForward => {
            app.history_forward(ui);
        }
        Action::PrevConversation => {
            step_active_nav_conversation(app, ui, -1);
        }
        Action::NextConversation => {
            step_active_nav_conversation(app, ui, 1);
        }
        Action::OpenConversationKey {
            conv_key,
            focus_composer,
        } => {
            if let Some(target) = app.target_for_conv_key(&conv_key) {
                app.select_conversation(ui, target);
                if !focus_composer {
                    ui.set_focus(Focus::Chat);
                }
            }
        }

        // Message selection & scrolling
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

fn cycle_focus(app: &AppState, ui: &mut UiState, forward: bool) {
    let mut order = vec![Focus::Nav, Focus::Chat];
    if ui.thread_drawer_open && app.active_thread.is_some() {
        order.push(Focus::Thread);
    }
    order.push(Focus::Composer);

    let pos = order.iter().position(|f| *f == ui.focus).unwrap_or(0);
    let next_pos = if forward {
        (pos + 1) % order.len()
    } else {
        (pos + order.len() - 1) % order.len()
    };
    let next = order[next_pos];
    ui.set_focus(next);
    match next {
        Focus::Nav => ui.narrow_pane = NarrowPane::List,
        Focus::Chat => ui.narrow_pane = NarrowPane::Chat,
        Focus::Thread => ui.narrow_pane = NarrowPane::Thread,
        Focus::Composer | Focus::Overlay => {}
    }
}

pub(super) fn selected_chat_index(app: &AppState, ui: &UiState) -> Option<usize> {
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

pub(super) fn selected_thread_scope_and_index(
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

pub(super) fn selected_message_scope_and_index(
    app: &AppState,
    ui: &UiState,
) -> Option<(MessageScope, usize)> {
    match ui.focus() {
        Focus::Thread => selected_thread_scope_and_index(app, ui),
        _ => selected_chat_index(app, ui).map(|i| (MessageScope::Chat, i)),
    }
}

fn maybe_load_older_chats(app: &mut AppState, ui: &UiState) {
    if ui.active_nav_tab != TAB_CHATS {
        return;
    }
    let len = nav_pane::nav_row_count(app, ui);
    if len == 0 {
        return;
    }
    // Pagination state decides, not the chat count: a short first page can still have a
    // nextLink, and `load_older_chats` rereads the stored cursor (a fresh page-1 sync can
    // replace a stale EOF), so the cached `chats_oldest_reached` flag is not checked here.
    if ui.nav_selected + 1 >= len && !app.loading_older_chats {
        app.load_older_chats();
    }
}

fn first_selectable_nav_row(rows: &[NavRow]) -> Option<usize> {
    rows.iter().position(NavRow::is_selectable)
}

fn last_selectable_nav_row(rows: &[NavRow]) -> Option<usize> {
    rows.iter().rposition(NavRow::is_selectable)
}

fn step_selectable_nav_row(rows: &[NavRow], start: usize, delta: i32) -> usize {
    let selectable: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| row.is_selectable().then_some(idx))
        .collect();
    if selectable.is_empty() {
        return 0;
    }
    if delta == 0 {
        return start.min(rows.len().saturating_sub(1));
    }
    if delta > 0 {
        let pos = selectable
            .iter()
            .position(|&idx| idx >= start)
            .unwrap_or(selectable.len() - 1);
        let steps = if selectable[pos] == start {
            delta as usize
        } else {
            (delta as usize).saturating_sub(1)
        };
        selectable[pos.saturating_add(steps).min(selectable.len() - 1)]
    } else {
        let pos = selectable
            .iter()
            .rposition(|&idx| idx <= start)
            .unwrap_or(0);
        let steps = if selectable[pos] == start {
            (-delta) as usize
        } else {
            ((-delta) as usize).saturating_sub(1)
        };
        selectable[pos.saturating_sub(steps)]
    }
}

pub(super) fn move_nav_selection(app: &mut AppState, ui: &mut UiState, delta: i32) {
    let rows = nav_pane::nav_rows_cached(app, ui);
    if rows.is_empty() {
        return;
    }
    let next = step_selectable_nav_row(&rows, ui.nav_selected, delta);
    ui.nav_selected = next;
    if delta > 0 {
        maybe_load_older_chats(app, ui);
    }
}

fn jump_unread(app: &mut AppState, ui: &mut UiState, forward: bool) {
    let mut unread_map: HashSet<String> = HashSet::new();
    let mut unread_targets: Vec<(String, ConversationTarget)> = Vec::new();
    for conv in &app.conversations {
        if conv.unread_count > 0 && unread_map.insert(conv.conv_key.clone()) {
            unread_targets.push((conv.conv_key.clone(), conv.target.clone()));
        }
    }
    for team in &app.teams {
        for ch in &team.channels {
            let key = ch.conv_key();
            if unread_map.contains(&key) {
                continue;
            }
            if app
                .conversations
                .iter()
                .any(|c| c.conv_key == key && c.unread_count > 0)
            {
                unread_map.insert(key);
                unread_targets.push((ch.conv_key(), ch.target()));
            }
        }
    }
    if unread_targets.is_empty() {
        ui.info("No unread conversations");
        return;
    }
    let idx = if let Some(active) = app.active_conv_key.as_deref() {
        if let Some(pos) = unread_targets.iter().position(|(k, _)| k == active) {
            if forward {
                (pos + 1) % unread_targets.len()
            } else {
                (pos + unread_targets.len() - 1) % unread_targets.len()
            }
        } else if let Some(active_pos) = app.conversations.iter().position(|c| c.conv_key == active)
        {
            if forward {
                app.conversations[active_pos + 1..]
                    .iter()
                    .chain(app.conversations[..active_pos].iter())
                    .find_map(|c| unread_targets.iter().position(|(k, _)| k == &c.conv_key))
                    .unwrap_or(0)
            } else {
                app.conversations[..active_pos]
                    .iter()
                    .rev()
                    .chain(app.conversations[active_pos + 1..].iter().rev())
                    .find_map(|c| unread_targets.iter().position(|(k, _)| k == &c.conv_key))
                    .unwrap_or(unread_targets.len() - 1)
            }
        } else if forward {
            0
        } else {
            unread_targets.len() - 1
        }
    } else if forward {
        0
    } else {
        unread_targets.len() - 1
    };

    let (_, target) = unread_targets[idx].clone();
    app.select_conversation(ui, target);
}

fn step_active_nav_conversation(app: &mut AppState, ui: &mut UiState, delta: i32) {
    let rows = nav_pane::nav_rows_cached(app, ui);
    let entries: Vec<(usize, String)> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| match row {
            NavRow::Chat { conv_key, .. } | NavRow::TeamChannel { conv_key, .. } => {
                Some((idx, conv_key.clone()))
            }
            _ => None,
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    let cur_pos = app
        .active_conv_key
        .as_deref()
        .and_then(|active| entries.iter().position(|(_, k)| k == active))
        .or_else(|| entries.iter().position(|(idx, _)| *idx == ui.nav_selected));
    let next_pos = match cur_pos {
        Some(pos) if delta > 0 => (pos + 1) % entries.len(),
        Some(pos) => (pos + entries.len() - 1) % entries.len(),
        None if delta > 0 => 0,
        None => entries.len() - 1,
    };
    let (row_idx, conv_key) = entries[next_pos].clone();
    ui.nav_selected = row_idx;
    if let Some(target) = app.target_for_conv_key(&conv_key) {
        app.select_conversation(ui, target);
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

pub(super) fn scroll_active_stream_from_composer(app: &mut AppState, ui: &mut UiState, delta: i32) {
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

pub(super) fn scroll_chat_with_autoload(app: &mut AppState, ui: &mut UiState, delta: i32) {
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
