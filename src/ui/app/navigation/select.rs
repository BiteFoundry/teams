//! Active conversation switching, cache hydration, read-marking, and initial fetch.

use std::time::{Duration, Instant};

use chrono::Utc;

use crate::models::ConversationTarget;
use crate::sync;

use super::super::{AppState, Focus, NarrowPane, ScrollState, UiMsg, UiState};

struct ConversationFetchPlan {
    conv_req_seq: u64,
    conv_key: String,
    target: ConversationTarget,
    now_ts: String,
    need_messages_fetch: bool,
    need_reply_hydration: bool,
    need_members_fetch: bool,
}

impl AppState {
    pub(in crate::ui::app) fn select_conversation_internal(
        &mut self,
        ui: &mut UiState,
        target: ConversationTarget,
        record_history: bool,
        allow_prefetch: bool,
    ) {
        let new_key = target.conv_key();
        if self.active_conv_key.as_deref() == Some(&new_key) {
            self.focus_conversation_pane(ui);
            return;
        }

        let prev_key = self.active_conv_key.clone();
        // Drop a committed selection, but keep a drag the switching click itself just armed.
        if ui.drag_selection.has_selection() {
            ui.drag_selection.clear();
        }
        self.stash_and_reset_draft(ui);
        record_conversation_history(ui, prev_key, &new_key, record_history);

        let conv_req_seq = self.reset_active_conversation_state(ui, &target, &new_key);
        let now_ts = self.mark_active_conversation_read_locally(&new_key);

        self.sync_ctrl.set_focus(Some(target.clone()), None);

        const MEMBER_CACHE_TTL: Duration = Duration::from_secs(300);
        let need_messages_fetch = self.messages.is_empty();
        // Cached channel roots may come only from delta sync, which never carries replies, so
        // their `↳ N replies` pills stay hidden. Refresh one `$expand=replies` page in the
        // background on the first open this session; a cold open fetches that page anyway.
        let need_reply_hydration = target.is_channel()
            && self.reply_hydrated_convs.insert(new_key.clone())
            && !need_messages_fetch;
        let need_members_fetch = self.members.is_empty()
            || self
                .member_fetched_at
                .get(&new_key)
                .is_none_or(|t| t.elapsed() >= MEMBER_CACHE_TTL);
        self.loading_messages = need_messages_fetch;
        self.prefetched_convs.insert(new_key.clone());

        if tokio::runtime::Handle::try_current().is_err() {
            self.loading_messages = false;
            return;
        }

        if need_members_fetch {
            self.member_fetched_at
                .insert(new_key.clone(), Instant::now());
        }

        self.spawn_conversation_fetch(ConversationFetchPlan {
            conv_req_seq,
            conv_key: new_key.clone(),
            target,
            now_ts,
            need_messages_fetch,
            need_reply_hydration,
            need_members_fetch,
        });

        if allow_prefetch {
            self.maybe_prefetch_neighbors(ui, &new_key);
        }
    }

    fn reset_active_conversation_state(
        &mut self,
        ui: &mut UiState,
        target: &ConversationTarget,
        new_key: &str,
    ) -> u64 {
        let (prev_unread, prev_last_read_at) = self
            .conversations
            .iter()
            .find(|c| c.conv_key == new_key)
            .map(|c| (c.unread_count, c.last_read_at.clone()))
            .unwrap_or((0, None));
        ui.unread_anchor = if prev_unread > 0 {
            prev_last_read_at.map(|ts| (new_key.to_string(), ts))
        } else {
            None
        };

        self.set_active_conv_key(Some(new_key.to_string()));
        self.active_target = Some(target.clone());
        self.tail_message_updated = false;
        self.active_thread = None;
        self.bump_thread_gen();
        self.pending_thread = None;
        self.pending_thread_reply_id = None;
        self.conv_req_seq = self.conv_req_seq.wrapping_add(1);
        self.older_req_seq = self.older_req_seq.wrapping_add(1);
        self.thread_req_seq = self.thread_req_seq.wrapping_add(1);
        self.clipboard_paste_seq = self.clipboard_paste_seq.wrapping_add(1);
        self.html_fetch_seq = self.html_fetch_seq.wrapping_add(1);
        let conv_req_seq = self.conv_req_seq;
        self.loading_thread = false;
        self.loading_older = false;
        self.history_error = None;
        ui.thread_drawer_open = false;
        ui.composer_target_thread = false;
        ui.show_subject = false;
        ui.chat_scroll = ScrollState::default();
        ui.thread_scroll = ScrollState::default();
        ui.pending_prepend_anchor = None;
        ui.pending_append_anchor = None;
        ui.pending_reveal_selection = false;
        ui.pending_thread_reveal = false;

        self.messages = self
            .storage
            .list_root_messages(new_key, 80, None)
            .unwrap_or_default();
        self.bump_messages_gen();
        self.bump_thread_gen();
        // Decided after the window is loaded: an EOF cursor only says Graph has no older page,
        // while the cache can hold more rows than the 80 shown.
        self.oldest_reached = self.cached_history_exhausted(new_key);
        if prev_unread > 0 && ui.unread_anchor.is_none() {
            let unread_n = prev_unread as usize;
            if self.messages.len() > unread_n {
                let anchor_idx = self.messages.len() - unread_n - 1;
                ui.unread_anchor = Some((
                    new_key.to_string(),
                    self.messages[anchor_idx].created_at.clone(),
                ));
            }
        }
        self.members = self.storage.list_members(new_key).unwrap_or_default();
        self.restore_draft(ui);
        self.focus_conversation_pane(ui);
        conv_req_seq
    }

