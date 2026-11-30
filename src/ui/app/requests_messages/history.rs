//! Older message history and older chats pagination requests.

use chrono::Utc;
use tokio::sync::mpsc;

use crate::auth;
use crate::graph::GraphClient;
use crate::models::{ConversationSummary, ConversationTarget, MessageItem, SyncCursor};
use crate::storage::Storage;

use super::super::helpers::is_expired_page_link_error;
use super::super::{AppState, UiMsg, UiState};
use crate::ui::toast::ToastKind;

struct OlderMessagesReq {
    req_seq: u64,
    conv_key: String,
    target: ConversationTarget,
    oldest_ts: Option<String>,
    oldest_id: Option<String>,
    batch_size: usize,
    explicit: bool,
    force_deep: bool,
    task_label: String,
    graph: GraphClient,
    storage: Storage,
    tx: mpsc::UnboundedSender<UiMsg>,
}

impl AppState {
    pub fn load_older(&mut self, ui: &mut UiState) {
        self.load_older_internal(ui, 50, true);
    }

    pub fn load_older_auto(&mut self, ui: &mut UiState) {
        self.load_older_internal(ui, 50, false);
    }

    pub fn load_older_with_depth(&mut self, ui: &mut UiState, batch_size: usize) {
        self.load_older_internal(ui, batch_size.max(1), true);
    }

    fn load_older_internal(&mut self, ui: &mut UiState, batch_size: usize, explicit: bool) {
        if self.loading_older {
            return;
        }
        if self.oldest_reached && batch_size <= 50 && !(explicit && self.history_error.is_some()) {
            if explicit {
                ui.info("All older messages loaded.");
            }
            return;
        }
        let Some(conv_key) = self.active_conv_key.clone() else {
            return;
        };
        let Some(target) = self
            .active_target
            .clone()
            .or_else(|| ConversationTarget::from_conv_key(&conv_key))
        else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }

        let earliest = self
            .messages
            .iter()
            .find(|m| !m.msg_id.starts_with("optimistic-"));
        let oldest_ts = earliest.map(|m| m.created_at.clone());
        let oldest_id = earliest.map(|m| m.msg_id.clone());

        self.older_req_seq = self.older_req_seq.wrapping_add(1);
        let req_seq = self.older_req_seq;
        self.loading_older = true;
        self.history_error = None;
        let task_label = "Load older messages".to_string();
        ui.tasks.begin(task_label.clone());

        let req = OlderMessagesReq {
            req_seq,
            conv_key,
            target,
            oldest_ts,
            oldest_id,
            batch_size,
            explicit,
            force_deep: batch_size > 50,
            task_label,
            graph: self.graph.clone(),
            storage: self.storage.clone(),
            tx: self.ui_tx.clone(),
        };

        tokio::spawn(run_load_older_messages(req));
    }

    pub fn load_older_chats(&mut self) {
        if self.loading_older_chats {
            return;
        }
        let cursor = self
            .storage
            .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)
            .ok()
            .flatten();
        // The stored cursor decides, not the cached flag: a fresh page-1 sync can replace a
        // stale EOF with a nextLink, and the flag would otherwise block that page for good.
        self.chats_oldest_reached = cursor.as_ref().is_some_and(SyncCursor::is_history_eof);
        if self.chats_oldest_reached {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.loading_older_chats = true;
        let saved_next_link = cursor
            .and_then(|c| c.delta_link)
            .filter(|link| !link.trim().is_empty());
        let fallback_target_count = self.conversations.len() + 50;
        let graph = self.graph.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();

        tokio::spawn(async move {
            type PagedChatsResult =
                anyhow::Result<(Vec<ConversationSummary>, Option<String>, bool)>;
            let mut paged: Option<PagedChatsResult> = None;
            if let Some(ref link) = saved_next_link {
                match graph.list_chats_page(50, Some(link)).await {
                    Ok((chats, next)) => {
                        let eof = next.is_none();
                        paged = Some(Ok((chats, next, eof)));
                    }
                    Err(err) if is_expired_page_link_error(&err) => {
                        // An expired `$skiptoken` fails the same way on every retry: drop the
                        // cursor and let the count-based listing below take over.
                        let clear_storage = storage.clone();
                        let dead_link = link.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            clear_storage.delete_sync_cursor_with_link(
                                SyncCursor::CHATS_LIST_SCOPE,
                                &dead_link,
                            )
                        })
                        .await;
                    }
                    Err(err) => paged = Some(Err(err)),
                }
            }
            let res = match paged {
                Some(res) => res,
                None => graph.list_chats(fallback_target_count).await.map(|chats| {
                    let eof = chats.len() < fallback_target_count;
                    (chats, None, eof)
                }),
            };

            match res {
                Ok((chats, next_link, reached_eof)) => {
                    let conversations = tokio::task::spawn_blocking(move || {
                        if !chats.is_empty() {
                            let _ = storage.upsert_conversations(&chats);
                        }
                        if next_link.is_some() || reached_eof {
                            let cursor = SyncCursor {
                                scope_key: SyncCursor::CHATS_LIST_SCOPE.to_string(),
                                delta_link: next_link,
                                oldest_msg_ts: if reached_eof {
                                    Some(SyncCursor::HISTORY_EOF.to_string())
                                } else {
                                    None
                                },
                                synced_at: Utc::now().to_rfc3339(),
                            };
                            let _ = storage.save_sync_cursor(&cursor);
                        }
                        storage.list_conversations().unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx.send(UiMsg::OlderChatsLoaded {
                        conversations,
                        reached_eof,
                    });
                }
                Err(_) => {
                    let _ = tx.send(UiMsg::OlderChatsFailed);
                }
            }
        });
    }
}

