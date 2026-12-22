//! Async message reaction, deletion, attachment download, and file upload requests.

use chrono::Utc;

use crate::parser;

use super::super::{AppState, UiMsg, UiState};
use crate::ui::hitmap::MessageScope;
use crate::ui::toast::ToastKind;

impl AppState {
    pub fn toggle_reaction(
        &mut self,
        ui: &mut UiState,
        scope: MessageScope,
        msg_index: usize,
        reaction_type: String,
    ) {
        let Some(target) = self.active_target.clone() else {
            return;
        };
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let Some(msg) = self.message_at(scope, msg_index).cloned() else {
            return;
        };
        let parent_msg_id = match scope {
            MessageScope::ThreadReply => self.active_thread.as_ref().map(|t| t.root.msg_id.clone()),
            _ => msg.parent_msg_id.clone(),
        };
        let currently_set = msg.reactions.iter().any(|r| {
            crate::models::reaction_emoji(&r.reaction_type)
                == crate::models::reaction_emoji(&reaction_type)
                && r.me_reacted
        });
        let enable = !currently_set;

        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let msg_id = msg.msg_id.clone();
        let my_name = self.my_profile.as_ref().map(|p| p.display_name.clone());
        let task_label = "Reaction".to_string();
        ui.tasks.begin(task_label.clone());

        tokio::spawn(async move {
            match graph
                .set_reaction(
                    &target,
                    &msg_id,
                    parent_msg_id.as_deref(),
                    &reaction_type,
                    enable,
                )
                .await
            {
                Ok(()) => {
                    let db_ck = conv_key.clone();
                    let db_mid = msg_id.clone();
                    let db_rx = reaction_type.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = storage.apply_local_reaction(
                            &db_ck,
                            &db_mid,
                            &db_rx,
                            enable,
                            my_name.as_deref(),
                        );
                    })
                    .await;
                    let _ = tx.send(UiMsg::ReactionUpdated {
                        conv_key,
                        msg_id,
                        reaction_type,
                        added: enable,
                    });
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: Some((format!("Reaction failed: {err}"), ToastKind::Error)),
                    });
                }
            }
        });
    }

    pub fn delete_message(
        &mut self,
        ui: &mut UiState,
        conv_key: String,
        msg_id: String,
        parent_msg_id: Option<String>,
    ) {
        let Some(target) = self.active_target.clone() else {
            return;
        };
        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let task_label = "Delete message".to_string();
        ui.tasks.begin(task_label.clone());

        tokio::spawn(async move {
            match graph
                .delete_message(&target, &msg_id, parent_msg_id.as_deref())
                .await
            {
                Ok(()) => {
                    let db_ck = conv_key.clone();
                    let db_mid = msg_id.clone();
                    let now = Utc::now().to_rfc3339();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = storage.apply_local_soft_delete(&db_ck, &db_mid, &now);
                    })
                    .await;
                    let _ = tx.send(UiMsg::MessageDeleted {
                        conv_key,
                        msg_id,
                        parent_msg_id,
                    });
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: Some(("Message deleted".to_string(), ToastKind::Success)),
                    });
                }
                Err(err) => {
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: Some((format!("Delete failed: {err}"), ToastKind::Error)),
                    });
                }
            }
        });
    }

    pub fn download_attachment(
        &mut self,
        ui: &mut UiState,
        scope: MessageScope,
        msg_index: usize,
        attach_index: usize,
    ) {
        let Some(msg) = self.message_at(scope, msg_index) else {
            return;
        };
        let Some(att) = crate::parser::effective_attachments(msg)
            .get(attach_index)
            .cloned()
        else {
            ui.info("Attachment not found");
            return;
        };
        let att_name = att.name.clone().unwrap_or_else(|| "attachment".to_string());
        let graph = self.graph.clone();
        let dest = self.download_dir.clone();
        let tx = self.ui_tx.clone();
        let task_label = format!("Download: {att_name}");
        ui.tasks.begin(task_label.clone());

        tokio::spawn(async move {
            match graph.download_attachment(&att, &dest).await {
                Ok(file) => {
                    let msg = format!("Saved: {}", file.path.display());
                    let _ = tx.send(UiMsg::AttachmentDownloaded(file));
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: Some((msg, ToastKind::Success)),
                    });
                }
                Err(err) => {
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: Some((format!("Download failed: {err}"), ToastKind::Error)),
                    });
                }
            }
        });
    }

    pub fn send_file(&mut self, ui: &mut UiState, path: String, caption: String, picked: bool) {
        let Some(target) = self.active_target.clone() else {
            ui.info("Select a conversation first");
            return;
        };
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let thread_root_id = if ui.composer_target_thread {
            let Some(thread) = &self.active_thread else {
                ui.error("Reopen the thread to send this file");
                return;
            };
            Some(thread.root.msg_id.clone())
        } else {
            None
        };
        let restore_caption = picked && !caption.is_empty();
        if restore_caption {
            self.clear_current_draft(ui);
        }
        let caption_html = if caption.trim().is_empty() {
            None
        } else {
            Some(
                parser::compile_outgoing_markdown(
                    caption.trim(),
                    None,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    None,
                )
                .body_html,
            )
        };

        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let task_label = "Upload file".to_string();
        ui.tasks.begin(task_label.clone());

        tokio::spawn(async move {
            match graph
                .send_file(
                    &target,
                    std::path::Path::new(&path),
                    caption_html.as_deref(),
                    thread_root_id.as_deref(),
                )
                .await
            {
                Ok(sent) => {
                    let _ = storage.upsert_messages(std::slice::from_ref(&sent));
                    let _ = tx.send(UiMsg::AttachmentSent { conv_key, sent });
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: Some(("File sent".to_string(), ToastKind::Success)),
                    });
                }
                Err(err) => {
                    if restore_caption {
                        let _ = tx.send(UiMsg::MessageSendFailed {
                            conv_key,
                            parent_msg_id: thread_root_id,
                            optimistic_id: None,
                            text: caption,
                            subject: String::new(),
                            reply: None,
                            pending_images: Vec::new(),
                        });
                    }
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: Some((format!("File send failed: {err}"), ToastKind::Error)),
                    });
                }
            }
        });
    }
}
