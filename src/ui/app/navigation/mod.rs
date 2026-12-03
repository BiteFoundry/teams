//! Conversation navigation, history stack, draft persistence, prefetching, and thread drawers.

mod drafts;
mod prefetch;
mod select;
mod threads;

use crate::models::{ConversationKind, ConversationTarget, MessageItem, SyncCursor};

use super::super::nav_pane::{self, NavRow};
use super::{AppState, UiState};

impl AppState {
    pub fn load_cached_teams(&mut self) {
        if let Ok(convs) = self.storage.list_conversations() {
            self.conversations = convs;
            self.bump_conversations_gen();
        }
        if let Ok(teams) = self.storage.list_teams() {
            self.teams = teams;
            self.bump_teams_gen();
        }
        if let Ok(presences) = self.storage.get_presences() {
            self.presences = presences;
            self.bump_presences_gen();
        }
        if !self.my_user_id.is_empty() {
            if let Ok(mentions) = self.storage.list_mentions_for_user(&self.my_user_id, 50) {
                self.activity_mentions = mentions;
                self.bump_mentions_gen();
            }
        }
        self.chats_oldest_reached = self
            .storage
            .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)
            .ok()
            .flatten()
            .is_some_and(|c| c.is_history_eof());
    }

    pub fn ensure_tab_domain_activated(&mut self, _ui: &mut UiState, _tab: usize) {}

    pub fn select_initial_cached_conversation(&mut self, ui: &mut UiState) {
        if self.active_conv_key.is_some() || self.active_target.is_some() {
            return;
        }
        if let Some(first) = self
            .conversations
            .iter()
            .find(|c| c.kind != ConversationKind::Channel)
            .or_else(|| self.conversations.first())
            .cloned()
        {
            self.select_conversation_internal(ui, first.target, true, false);
        }
    }

    pub fn select_conversation(&mut self, ui: &mut UiState, target: ConversationTarget) {
        self.select_conversation_internal(ui, target, true, true);
    }

    pub fn history_back(&mut self, ui: &mut UiState) {
        if ui.conv_history_pos == 0 || ui.conv_history.is_empty() {
            return;
        }
        ui.conv_history_pos -= 1;
        let key = ui.conv_history[ui.conv_history_pos].clone();
        if let Some(target) = self.target_for_conv_key(&key) {
            self.select_conversation_internal(ui, target, false, true);
        }
    }

    pub fn history_forward(&mut self, ui: &mut UiState) {
        if ui.conv_history_pos + 1 >= ui.conv_history.len() {
            return;
        }
        ui.conv_history_pos += 1;
        let key = ui.conv_history[ui.conv_history_pos].clone();
        if let Some(target) = self.target_for_conv_key(&key) {
            self.select_conversation_internal(ui, target, false, true);
        }
    }

    pub fn target_for_conv_key(&self, conv_key: &str) -> Option<ConversationTarget> {
        self.conversations
            .iter()
            .find(|c| c.conv_key == conv_key)
            .map(|c| c.target.clone())
            .or_else(|| ConversationTarget::from_conv_key(conv_key))
    }

    pub fn maybe_autoload_older_on_scroll_top(&mut self, ui: &mut UiState) {
        let height = ui.chat_scroll.area.height as usize;
        let near_or_at_top = if ui.chat_scroll.total_lines > 0 && height > 0 {
            let max_up = ui.chat_scroll.total_lines.saturating_sub(height);
            ui.chat_scroll.offset(height) <= 1 || ui.chat_scroll.scroll_up as usize >= max_up
        } else {
            ui.chat_scroll.offset == 0
        };
        if near_or_at_top
            && !self.oldest_reached
            && !self.loading_older
            && self.active_conv_key.is_some()
        {
            self.load_older_auto(ui);
        }
    }

    pub(crate) fn open_nav_row(&mut self, ui: &mut UiState, idx: usize) {
        let row = nav_pane::nav_row_at(self, ui, idx);
        self.select_nav_row(ui, idx);
        if let Some(NavRow::Chat { conv_key, .. } | NavRow::TeamChannel { conv_key, .. }) = row {
            self.mark_opened_conversation(ui, &conv_key);
        }
    }

    pub(crate) fn preview_nav_row(&mut self, ui: &mut UiState, idx: usize) {
        let conversation = matches!(
            nav_pane::nav_row_at(self, ui, idx),
            Some(NavRow::Chat { .. } | NavRow::TeamChannel { .. })
        );
        self.select_nav_row(ui, idx);
        if conversation {
            ui.set_focus(super::Focus::Nav);
            ui.narrow_pane = super::NarrowPane::List;
        }
    }

    pub fn select_nav_row(&mut self, ui: &mut UiState, idx: usize) {
        let Some(row) = nav_pane::nav_row_at(self, ui, idx) else {
            return;
        };
        ui.nav_selected = idx;
        match row {
            NavRow::SectionHeader { .. } => {}
            NavRow::Chat { conv_key, .. } => {
                if let Some(target) = self
                    .conversations
                    .iter()
                    .find(|c| c.conv_key == conv_key)
                    .map(|c| c.target.clone())
                    .or_else(|| ConversationTarget::from_conv_key(&conv_key))
                {
                    self.select_conversation(ui, target);
                }
            }
            NavRow::TeamHeader { team_id, .. } => {
                if !ui.collapsed_team_ids.remove(&team_id) {
                    ui.collapsed_team_ids.insert(team_id);
                }
                ui.bump_nav_prefs_gen();
            }
            NavRow::TeamChannel { conv_key, .. } => {
                if let Some(target) = ConversationTarget::from_conv_key(&conv_key) {
                    self.select_conversation(ui, target);
                }
            }
            NavRow::ActivityMention {
                conv_key,
                msg_id,
                parent_msg_id,
                created_at,
                ..
            } => {
                if let Some(target) = ConversationTarget::from_conv_key(&conv_key) {
                    self.select_conversation(ui, target);
                    if let Some(root) = parent_msg_id {
                        self.open_thread_by_id_with_reply(ui, root, Some(msg_id));
                    } else {
                        self.reveal_message(ui, &msg_id, &created_at);
                    }
                }
            }
        }
    }

    pub fn reveal_message(&mut self, ui: &mut UiState, msg_id: &str, created_at: &str) {
        /// Longest cached span loaded in one jump; beyond it the user pages with `o`.
        const REVEAL_SPAN_CAP: usize = 500;
        const OUTSIDE: &str =
            "Message is outside the loaded history — press o to load older messages.";

        if let Some(idx) = self.messages.iter().position(|m| m.msg_id == msg_id) {
            ui.chat_scroll.selected_idx = Some(idx);
            ui.pending_reveal_selection = true;
            return;
        }
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let window_start = self
            .messages
            .iter()
            .find(|m| !m.msg_id.starts_with("optimistic-"))
            .map(|m| (m.created_at.clone(), m.msg_id.clone()));
        if window_start
            .as_ref()
            .is_some_and(|(ts, id)| (created_at, msg_id) >= (ts.as_str(), id.as_str()))
        {
            // Not older than the window, yet not in it: nothing the cache span can add.
            ui.info(OUTSIDE);
            return;
        }
        let span = self
            .storage
            .list_root_messages_from(&conv_key, created_at, msg_id, REVEAL_SPAN_CAP + 1)
            .unwrap_or_default();
        if span.first().map(|m| m.msg_id.as_str()) != Some(msg_id) {
            ui.info(OUTSIDE);
            return;
        }
        let older: Vec<MessageItem> = span
            .into_iter()
            .take_while(|m| window_start.as_ref().is_none_or(|(_, id)| m.msg_id != *id))
            .collect();
        if older.len() > REVEAL_SPAN_CAP {
            ui.info(OUTSIDE);
            return;
        }
        self.prepend_older_messages(ui, older);
        self.oldest_reached = self.cached_history_exhausted(&conv_key);
        if let Some(idx) = self.messages.iter().position(|m| m.msg_id == msg_id) {
            ui.chat_scroll.selected_idx = Some(idx);
            ui.pending_reveal_selection = true;
        }
    }
}