async fn run_load_older_messages(req: OlderMessagesReq) {
    let db_storage = req.storage.clone();
    let db_conv = req.conv_key.clone();
    let db_ts = req.oldest_ts.clone();
    let db_id = req.oldest_id.clone();
    let batch_size = req.batch_size;
    let (local_older, cursor) = tokio::task::spawn_blocking(move || {
        let older = match db_ts.as_deref() {
            Some(ts) => db_storage
                .list_older_root_messages(&db_conv, batch_size, ts, db_id.as_deref())
                .unwrap_or_default(),
            None => db_storage
                .list_root_messages(&db_conv, batch_size, None)
                .unwrap_or_default(),
        };
        let cur = db_storage
            .get_sync_cursor(&SyncCursor::history_scope(&db_conv))
            .ok()
            .flatten();
        (older, cur)
    })
    .await
    .unwrap_or_default();

    let cursor_is_eof = cursor.as_ref().is_some_and(|c| c.is_history_eof());
    if local_older.len() >= req.batch_size || (!req.force_deep && cursor_is_eof) {
        serve_cached_older_messages(req, local_older, cursor_is_eof).await;
    } else {
        let saved_link = cursor.and_then(|c| c.delta_link);
        fetch_remote_older_messages(req, local_older, saved_link).await;
    }
}

async fn serve_cached_older_messages(
    req: OlderMessagesReq,
    local_older: Vec<MessageItem>,
    cursor_is_eof: bool,
) {
    // Revalidate the cached older window against Graph online so edits, soft-deletes,
    // and reactions on older history pages appear when re-opening them. Fall back to
    // the cached local rows if offline or if the network request fails.
    // The walk starts at the newest page, so it is capped: a window deep in the
    // history is served from the cache instead of costing up to 15 requests.
    // An explicit history sync keeps the full budget.
    const REVALIDATE_MAX_PAGES: usize = 2;
    let batch_size = req.batch_size;
    let refreshed_older = if !local_older.is_empty() || req.explicit {
        match req
            .graph
            .fetch_older_messages_bounded(
                &req.target,
                None,
                req.oldest_ts.as_deref(),
                batch_size,
                REVALIDATE_MAX_PAGES,
            )
            .await
        {
            Ok((fetched_msgs, _)) if !fetched_msgs.is_empty() => {
                let write_storage = req.storage.clone();
                let db_conv = req.conv_key.clone();
                let db_ts = req.oldest_ts.clone();
                let db_id = req.oldest_id.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = write_storage.upsert_messages(&fetched_msgs);
                    match db_ts.as_deref() {
                        Some(ts) => write_storage
                            .list_older_root_messages(&db_conv, batch_size, ts, db_id.as_deref())
                            .unwrap_or(fetched_msgs),
                        None => write_storage
                            .list_root_messages(&db_conv, batch_size, None)
                            .unwrap_or(fetched_msgs),
                    }
                })
                .await
                .unwrap_or(local_older)
            }
            _ => local_older,
        }
    } else {
        local_older
    };

    let reached_eof = if !cursor_is_eof {
        false
    } else if refreshed_older.len() < batch_size {
        true
    } else {
        let check_storage = req.storage.clone();
        let check_conv = req.conv_key.clone();
        let earliest_in_batch = refreshed_older
            .first()
            .map(|m| (m.created_at.clone(), m.msg_id.clone()));
        tokio::task::spawn_blocking(move || match earliest_in_batch {
            Some((ts, id)) => check_storage
                .list_older_root_messages(&check_conv, 1, &ts, Some(&id))
                .map(|v| v.is_empty())
                .unwrap_or(true),
            None => true,
        })
        .await
        .unwrap_or(true)
    };
    let _ = req.tx.send(UiMsg::OlderMessagesLoaded {
        req_seq: req.req_seq,
        conv_key: req.conv_key,
        messages: refreshed_older,
        reached_eof,
    });
    let _ = req.tx.send(UiMsg::TaskDone {
        label: req.task_label,
        error: None,
        toast: None,
    });
}