    fn mark_active_conversation_read_locally(&mut self, new_key: &str) -> String {
        let now_ts = Utc::now().to_rfc3339();
        self.active_marked_read_at = Some((new_key.to_string(), now_ts.clone()));
        if let Some(conv) = self
            .conversations
            .iter_mut()
            .find(|c| c.conv_key == new_key)
        {
            conv.unread_count = 0;
            conv.last_read_at = Some(now_ts.clone());
            self.bump_conversations_gen();
        }
        now_ts
    }

    fn spawn_conversation_fetch(&self, plan: ConversationFetchPlan) {
        let ConversationFetchPlan {
            conv_req_seq,
            conv_key,
            target,
            now_ts,
            need_messages_fetch,
            need_reply_hydration,
            need_members_fetch,
        } = plan;
        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            let mark_storage = storage.clone();
            let mark_conv_key = conv_key.clone();
            let mark_read_fut = tokio::task::spawn_blocking(move || {
                let _ = mark_storage.mark_conversation_read(&mark_conv_key, &now_ts);
            });
            let chat_read_fut = async {
                if let ConversationTarget::Chat { ref chat_id } = target {
                    let _ = graph.mark_chat_read(chat_id).await;
                }
            };
            let msgs_fut = async {
                if need_messages_fetch || need_reply_hydration {
                    // Fetch a single Graph page (`$top=50`, Graph's max page size) instead of
                    // requesting 60 messages across 2 sequential round-trips.
                    Some(graph.list_messages_page(&target, 50, None).await)
                } else {
                    None
                }
            };
            let members_fut = async {
                if need_members_fetch {
                    Some(graph.list_members(&target).await)
                } else {
                    None
                }
            };
            let (msgs_res_opt, members_res_opt, _, _) =
                tokio::join!(msgs_fut, members_fut, mark_read_fut, chat_read_fut);

            let fetched_page = msgs_res_opt.and_then(Result::ok);
            let fetched_members = members_res_opt.and_then(Result::ok);

            if fetched_page.is_some() || fetched_members.is_some() {
                let db_conv_key = conv_key.clone();
                let had_msgs = fetched_page.is_some();
                let (messages, members) = tokio::task::spawn_blocking(move || {
                    if let Some((ref msgs, next_link)) = fetched_page {
                        if !msgs.is_empty() {
                            let _ = storage.upsert_messages(msgs);
                        }
                        let _ = sync::save_initial_history_cursor_if_absent(
                            &storage,
                            &db_conv_key,
                            msgs,
                            next_link,
                        );
                    }
                    if let Some(ref members) = fetched_members {
                        let _ = storage.replace_members(&db_conv_key, members);
                    }
                    let messages = if had_msgs {
                        Some(
                            storage
                                .list_root_messages(&db_conv_key, 80, None)
                                .unwrap_or_default(),
                        )
                    } else {
                        None
                    };
                    let members = storage.list_members(&db_conv_key).unwrap_or_default();
                    (messages, members)
                })
                .await
                .unwrap_or_default();

                if let Some(messages) = messages {
                    let _ = tx.send(UiMsg::MessagesLoaded {
                        req_seq: conv_req_seq,
                        conv_key,
                        messages,
                        members,
                    });
                } else {
                    let _ = tx.send(UiMsg::MembersLoaded {
                        req_seq: conv_req_seq,
                        conv_key,
                        members,
                        clear_loading: need_messages_fetch,
                    });
                }
            } else if need_messages_fetch {
                let _ = tx.send(UiMsg::MembersLoaded {
                    req_seq: conv_req_seq,
                    conv_key,
                    members: Vec::new(),
                    clear_loading: true,
                });
            }
        });
    }

    fn focus_conversation_pane(&self, ui: &mut UiState) {
        ui.narrow_pane = NarrowPane::Chat;
        ui.set_focus(Focus::Composer);
    }
}

fn record_conversation_history(
    ui: &mut UiState,
    prev_key: Option<String>,
    new_key: &str,
    record_history: bool,
) {
    if let Some(prev) = prev_key {
        ui.last_conv_key = Some(prev);
    }
    if record_history {
        if !ui.conv_history.is_empty() {
            let keep = (ui.conv_history_pos + 1).min(ui.conv_history.len());
            ui.conv_history.truncate(keep);
        }
        if ui.conv_history.last().map(String::as_str) != Some(new_key) {
            ui.conv_history.push(new_key.to_string());
        }
        if ui.conv_history.len() > 64 {
            let excess = ui.conv_history.len() - 64;
            ui.conv_history.drain(..excess);
        }
        ui.conv_history_pos = ui.conv_history.len().saturating_sub(1);
    }
}
