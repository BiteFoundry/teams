//! Left navigation rail tabs, row selection, pinning, unread jumps, and history stepping.

use std::collections::HashSet;

use crate::models::ConversationTarget;

use crate::ui::action::Action;
use crate::ui::app::{self, AppState, Focus, NarrowPane, UiState};
use crate::ui::nav_pane::{self, NavRow, TAB_CHATS, TAB_COUNT};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::SelectNavTab(tab) => {
            ui.drag_selection.clear();
            ui.show_nav_rail = true;
            ui.active_nav_tab = tab.min(TAB_COUNT - 1);
            let rows = nav_pane::nav_rows_cached(app, ui);
            ui.nav_selected = first_selectable_nav_row(&rows).unwrap_or(0);
            ui.narrow_pane = NarrowPane::List;
            ui.set_focus(Focus::Nav);
            app.ensure_tab_domain_activated(ui, ui.active_nav_tab);
        }
        Action::SelectNavRow(idx) => {
            app.preview_nav_row(ui, idx);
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
        Action::NavCollapseOrParent => nav_collapse_or_parent(app, ui),
        Action::NavExpandOrOpen => nav_expand_or_open(app, ui),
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
        Action::TogglePinSelected => toggle_pin_selected(app, ui),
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
        other => return Err(other),
    }

    Ok(false)
}

fn nav_collapse_or_parent(app: &AppState, ui: &mut UiState) {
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

fn nav_expand_or_open(app: &mut AppState, ui: &mut UiState) {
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
        Some(NavRow::Chat { .. } | NavRow::TeamChannel { .. } | NavRow::ActivityMention { .. }) => {
            app.select_nav_row(ui, ui.nav_selected);
        }
        _ => {}
    }
}

fn toggle_pin_selected(app: &mut AppState, ui: &mut UiState) {
    let prev_row = nav_pane::nav_row_at(app, ui, ui.nav_selected);
    let conv_key = match prev_row.as_ref() {
        Some(NavRow::Chat { conv_key, .. }) | Some(NavRow::TeamChannel { conv_key, .. }) => {
            Some(conv_key.clone())
        }
        _ => None,
    };
    if let Some(key) = conv_key {
        let pinned_now = if let Some(pos) = ui.pin_index(&key) {
            ui.pinned_convs.remove(pos);
            false
        } else if app
            .conversations
            .iter()
            .any(|c| c.conv_key == key && c.pinned)
        {
            false
        } else {
            ui.pinned_convs.push(key.clone());
            true
        };
        ui.bump_nav_prefs_gen();
        app.config.pinned_convs = ui.pinned_convs.clone();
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

pub(in crate::ui::action) fn move_nav_selection(app: &mut AppState, ui: &mut UiState, delta: i32) {
    let rows = nav_pane::nav_rows_cached(app, ui);
    if rows.is_empty() {
        return;
    }
    let next = step_selectable_nav_row(&rows, ui.nav_selected, delta);
    ui.nav_selected = next;
    if matches!(
        rows.get(next),
        Some(NavRow::Chat { .. } | NavRow::TeamChannel { .. })
    ) {
        app.preview_nav_row(ui, next);
    }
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