async fn fetch_remote_older_messages(
    req: OlderMessagesReq,
    local_older: Vec<MessageItem>,
    saved_link: Option<String>,
) {
    let needed = req.batch_size.saturating_sub(local_older.len()).max(30);
    match req
        .graph
        .fetch_older_messages(
            &req.target,
            saved_link.as_deref(),
            req.oldest_ts.as_deref(),
            needed,
        )
        .await
    {
        Ok((fetched_msgs, new_next_link)) => {
            let write_storage = req.storage.clone();
            let db_conv = req.conv_key.clone();
            let db_ts = req.oldest_ts.clone();
            let db_id = req.oldest_id.clone();
            let batch_size = req.batch_size;
            let next_link_clone = new_next_link.clone();
            let (combined_older, reached_eof) = tokio::task::spawn_blocking(move || {
                if !fetched_msgs.is_empty() {
                    let _ = write_storage.upsert_messages(&fetched_msgs);
                }
                let oldest_fetched_ts = if next_link_clone.is_none() {
                    Some(SyncCursor::HISTORY_EOF.to_string())
                } else {
                    fetched_msgs
                        .iter()
                        .filter(|m| m.parent_msg_id.is_none())
                        .map(|m| m.created_at.clone())
                        .min()
                };
                let updated_cursor = SyncCursor {
                    scope_key: SyncCursor::history_scope(&db_conv),
                    delta_link: next_link_clone.clone(),
                    oldest_msg_ts: oldest_fetched_ts,
                    synced_at: Utc::now().to_rfc3339(),
                };
                let _ = write_storage.save_sync_cursor(&updated_cursor);

                let combined = match db_ts.as_deref() {
                    Some(ts) => write_storage
                        .list_older_root_messages(&db_conv, batch_size, ts, db_id.as_deref())
                        .unwrap_or_default(),
                    None => write_storage
                        .list_root_messages(&db_conv, batch_size, None)
                        .unwrap_or_default(),
                };
                let reached_eof = if next_link_clone.is_some() {
                    false
                } else if combined.len() < batch_size {
                    true
                } else if let Some(earliest) = combined.first() {
                    write_storage
                        .list_older_root_messages(
                            &db_conv,
                            1,
                            &earliest.created_at,
                            Some(&earliest.msg_id),
                        )
                        .map(|v| v.is_empty())
                        .unwrap_or(true)
                } else {
                    true
                };
                (combined, reached_eof)
            })
            .await
            .unwrap_or_default();

            let _ = req.tx.send(UiMsg::OlderMessagesLoaded {
                req_seq: req.req_seq,
                conv_key: req.conv_key,
                messages: combined_older,
                reached_eof,
            });
            let _ = req.tx.send(UiMsg::TaskDone {
                label: req.task_label,
                error: None,
                toast: None,
            });
        }
        Err(err) => {
            let raw_err = err.to_string();
            let tok = req
                .graph
                .auth()
                .current_tokens()
                .await
                .map(|t| t.access_token);
            let friendly_err = auth::explain_graph_permission_error(&raw_err, tok.as_deref())
                .unwrap_or_else(|| format!("Failed to load older messages: {raw_err}"));
            let _ = req.tx.send(UiMsg::OlderMessagesFailed {
                req_seq: req.req_seq,
                conv_key: req.conv_key,
                local_messages: local_older,
                error: friendly_err.clone(),
            });
            let _ = req.tx.send(UiMsg::TaskDone {
                label: req.task_label,
                error: Some(raw_err),
                toast: if req.explicit {
                    Some((friendly_err, ToastKind::Error))
                } else {
                    None
                },
            });
        }
    }
}
