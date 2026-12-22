//! Composer message sending and optimistic local message insertion.

use chrono::Utc;

use crate::models::{MessageItem, OutgoingMessage, QuotedReply};
use crate::parser;

use super::super::{AppState, UiMsg, UiState};
use crate::ui::toast::ToastKind;

impl AppState {
    pub fn send_composer(&mut self, ui: &mut UiState) {
        let Some(target) = self.active_target.clone() else {
            ui.info("Select a conversation first");
            return;
        };
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let text = ui.composer.text().trim().to_string();
        if text.is_empty() && ui.composer.pending_images.is_empty() {
            return;
        }

        let is_channel = target.is_channel();
        let thread_root_id = if ui.composer_target_thread {
            let Some(thread) = &self.active_thread else {
                ui.error("Reopen the thread to send this reply");
                return;
            };
            Some(thread.root.msg_id.clone())
        } else {
            None
        };
        let subject = if is_channel && thread_root_id.is_none() && ui.show_subject {
            ui.composer.subject_to_send()
        } else {
            None
        };
        let mentions = ui.composer.compiled_mentions();
        let inline_images = ui.composer.pending_images.clone();
        let quote = ui.composer.reply().map(|r| QuotedReply {
            msg_id: r.msg_id.clone(),
            author_name: r.author.clone(),
            preview_plain: r.text.clone(),
        });

        let outgoing: OutgoingMessage = parser::compile_outgoing_markdown(
            &text,
            subject,
            mentions,
            Vec::new(),
            inline_images.clone(),
            quote.clone(),
        );

        let optimistic_id = if inline_images.is_empty() {
            Some(self.push_optimistic_message(
                ui,
                &conv_key,
                thread_root_id.as_deref(),
                quote.as_ref(),
                &outgoing,
                &text,
            ))
        } else {
            None
        };

        let task_label = "Send message".to_string();
        ui.tasks.begin(task_label.clone());
        let subject = std::mem::take(&mut ui.composer.subject);
        let reply = ui.composer.reply.take();
        self.clear_current_draft(ui);
        ui.show_subject = false;

        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }

        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let quote_id = quote.map(|q| q.msg_id);

        tokio::spawn(async move {
            let result = if let Some(ref root_id) = thread_root_id {
                graph.reply_message(&target, root_id, &outgoing).await
            } else if let Some(ref reply_id) = quote_id {
                if !target.is_channel() {
                    graph.reply_message(&target, reply_id, &outgoing).await
                } else {
                    graph.send_message(&target, &outgoing).await
                }
            } else {
                graph.send_message(&target, &outgoing).await
            };

            match result {
                Ok(sent) => {
                    let _ = storage.upsert_messages(std::slice::from_ref(&sent));
                    let _ = tx.send(UiMsg::MessageSent {
                        conv_key,
                        parent_msg_id: thread_root_id,
                        optimistic_id,
                        sent,
                    });
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: None,
                        toast: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(UiMsg::MessageSendFailed {
                        conv_key,
                        parent_msg_id: thread_root_id,
                        optimistic_id,
                        text,
                        subject,
                        reply,
                        pending_images: inline_images,
                    });
                    let msg = format!("Send failed: {err}");
                    let _ = tx.send(UiMsg::TaskDone {
                        label: task_label,
                        error: Some(err.to_string()),
                        toast: Some((msg, ToastKind::Error)),
                    });
                }
            }
        });
    }

    fn push_optimistic_message(
        &mut self,
        ui: &mut UiState,
        conv_key: &str,
        thread_root_id: Option<&str>,
        quote: Option<&QuotedReply>,
        outgoing: &OutgoingMessage,
        text: &str,
    ) -> String {
        let opt_id = format!("optimistic-{}", uuid::Uuid::new_v4());
        let author_name = self
            .my_profile
            .as_ref()
            .map(|p| p.display_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Me".to_string());
        let optimistic_msg = MessageItem {
            msg_key: format!("{conv_key}|{opt_id}"),
            conv_key: conv_key.to_string(),
            msg_id: opt_id.clone(),
            parent_msg_id: thread_root_id.map(str::to_string),
            reply_to_id: quote.map(|q| q.msg_id.clone()),
            reply_to_author: quote.map(|q| q.author_name.clone()),
            reply_to_preview: quote.map(|q| q.preview_plain.clone()),
            subject: outgoing.subject.clone(),
            author_id: (!self.my_user_id.is_empty()).then(|| self.my_user_id.clone()),
            author_name,
            is_me: true,
            created_at: Utc::now().to_rfc3339(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: outgoing.body_html.clone(),
            body_plain: text.to_string(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            reactions: Vec::new(),
            reply_count: 0,
            web_url: None,
            etag: None,
        };
        if let Some(pid) = thread_root_id {
            let mut pushed_thread = false;
            if let Some(thread) = self.active_thread.as_mut() {
                if thread.root.msg_id == pid {
                    thread.replies.push(optimistic_msg);
                    ui.thread_scroll.bottom();
                    pushed_thread = true;
                }
            }
            if pushed_thread {
                self.bump_thread_gen();
            }
        } else {
            self.messages.push(optimistic_msg);
            self.bump_messages_gen();
            ui.chat_scroll.bottom();
        }
        opt_id
    }
}
