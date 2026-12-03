use chrono::Utc;

use super::{AppState, UiMsg, UiState};
use crate::config::MarkReadMode;
use crate::models::ConversationTarget;

impl AppState {
    pub(crate) fn mark_opened_conversation(&mut self, ui: &mut UiState, key: &str) {
        if self.config.mark_read_mode != MarkReadMode::Manual
            && self
                .conversations
                .iter()
                .any(|c| c.conv_key == key && c.unread_count > 0)
        {
            self.set_conversation_read(ui, key, true, false);
        }
    }

    pub(crate) fn set_conversation_read(
        &mut self,
        ui: &mut UiState,
        key: &str,
        read: bool,
        manual: bool,
    ) {
        if self.pending_read_states.contains_key(key) {
            if manual {
                ui.info("Updating read state…");
            }
            return;
        }
        let row = crate::ui::nav_pane::nav_row_at(self, ui, ui.nav_selected);
        let Some(conv) = self.conversations.iter_mut().find(|c| c.conv_key == key) else {
            return;
        };
        let previous_count = conv.unread_count;
        let previous_read_at = conv.last_read_at.clone();
        let read_at = read.then(|| {
            Utc::now()
                .to_rfc3339()
                .max(conv.last_updated_at.clone().unwrap_or_default())
        });
        if conv.target.is_channel() {
            let stored = self
                .storage
                .set_conversation_read_state(key, read_at.as_deref());
            if let Err(err) = stored {
                ui.error(format!("Could not save local read state: {err}"));
                return;
            }
            if manual {
                ui.info("Local read state only (Teams Graph has no channel read API)");
            }
        }
        conv.unread_count = i32::from(!read);
        conv.last_read_at.clone_from(&read_at);
        let target = conv.target.clone();
        if self.active_conv_key.as_deref() == Some(key) {
            self.active_marked_read_at = read_at.clone().map(|ts| (key.to_string(), ts));
            if manual {
                ui.unread_anchor = None;
            }
        }
        self.bump_conversations_gen();
        super::preserve_nav_selection(self, ui, row);
        let ConversationTarget::Chat { chat_id } = target else {
            return;
        };
        self.pending_read_states.insert(key.to_string(), read_at);
        let graph = self.graph.clone();
        let tx = self.ui_tx.clone();
        let conv_key = key.to_owned();
        tokio::spawn(async move {
            let result = if read {
                graph.mark_chat_read(&chat_id).await
            } else {
                graph.mark_chat_unread(&chat_id, None).await
            };
            let _ = tx.send(UiMsg::ReadStateFinished {
                conv_key,
                previous_count,
                previous_read_at,
                manual,
                result: result.map_err(|e| e.to_string()),
            });
        });
    }

    pub(super) fn finish_read_state(
        &mut self,
        ui: &mut UiState,
        key: &str,
        previous_count: i32,
        previous_read_at: Option<String>,
        manual: bool,
        result: Result<(), String>,
    ) {
        let Some(read_at) = self.pending_read_states.remove(key) else {
            return;
        };
        let state = if read_at.is_some() { "read" } else { "unread" };
        if let Err(err) = result {
            let row = crate::ui::nav_pane::nav_row_at(self, ui, ui.nav_selected);
            if let Some(conv) = self.conversations.iter_mut().find(|c| c.conv_key == key) {
                conv.unread_count = if read_at.is_some() {
                    previous_count.max(conv.unread_count)
                } else {
                    previous_count
                };
                conv.last_read_at.clone_from(&previous_read_at);
            }
            if self.active_conv_key.as_deref() == Some(key) {
                self.active_marked_read_at = None;
                if previous_count > 0 {
                    ui.unread_anchor = previous_read_at.map(|ts| (key.to_owned(), ts));
                }
            }
            self.bump_conversations_gen();
            super::preserve_nav_selection(self, ui, row);
            ui.error(format!(
                "Could not mark {key} as {state}: {err}. Press m to retry."
            ));
            return;
        }
        // A sync may already have stored unread messages that arrived after this read.
        if read_at.is_some()
            && self
                .conversations
                .iter()
                .any(|c| c.conv_key == key && c.unread_count > 0)
        {
            if self.config.mark_read_mode == MarkReadMode::Immediate
                && self.active_conv_key.as_deref() == Some(key)
            {
                self.mark_opened_conversation(ui, key);
            }
            return;
        }
        let stored = self
            .storage
            .set_conversation_read_state(key, read_at.as_deref());
        if let Err(err) = stored {
            ui.error(format!("Could not save {state} state for {key}: {err}"));
        } else if manual {
            ui.info(format!("Marked as {state}"));
        }
    }
}
