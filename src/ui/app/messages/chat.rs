//! Conversation messages, thread loading, send/delete/reaction, and chat creation `UiMsg` handlers.

use crate::models::{MemberInfo, MessageItem, ThreadView};

use super::super::helpers::{
    clamp_chat_selection, clamp_thread_selection, mark_message_deleted_in_memory,
    merge_optimistic_messages,
};
use super::super::{AppState, DraftExtras, UiMsg, UiState};

impl AppState {
    pub(super) fn handle_chat_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::MessagesLoaded {
                req_seq,
                conv_key,
                messages,
                members,
            } => self.handle_messages_loaded(ui, req_seq, conv_key, messages, members),
            UiMsg::ReadStateFinished {
                conv_key,
                previous_count,
                previous_read_at,
                manual,
                result,
            } => self.finish_read_state(
                ui,
                &conv_key,
                previous_count,
                previous_read_at,
                manual,
                result,
            ),
            UiMsg::HistoryLoadFailed {
                req_seq,
                conv_key,
                error,
            } => {
                if self.conv_req_seq == req_seq
                    && self.active_conv_key.as_deref() == Some(&conv_key)
                {
                    self.loading_messages = false;
                    ui.error(format!("Could not load conversation history: {error}"));
                    self.history_error = Some(error);
                }
            }
            UiMsg::MembersLoaded {
                req_seq,
                conv_key,
                members,
                clear_loading,
            } => self.handle_members_loaded(req_seq, conv_key, members, clear_loading),
            UiMsg::OlderMessagesLoaded {
                req_seq,
                conv_key,
                messages,
                reached_eof,
            } => self.handle_older_messages_loaded(ui, req_seq, conv_key, messages, reached_eof),
            UiMsg::OlderMessagesFailed {
                req_seq,
                conv_key,
                local_messages,
                error,
            } => self.handle_older_messages_failed(ui, req_seq, conv_key, local_messages, error),
            UiMsg::ThreadLoaded {
                req_seq,
                conv_key,
                root_msg_id,
                thread,
            } => self.handle_thread_loaded(ui, req_seq, conv_key, root_msg_id, thread),
            UiMsg::ThreadLoadFailed {
                req_seq,
                conv_key,
                root_msg_id,
                error,
            } => self.handle_thread_load_failed(ui, req_seq, conv_key, root_msg_id, error),
            UiMsg::MessageSent {
                conv_key,
                parent_msg_id,
                optimistic_id,
                sent,
            } => self.handle_message_sent(ui, conv_key, parent_msg_id, optimistic_id, sent),
            UiMsg::MessageSendFailed {
                conv_key,
                parent_msg_id,
                optimistic_id,
                text,
                subject,
                reply,
                pending_images,
            } => self.handle_message_send_failed(
                ui,
                conv_key,
                parent_msg_id,
                optimistic_id,
                text,
                DraftExtras {
                    subject,
                    reply,
                    pending_images,
                },
            ),
            UiMsg::AttachmentSent { conv_key, sent } => {
                self.handle_attachment_sent(ui, conv_key, sent);
            }
            UiMsg::MessageDeleted {
                conv_key,
                msg_id,
                parent_msg_id,
            } => self.handle_message_deleted(conv_key, msg_id, parent_msg_id),
            UiMsg::ReactionUpdated {
                conv_key,
                msg_id,
                reaction_type,
                added,
            } => self.handle_reaction_updated(conv_key, msg_id, reaction_type, added),
            UiMsg::ChatCreated(conv) => {
                if !self
                    .conversations
                    .iter()
                    .any(|c| c.conv_key == conv.conv_key)
                {
                    self.conversations.insert(0, conv.clone());
                    self.bump_conversations_gen();
                }
                self.select_conversation(ui, conv.target);
            }
            _ => unreachable!("non-chat UiMsg routed to handle_chat_ui_msg"),
        }
    }

    fn handle_messages_loaded(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: String,
        messages: Vec<MessageItem>,
        members: Vec<MemberInfo>,
    ) {
        if req_seq == self.conv_req_seq && self.active_conv_key.as_deref() == Some(&conv_key) {
            self.loading_messages = false;
            if !messages.is_empty() {
                let prev_len = self.messages.len();
                let prev_last_id = self.messages.last().map(|m| m.msg_id.clone());
                merge_optimistic_messages(&mut self.messages, messages);
                self.bump_messages_gen();
                clamp_chat_selection(self.messages.len(), &mut ui.chat_scroll.selected_idx);
                let appended_at_bottom = self.messages.len() > prev_len
                    || self.messages.last().map(|m| m.msg_id.as_str()) != prev_last_id.as_deref();
                if appended_at_bottom
                    && !ui.chat_scroll.follow_tail
                    && ui.chat_scroll.scroll_up > 0
                    && ui.chat_scroll.total_lines > 0
                    && ui.pending_prepend_anchor.is_none()
                    && ui.pending_append_anchor.is_none()
                {
                    ui.pending_append_anchor = Some(ui.chat_scroll.offset);
                }
            }
            if self.cached_history_exhausted(&conv_key) {
                self.oldest_reached = true;
            }
            if !members.is_empty() {
                self.members = members;
            }
        }
    }

    fn handle_members_loaded(
        &mut self,
        req_seq: u64,
        conv_key: String,
        members: Vec<MemberInfo>,
        clear_loading: bool,
    ) {
        if req_seq == self.conv_req_seq && self.active_conv_key.as_deref() == Some(&conv_key) {
            if clear_loading {
                self.loading_messages = false;
            }
            if !members.is_empty() {
                self.members = members;
            }
        }
    }

    fn handle_older_messages_loaded(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: String,
        messages: Vec<MessageItem>,
        reached_eof: bool,
    ) {
        if req_seq == self.older_req_seq && self.active_conv_key.as_deref() == Some(&conv_key) {
            self.loading_older = false;
            self.oldest_reached = reached_eof;
            self.history_error = None;
            self.prepend_older_messages(ui, messages);
        }
    }

    fn handle_older_messages_failed(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: String,
        local_messages: Vec<MessageItem>,
        error: String,
    ) {
        if req_seq == self.older_req_seq && self.active_conv_key.as_deref() == Some(&conv_key) {
            self.loading_older = false;
            self.history_error = Some(error);
            self.prepend_older_messages(ui, local_messages);
        }
    }

    fn handle_thread_loaded(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: String,
        root_msg_id: String,
        mut thread: ThreadView,
    ) {
        // Accepted only for the latest in-flight thread request matching the active thread.
        if req_seq == self.thread_req_seq && self.thread_msg_is_current(&conv_key, &root_msg_id) {
            self.loading_thread = false;
            self.pending_thread = None;
            if let Some(existing) = self.active_thread.as_mut() {
                if existing.conv_key == thread.conv_key
                    && existing.root.msg_id == thread.root.msg_id
                {
                    merge_optimistic_messages(
                        &mut existing.replies,
                        std::mem::take(&mut thread.replies),
                    );
                    thread.replies = std::mem::take(&mut existing.replies);
                }
            }
            // The channel view shows `↳ N replies` from its own copy of the root, which
            // delta sync leaves at 0: carry the loaded thread's count over to it.
            let confirmed_replies = thread
                .replies
                .iter()
                .filter(|r| !r.deleted && !r.msg_id.starts_with("optimistic-"))
                .count();
            let reply_count = thread.root.reply_count.max(confirmed_replies);
            if let Some(root) = self
                .messages
                .iter_mut()
                .find(|m| m.msg_id == thread.root.msg_id && m.parent_msg_id.is_none())
            {
                if root.reply_count != reply_count {
                    root.reply_count = reply_count;
                    self.bump_messages_gen();
                }
            }
            let target_reply_id = self.pending_thread_reply_id.take();
            self.active_thread = Some(thread);
            self.bump_thread_gen();
            if let (Some(target_id), Some(active)) =
                (target_reply_id.as_deref(), self.active_thread.as_ref())
            {
                if active.root.msg_id == target_id {
                    ui.thread_scroll.selected_idx = Some(0);
                    ui.pending_thread_reveal = true;
                } else if let Some(pos) = active.replies.iter().position(|r| r.msg_id == target_id)
                {
                    ui.thread_scroll.selected_idx = Some(pos + 1);
                    ui.pending_thread_reveal = true;
                }
            }
            clamp_thread_selection(
                self.active_thread.as_ref(),
                &mut ui.thread_scroll.selected_idx,
            );
        }
    }

    fn handle_thread_load_failed(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: String,
        root_msg_id: String,
        error: String,
    ) {
        if req_seq == self.thread_req_seq && self.thread_msg_is_current(&conv_key, &root_msg_id) {
            self.loading_thread = false;
            let has_cached = self
                .active_thread
                .as_ref()
                .is_some_and(|t| t.root.msg_id == root_msg_id);
            if !has_cached {
                // Nothing to show: an empty drawer would look like it is still loading.
                self.close_thread(ui);
            }
            self.pending_thread = None;
            self.pending_thread_reply_id = None;
            ui.error(format!("Thread sync failed: {error}"));
        }
    }

    fn handle_message_sent(
        &mut self,
        ui: &mut UiState,
        conv_key: String,
        parent_msg_id: Option<String>,
        optimistic_id: Option<String>,
        sent: MessageItem,
    ) {
        self.update_conversation_preview_from_sent(&conv_key, &sent);
        if matches!(
            crate::models::ConversationTarget::from_conv_key(&conv_key),
            Some(crate::models::ConversationTarget::Chat { .. })
        ) {
            self.mark_opened_conversation(ui, &conv_key);
        }
        if self.active_conv_key.as_deref() == Some(&conv_key) {
            if let Some(pid) = parent_msg_id {
                if let Some(thread) = self.active_thread.as_mut() {
                    if thread.root.msg_id == pid {
                        if let Some(opt_id) = optimistic_id.as_deref() {
                            if let Some(pos) =
                                thread.replies.iter().position(|r| r.msg_id == opt_id)
                            {
                                if thread.replies.iter().any(|r| r.msg_id == sent.msg_id) {
                                    thread.replies.remove(pos);
                                } else {
                                    thread.replies[pos] = sent;
                                }
                            } else if !thread.replies.iter().any(|r| r.msg_id == sent.msg_id) {
                                thread.replies.push(sent);
                                ui.thread_scroll.bottom();
                            }
                        } else if !thread.replies.iter().any(|r| r.msg_id == sent.msg_id) {
                            thread.replies.push(sent);
                            ui.thread_scroll.bottom();
                        }
                        self.bump_thread_gen();
                    }
                }
                if let Some(root) = self.messages.iter_mut().find(|m| m.msg_id == pid) {
                    if let Ok(Some(db_root)) = self.storage.get_message(&conv_key, &pid) {
                        root.reply_count = db_root.reply_count;
                    } else {
                        root.reply_count = root.reply_count.saturating_add(1);
                    }
                    self.bump_messages_gen();
                }
            } else if let Some(opt_id) = optimistic_id.as_deref() {
                if let Some(pos) = self.messages.iter().position(|m| m.msg_id == opt_id) {
                    if self.messages.iter().any(|m| m.msg_id == sent.msg_id) {
                        self.messages.remove(pos);
                    } else {
                        self.messages[pos] = sent;
                    }
                    self.bump_messages_gen();
                } else if !self.messages.iter().any(|m| m.msg_id == sent.msg_id) {
                    self.messages.push(sent);
                    self.bump_messages_gen();
                    ui.chat_scroll.bottom();
                }
            } else if !self.messages.iter().any(|m| m.msg_id == sent.msg_id) {
                self.messages.push(sent);
                self.bump_messages_gen();
                ui.chat_scroll.bottom();
            }
        }
    }

    fn handle_message_send_failed(
        &mut self,
        ui: &mut UiState,
        conv_key: String,
        parent_msg_id: Option<String>,
        optimistic_id: Option<String>,
        text: String,
        extras: DraftExtras,
    ) {
        if self.active_conv_key.as_deref() == Some(&conv_key) {
            if let Some(ref opt_id) = optimistic_id {
                if let Some(ref pid) = parent_msg_id {
                    if let Some(thread) = self.active_thread.as_mut() {
                        if &thread.root.msg_id == pid {
                            thread.replies.retain(|r| &r.msg_id != opt_id);
                            self.bump_thread_gen();
                        }
                    }
                    clamp_thread_selection(
                        self.active_thread.as_ref(),
                        &mut ui.thread_scroll.selected_idx,
                    );
                } else {
                    self.messages.retain(|m| &m.msg_id != opt_id);
                    self.bump_messages_gen();
                    clamp_chat_selection(self.messages.len(), &mut ui.chat_scroll.selected_idx);
                }
            }
        }
        let key = match parent_msg_id {
            Some(pid) => format!("{conv_key}#thread:{pid}"),
            None => conv_key,
        };
        if self.current_draft_key(ui).as_ref() == Some(&key) {
            let c = &ui.composer;
            if c.has_no_text()
                && c.subject.is_empty()
                && c.reply.is_none()
                && c.pending_images.is_empty()
            {
                extras.restore(ui, &text);
            }
        } else if !self.drafts.contains_key(&key) && !self.draft_extras.contains_key(&key) {
            self.draft_extras.insert(key.clone(), extras);
            if !text.is_empty() {
                self.drafts.insert(key, text);
                self.persist_drafts();
            }
        }
    }

    fn handle_attachment_sent(&mut self, ui: &mut UiState, conv_key: String, sent: MessageItem) {
        self.update_conversation_preview_from_sent(&conv_key, &sent);
        if self.active_conv_key.as_deref() == Some(&conv_key) {
            if let Some(pid) = sent.parent_msg_id.clone() {
                if let Some(thread) = self.active_thread.as_mut() {
                    if thread.root.msg_id == pid
                        && !thread.replies.iter().any(|r| r.msg_id == sent.msg_id)
                    {
                        thread.replies.push(sent);
                        self.bump_thread_gen();
                        ui.thread_scroll.bottom();
                    }
                }
                if let Some(root) = self.messages.iter_mut().find(|m| m.msg_id == pid) {
                    if let Ok(Some(db_root)) = self.storage.get_message(&conv_key, &pid) {
                        root.reply_count = db_root.reply_count;
                    } else {
                        root.reply_count = root.reply_count.saturating_add(1);
                    }
                    self.bump_messages_gen();
                }
            } else if !self.messages.iter().any(|m| m.msg_id == sent.msg_id) {
                self.messages.push(sent);
                self.bump_messages_gen();
                ui.chat_scroll.bottom();
            }
        }
    }

    fn handle_message_deleted(
        &mut self,
        conv_key: String,
        msg_id: String,
        parent_msg_id: Option<String>,
    ) {
        if self.active_conv_key.as_deref() == Some(&conv_key) {
            if let Some(ref pid) = parent_msg_id {
                let mut thread_changed = false;
                if let Some(thread) = self.active_thread.as_mut() {
                    for r in &mut thread.replies {
                        if r.msg_id == msg_id {
                            mark_message_deleted_in_memory(r);
                            thread_changed = true;
                        }
                    }
                }
                if thread_changed {
                    self.bump_thread_gen();
                }
                if let Some(root) = self.messages.iter_mut().find(|m| &m.msg_id == pid) {
                    if let Ok(Some(db_root)) = self.storage.get_message(&conv_key, pid) {
                        root.reply_count = db_root.reply_count;
                        self.bump_messages_gen();
                    }
                }
            } else {
                let mut msg_changed = false;
                for m in &mut self.messages {
                    if m.msg_id == msg_id {
                        mark_message_deleted_in_memory(m);
                        msg_changed = true;
                    }
                }
                if msg_changed {
                    self.bump_messages_gen();
                }
                let mut thread_changed = false;
                if let Some(thread) = self.active_thread.as_mut() {
                    if thread.root.msg_id == msg_id {
                        mark_message_deleted_in_memory(&mut thread.root);
                        thread_changed = true;
                    }
                }
                if thread_changed {
                    self.bump_thread_gen();
                }
            }
        }
        if let Some(conv) = self
            .conversations
            .iter_mut()
            .find(|c| c.conv_key == conv_key)
        {
            if conv.last_msg_id.as_deref() == Some(msg_id.as_str()) {
                conv.last_msg_preview = Some("(deleted message)".to_string());
                self.bump_conversations_gen();
            }
        }
        if !self.my_user_id.is_empty()
            && self
                .activity_mentions
                .iter()
                .any(|am| am.conv_key == conv_key && am.msg_id == msg_id)
        {
            if let Ok(mentions) = self.storage.list_mentions_for_user(&self.my_user_id, 50) {
                self.activity_mentions = mentions;
                self.bump_mentions_gen();
            }
        }
    }

    fn handle_reaction_updated(
        &mut self,
        conv_key: String,
        msg_id: String,
        reaction_type: String,
        added: bool,
    ) {
        if self.active_conv_key.as_deref() == Some(&conv_key) {
            let my_name = self.my_profile.as_ref().map(|p| p.display_name.clone());
            let mut msg_changed = false;
            if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == msg_id) {
                crate::storage::apply_reaction_toggle(m, &reaction_type, added, my_name.as_deref());
                msg_changed = true;
            }
            if msg_changed {
                self.bump_messages_gen();
            }
            let mut thread_changed = false;
            if let Some(thread) = self.active_thread.as_mut() {
                if thread.root.msg_id == msg_id {
                    crate::storage::apply_reaction_toggle(
                        &mut thread.root,
                        &reaction_type,
                        added,
                        my_name.as_deref(),
                    );
                    thread_changed = true;
                }
                if let Some(r) = thread.replies.iter_mut().find(|r| r.msg_id == msg_id) {
                    crate::storage::apply_reaction_toggle(
                        r,
                        &reaction_type,
                        added,
                        my_name.as_deref(),
                    );
                    thread_changed = true;
                }
            }
            if thread_changed {
                self.bump_thread_gen();
            }
        }
    }
}
