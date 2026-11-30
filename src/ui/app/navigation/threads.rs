//! Thread drawer opening, refresh, and closing operations.

use crate::models::{ConversationTarget, ThreadView};

use super::super::{AppState, Focus, NarrowPane, ScrollState, UiMsg, UiState};
use crate::ui::composer::ReplyPreview;

impl AppState {
    pub fn open_thread(&mut self, ui: &mut UiState, msg_index: usize) {
        let Some(msg) = self.messages.get(msg_index).cloned() else {
            return;
        };
        let is_channel = self
            .active_target
            .as_ref()
            .is_some_and(ConversationTarget::is_channel);
        if !is_channel {
            ui.composer.set_reply(ReplyPreview {
                msg_id: msg.msg_id.clone(),
                author: msg.author_name.clone(),
                text: msg.body_plain.chars().take(80).collect(),
            });
            ui.set_focus(Focus::Composer);
            return;
        }
        let root_id = msg.parent_msg_id.unwrap_or(msg.msg_id);
        self.open_thread_by_id(ui, root_id);
    }

    pub fn open_thread_by_id(&mut self, ui: &mut UiState, root_msg_id: String) {
        self.open_thread_by_id_with_reply(ui, root_msg_id, None);
    }

    pub fn open_thread_by_id_with_reply(
        &mut self,
        ui: &mut UiState,
        root_msg_id: String,
        target_reply_id: Option<String>,
    ) {
        let Some(ConversationTarget::Channel {
            team_id,
            channel_id,
        }) = self.active_target.clone()
        else {
            return;
        };
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };

        self.stash_and_reset_draft(ui);
        self.thread_req_seq = self.thread_req_seq.wrapping_add(1);
        let req_seq = self.thread_req_seq;
        self.loading_thread = true;
        self.pending_thread = Some((conv_key.clone(), root_msg_id.clone()));
        self.pending_thread_reply_id = target_reply_id.clone();
        if let Ok(Some(cached)) = self.storage.get_thread(&conv_key, &root_msg_id, 200) {
            self.active_thread = Some(cached);
        } else if let Some(root) = self
            .messages
            .iter()
            .find(|m| m.msg_id == root_msg_id)
            .cloned()
        {
            self.active_thread = Some(ThreadView {
                conv_key: conv_key.clone(),
                root,
                replies: Vec::new(),
            });
        } else {
            // Nothing cached for this root: do not keep showing the previously open thread.
            self.active_thread = None;
        }
        self.bump_thread_gen();
        ui.thread_drawer_open = true;
        ui.composer_target_thread = true;
        ui.narrow_pane = NarrowPane::Thread;
        ui.thread_scroll = ScrollState::default();
        ui.pending_thread_reveal = false;
        if let (Some(ref target_id), Some(ref thread)) = (&target_reply_id, &self.active_thread) {
            if thread.root.msg_id == *target_id {
                ui.thread_scroll.selected_idx = Some(0);
                ui.pending_thread_reveal = true;
            } else if let Some(pos) = thread.replies.iter().position(|r| r.msg_id == *target_id) {
                ui.thread_scroll.selected_idx = Some(pos + 1);
                ui.pending_thread_reveal = true;
            }
        }
        self.restore_draft(ui);
        ui.set_focus(Focus::Thread);

        self.sync_ctrl
            .set_focus(self.active_target.clone(), Some(root_msg_id.clone()));

        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            match graph
                .get_thread_with_coverage(&team_id, &channel_id, &root_msg_id, 200)
                .await
            {
                Ok((thread, complete)) => {
                    let cached = thread.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = storage.save_fetched_thread(&cached, complete);
                    })
                    .await;
                    let _ = tx.send(UiMsg::ThreadLoaded {
                        req_seq,
                        conv_key,
                        root_msg_id,
                        thread,
                    });
                }
                Err(err) => {
                    let _ = tx.send(UiMsg::ThreadLoadFailed {
                        req_seq,
                        conv_key,
                        root_msg_id,
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    pub fn refresh_active_thread(&mut self, ui: &mut UiState) {
        let Some(ConversationTarget::Channel {
            team_id,
            channel_id,
        }) = self.active_target.clone()
        else {
            return;
        };
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let Some(root_msg_id) = self.active_thread.as_ref().map(|t| t.root.msg_id.clone()) else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }

        self.thread_req_seq = self.thread_req_seq.wrapping_add(1);
        let req_seq = self.thread_req_seq;
        self.loading_thread = true;
        self.pending_thread = Some((conv_key.clone(), root_msg_id.clone()));
        let task_label = "Sync thread replies".to_string();
        ui.tasks.begin(task_label.clone());

        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            match graph
                .get_thread_with_coverage(&team_id, &channel_id, &root_msg_id, 200)
                .await
            {
                Ok((fetched_thread, complete)) => {
                    let db_storage = storage.clone();
                    let db_conv = conv_key.clone();
                    let db_root = root_msg_id.clone();
                    let thread_opt = tokio::task::spawn_blocking(move || {
                        let _ = db_storage.save_fetched_thread(&fetched_thread, complete);
                        db_storage
                            .get_thread(&db_conv, &db_root, 200)
                            .ok()
                            .flatten()
                            .or(Some(fetched_thread))
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(thread) = thread_opt {
                        let _ = tx.send(UiMsg::ThreadLoaded {
                            req_seq,
                            conv_key,
                            root_msg_id,
                            thread,
                        });
                    }
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: None,
                    });
                }
                Err(err) => {
                    // The failure handler reports the error and ends the loading state.
                    let _ = tx.send(UiMsg::ThreadLoadFailed {
                        req_seq,
                        conv_key,
                        root_msg_id,
                        error: err.to_string(),
                    });
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: None,
                    });
                }
            }
        });
    }

    pub fn close_thread(&mut self, ui: &mut UiState) {
        self.stash_and_reset_draft(ui);
        ui.thread_drawer_open = false;
        ui.composer_target_thread = false;
        self.active_thread = None;
        self.bump_thread_gen();
        self.pending_thread = None;
        self.pending_thread_reply_id = None;
        self.thread_req_seq = self.thread_req_seq.wrapping_add(1);
        self.clipboard_paste_seq = self.clipboard_paste_seq.wrapping_add(1);
        self.loading_thread = false;
        ui.pending_thread_reveal = false;
        ui.narrow_pane = NarrowPane::Chat;
        self.sync_ctrl.set_focus(self.active_target.clone(), None);
        self.restore_draft(ui);
        ui.set_focus(Focus::Chat);
    }
}
