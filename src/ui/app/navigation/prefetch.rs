//! Bounded, rate-limited background prefetch of uncached adjacent conversations.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::models::{ConversationTarget, MessageItem};
use crate::sync;

use super::super::{AppState, UiState};
use crate::ui::nav_pane::{self, NavRow};

const MAX_PREFETCH_NEIGHBORS: usize = 2;
const PREFETCH_COOLDOWN: Duration = Duration::from_secs(3);

impl AppState {
    /// Bounded, rate-limited background prefetch of up to 2 uncached adjacent conversations in the
    /// visible nav pane. Triggered ONLY on interactive conversation navigation (never on startup
    /// auto-selection or periodic polling ticks) so automated polling budgets stay untouched.
    pub(super) fn maybe_prefetch_neighbors(&mut self, ui: &UiState, active_key: &str) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if self
            .last_prefetch_at
            .is_some_and(|t| t.elapsed() < PREFETCH_COOLDOWN)
        {
            return;
        }

        let targets = self.collect_prefetch_targets(ui, active_key);
        if targets.is_empty() {
            return;
        }

        self.last_prefetch_at = Some(Instant::now());
        for (key, _) in &targets {
            self.prefetched_convs.insert(key.clone());
        }

        self.spawn_prefetch_task(targets);
    }

    fn collect_prefetch_targets(
        &self,
        ui: &UiState,
        active_key: &str,
    ) -> Vec<(String, ConversationTarget)> {
        let rows = nav_pane::nav_rows_cached(self, ui);
        let mut visible_keys: Vec<String> = Vec::new();
        let mut seen_visible: HashSet<String> = HashSet::new();
        for row in rows.iter() {
            let key = match row {
                NavRow::Chat { conv_key, .. } | NavRow::TeamChannel { conv_key, .. } => conv_key,
                _ => continue,
            };
            if seen_visible.insert(key.clone()) {
                visible_keys.push(key.clone());
            }
        }
        let Some(pos) = visible_keys.iter().position(|k| k == active_key) else {
            return Vec::new();
        };

        let mut targets: Vec<(String, ConversationTarget)> =
            Vec::with_capacity(MAX_PREFETCH_NEIGHBORS);
        for delta in [1isize, -1, 2, -2] {
            if targets.len() >= MAX_PREFETCH_NEIGHBORS {
                break;
            }
            let idx = pos as isize + delta;
            if idx < 0 || (idx as usize) >= visible_keys.len() {
                continue;
            }
            let neighbor_key = &visible_keys[idx as usize];
            if neighbor_key == active_key || self.prefetched_convs.contains(neighbor_key) {
                continue;
            }
            if let Some(target) = self.target_for_conv_key(neighbor_key) {
                targets.push((neighbor_key.clone(), target));
            }
        }
        targets
    }

    fn spawn_prefetch_task(&self, targets: Vec<(String, ConversationTarget)>) {
        let sem = Arc::clone(&self.prefetch_sem);
        let graph = self.graph.clone();
        let storage = self.storage.clone();
        tokio::spawn(async move {
            let Ok(_permit) = sem.try_acquire_owned() else {
                return;
            };
            let check_storage = storage.clone();
            let uncached: Vec<(String, ConversationTarget)> =
                tokio::task::spawn_blocking(move || {
                    targets
                        .into_iter()
                        .filter(|(key, _)| {
                            check_storage
                                .list_root_messages(key, 1, None)
                                .map(|m| m.is_empty())
                                .unwrap_or(false)
                        })
                        .collect()
                })
                .await
                .unwrap_or_default();

            if uncached.is_empty() {
                return;
            }

            let mut chat_ids: Vec<String> = Vec::new();
            let mut channel_targets: Vec<(String, ConversationTarget)> = Vec::new();
            for (key, target) in uncached {
                match target {
                    ConversationTarget::Chat { chat_id } => chat_ids.push(chat_id),
                    ConversationTarget::Channel { .. } => channel_targets.push((key, target)),
                }
            }

            let chats_fut = async {
                if chat_ids.is_empty() {
                    return;
                }
                if let Ok(results) = graph.batch_fetch_chat_messages(&chat_ids, 20).await {
                    let all_msgs: Vec<MessageItem> = results
                        .into_iter()
                        .filter_map(|(_, msgs_opt)| msgs_opt)
                        .flatten()
                        .collect();
                    if !all_msgs.is_empty() {
                        let st = storage.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = st.upsert_messages(&all_msgs);
                        })
                        .await;
                    }
                }
            };

            let channels_fut = async {
                if channel_targets.is_empty() {
                    return;
                }
                let futs = channel_targets.into_iter().map(|(conv_key, target)| {
                    let graph = graph.clone();
                    let storage = storage.clone();
                    async move {
                        if let Ok((msgs, next_link)) =
                            graph.list_messages_page(&target, 50, None).await
                        {
                            let _ = tokio::task::spawn_blocking(move || {
                                if !msgs.is_empty() {
                                    let _ = storage.upsert_messages(&msgs);
                                }
                                let _ = sync::save_initial_history_cursor_if_absent(
                                    &storage, &conv_key, &msgs, next_link,
                                );
                            })
                            .await;
                        }
                    }
                });
                futures_util::future::join_all(futs).await;
            };

            tokio::join!(chats_fut, channels_fut);
        });
    }
}
