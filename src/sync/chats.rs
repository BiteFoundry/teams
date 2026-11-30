//! Tier-2 chat preview diffing, rolling revalidation, and bulk conversation refresh.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};

use crate::{
    graph::GraphClient,
    models::{ConversationSummary, ConversationTarget, CoreEvent, MessageItem},
    storage::Storage,
};

use super::{
    build_notification_candidate,
    channels::{build_channel_poll_candidates, refresh_channel_delta_once},
    filter_changed_messages, filter_changed_messages_ref,
    presence::{poll_presences_tier3_with_cache, PresencePollCache},
    run_storage, save_initial_chats_list_cursor, FocusTarget, MAX_REFRESH_CHANNELS,
    MAX_TIER2_BATCH_SUBREQS, MIN_ROLLING_CHAT_SLOTS, ROLLING_CHAT_REVALIDATE_BATCH,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChatPollCacheEntry {
    pub(super) last_msg_id: Option<String>,
    last_updated_at: Option<String>,
    last_msg_preview: Option<String>,
    title: String,
    unread_count: i32,
}

pub(super) type ChatPollCache = HashMap<String, ChatPollCacheEntry>;

#[cfg_attr(not(test), allow(dead_code))]
pub(super) async fn poll_chats_tier2_with_cache(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    chat_cache: &mut ChatPollCache,
    chat_cache_seeded: &mut bool,
    chats_cursor_initialized: &mut bool,
) -> Result<()> {
    let mut rolling_cursor = 0usize;
    poll_chats_tier2_with_rolling_cache(
        graph,
        storage,
        event_tx,
        chat_cache,
        chat_cache_seeded,
        chats_cursor_initialized,
        &mut rolling_cursor,
    )
    .await
}

pub(super) async fn poll_chats_tier2_with_rolling_cache(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    chat_cache: &mut ChatPollCache,
    chat_cache_seeded: &mut bool,
    chats_cursor_initialized: &mut bool,
    rolling_cursor: &mut usize,
) -> Result<()> {
    // Seed known conversations at startup, and refresh newly-discovered DB chats at the start
    // of each rotation cycle so older chats loaded beyond page 1 also enter rotation.
    if !*chat_cache_seeded || *rolling_cursor == 0 {
        let existing = run_storage(storage, |st| st.list_conversations()).await?;
        for conv in existing {
            if !conv.kind.is_channel() {
                chat_cache
                    .entry(conv.conv_key)
                    .or_insert(ChatPollCacheEntry {
                        last_msg_id: conv.last_msg_id,
                        last_updated_at: conv.last_updated_at,
                        last_msg_preview: conv.last_msg_preview,
                        title: conv.title,
                        unread_count: conv.unread_count,
                    });
            }
        }
        *chat_cache_seeded = true;
    }

    let chats_page = graph.list_chats_page_detailed(50, None).await?;
    let chats = chats_page.chats;
    let next_link = chats_page.next_link;
    let explicit_null_topic_keys = chats_page.explicit_null_topic_keys;

    let mut dirty_ids = Vec::new();
    let mut dirty_set = HashSet::new();
    let mut clean_pool = Vec::new();
    let mut clean_seen = HashSet::new();
    let mut changed_chats = Vec::new();
    for chat in &chats {
        let next_entry = ChatPollCacheEntry {
            last_msg_id: chat.last_msg_id.clone(),
            last_updated_at: chat.last_updated_at.clone(),
            last_msg_preview: chat.last_msg_preview.clone(),
            title: chat.title.clone(),
            unread_count: chat.unread_count,
        };
        let cached = chat_cache.get(&chat.conv_key);
        let changed = cached != Some(&next_entry);
        if changed {
            changed_chats.push(chat.clone());
        }

        if let ConversationTarget::Chat { chat_id } = &chat.target {
            let is_dirty = match cached {
                None => chat.last_msg_id.is_some() || chat.last_updated_at.is_some(),
                Some(entry) => {
                    (chat.last_msg_id.is_some() && chat.last_msg_id != entry.last_msg_id)
                        || (chat.last_updated_at.is_some()
                            && chat.last_updated_at != entry.last_updated_at)
                        || (chat.last_msg_preview != entry.last_msg_preview)
                }
            };
            if is_dirty {
                if dirty_set.insert(chat_id.clone()) {
                    dirty_ids.push(chat_id.clone());
                }
            } else if clean_seen.insert(chat_id.clone()) {
                clean_pool.push(chat_id.clone());
            }
        }
    }

    // Include known cached chats beyond page 1 of `/me/chats?$top=50` in deterministic order
    // so older cached inactive conversations also get bounded rotating turns without extra pages.
    let mut beyond_page1_ids: Vec<String> = chat_cache
        .keys()
        .filter_map(|conv_key| conv_key.strip_prefix("chat:").map(str::to_string))
        .filter(|cid| !dirty_set.contains(cid) && !clean_seen.contains(cid))
        .collect();
    beyond_page1_ids.sort();
    clean_pool.extend(beyond_page1_ids);

    // Keep each tick strictly bounded to one `$batch` request (<= MAX_TIER2_BATCH_SUBREQS = 20)
    // while always reserving rotating slots so 20+ dirty chats cannot starve inactive rotation.
    let rolling_slots = if clean_pool.is_empty() {
        0
    } else if dirty_ids.len() + ROLLING_CHAT_REVALIDATE_BATCH <= MAX_TIER2_BATCH_SUBREQS {
        ROLLING_CHAT_REVALIDATE_BATCH.min(clean_pool.len())
    } else {
        MIN_ROLLING_CHAT_SLOTS.min(clean_pool.len())
    };
    let dirty_budget = MAX_TIER2_BATCH_SUBREQS.saturating_sub(rolling_slots);

    let mut fetch_ids = Vec::with_capacity(MAX_TIER2_BATCH_SUBREQS);
    let mut deferred_dirty_keys: HashSet<String> = HashSet::new();
    for (idx, cid) in dirty_ids.iter().enumerate() {
        if idx < dirty_budget {
            fetch_ids.push(cid.clone());
        } else {
            deferred_dirty_keys.insert(
                ConversationTarget::Chat {
                    chat_id: cid.clone(),
                }
                .conv_key(),
            );
        }
    }
    if rolling_slots > 0 {
        let start = *rolling_cursor % clean_pool.len();
        for offset in 0..rolling_slots {
            fetch_ids.push(clean_pool[(start + offset) % clean_pool.len()].clone());
        }
        *rolling_cursor = (start + rolling_slots) % clean_pool.len();
    }

    let chat_by_id: HashMap<String, &ConversationSummary> = chats
        .iter()
        .filter_map(|c| match &c.target {
            ConversationTarget::Chat { chat_id } => Some((chat_id.clone(), c)),
            _ => None,
        })
        .collect();

    if !changed_chats.is_empty() || !*chats_cursor_initialized {
        let to_upsert = changed_chats.clone();
        let save_cursor = !*chats_cursor_initialized;
        run_storage(storage, move |st| {
            if !to_upsert.is_empty() {
                st.upsert_conversations_with_null_topics(&to_upsert, &explicit_null_topic_keys)?;
            }
            if save_cursor {
                save_initial_chats_list_cursor(st, next_link)?;
            }
            Ok(())
        })
        .await?;
        *chats_cursor_initialized = true;
    }

    let mut any_preview_updated = false;
    // Chats whose `$batch` sub-response was throttled, failed or unreadable this tick.
    let mut failed_keys: HashSet<String> = HashSet::new();
    if !fetch_ids.is_empty() {
        let fetched = graph.batch_fetch_chat_messages(&fetch_ids, 20).await?;
        let mut ready_meta: Vec<(String, String)> = Vec::new();
        let mut ready_batches: Vec<Vec<MessageItem>> = Vec::new();
        for (chat_id, messages) in fetched {
            let conv_key = ConversationTarget::Chat {
                chat_id: chat_id.clone(),
            }
            .conv_key();
            let Some(messages) = messages else {
                failed_keys.insert(conv_key);
                continue;
            };
            let conv_title = chat_by_id
                .get(&chat_id)
                .map(|c| c.title.clone())
                .or_else(|| chat_cache.get(&conv_key).map(|e| e.title.clone()))
                .unwrap_or_else(|| conv_key.clone());
            ready_meta.push((conv_key, conv_title));
            ready_batches.push(messages);
        }

        if !ready_batches.is_empty() {
            let batch_results = run_storage(storage, move |st| {
                let outcomes = st.upsert_message_batches_detailed(&ready_batches)?;
                let mut results = Vec::with_capacity(outcomes.len());
                for (messages, outcome) in ready_batches.into_iter().zip(outcomes) {
                    let inserted = filter_changed_messages_ref(&messages, &outcome.inserted_ids);
                    let changed = filter_changed_messages(messages, &outcome.changed_ids);
                    results.push((outcome, changed, inserted));
                }
                Ok(results)
            })
            .await?;

            for ((conv_key, conv_title), (outcome, changed_messages, newly_inserted_messages)) in
                ready_meta.into_iter().zip(batch_results)
            {
                if !outcome.preview_updated_convs.is_empty() {
                    any_preview_updated = true;
                }
                if !outcome.changed_ids.is_empty() {
                    let notify_candidate = build_notification_candidate(
                        &conv_key,
                        &conv_title,
                        &newly_inserted_messages,
                    );
                    let _ = event_tx.send(CoreEvent::MessagesUpdated {
                        conv_key,
                        parent_msg_id: None,
                        messages: changed_messages,
                        notify_candidate,
                        changed_msg_ids: Some(outcome.changed_ids),
                    });
                }
            }
        }
    }

    for chat in &changed_chats {
        // Keep deferred dirty chats marked stale in `chat_cache` so the next tick fetches them;
        // the same goes for a chat whose messages could not be fetched this tick.
        if deferred_dirty_keys.contains(&chat.conv_key) {
            continue;
        }
        if failed_keys.contains(&chat.conv_key) {
            // A chat seen for the first time has no entry yet. Leave a blank one, so the
            // start-of-rotation seeding from SQLite (which already holds the new summary)
            // cannot record it as clean before its messages were fetched.
            chat_cache
                .entry(chat.conv_key.clone())
                .or_insert_with(|| ChatPollCacheEntry {
                    last_msg_id: None,
                    last_updated_at: None,
                    last_msg_preview: None,
                    title: chat.title.clone(),
                    unread_count: chat.unread_count,
                });
            continue;
        }
        chat_cache.insert(
            chat.conv_key.clone(),
            ChatPollCacheEntry {
                last_msg_id: chat.last_msg_id.clone(),
                last_updated_at: chat.last_updated_at.clone(),
                last_msg_preview: chat.last_msg_preview.clone(),
                title: chat.title.clone(),
                unread_count: chat.unread_count,
            },
        );
    }

    if !changed_chats.is_empty() || any_preview_updated {
        let all_convs = run_storage(storage, |st| st.list_conversations()).await?;
        if any_preview_updated {
            for conv in &all_convs {
                if let Some(entry) = chat_cache.get_mut(&conv.conv_key) {
                    entry.last_msg_preview = conv.last_msg_preview.clone();
                }
            }
        }
        let _ = event_tx.send(CoreEvent::ConversationsUpdated(all_convs));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn refresh_all_conversations_with_cache(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    chat_cache: &mut ChatPollCache,
    chat_cache_seeded: &mut bool,
    chats_cursor_initialized: &mut bool,
    rolling_cursor: &mut usize,
    config_pinned: &HashSet<String>,
    live_focus_rx: Option<&watch::Receiver<FocusTarget>>,
    fallback_active_conv_key: Option<&str>,
    presence_cache: Option<&mut PresencePollCache>,
) -> Result<()> {
    let (chats_res, teams_res) = tokio::join!(
        poll_chats_tier2_with_rolling_cache(
            graph,
            storage,
            event_tx,
            chat_cache,
            chat_cache_seeded,
            chats_cursor_initialized,
            rolling_cursor,
        ),
        graph.list_joined_teams_with_channels(),
    );
    let mut first_err: Option<anyhow::Error> = chats_res.err();

    let presence_fut = async {
        if let Some(p_cache) = presence_cache {
            let _ = poll_presences_tier3_with_cache(graph, storage, event_tx, p_cache).await;
        }
    };

    let teams_fut = async {
        match teams_res {
            Ok(fetched) => {
                let teams =
                    run_storage(storage, move |st| st.upsert_joined_teams(&fetched)).await?;
                let _ = event_tx.send(CoreEvent::TeamsUpdated(teams.clone()));
                let existing_convs = run_storage(storage, |st| st.list_conversations()).await?;
                let empty_restricted = HashSet::new();
                let mut candidates = build_channel_poll_candidates(
                    &teams,
                    &existing_convs,
                    config_pinned,
                    None,
                    &empty_restricted,
                );
                // Ensure the currently focused channel is always prioritized inside the refresh budget.
                let initial_live_active = live_focus_rx
                    .and_then(|rx| {
                        rx.borrow()
                            .target
                            .as_ref()
                            .map(ConversationTarget::conv_key)
                    })
                    .or_else(|| fallback_active_conv_key.map(str::to_string));
                if let Some(ref active_key) = initial_live_active {
                    if let Some(pos) = candidates.iter().position(|c| &c.conv_key == active_key) {
                        let active_cand = candidates.remove(pos);
                        candidates.insert(0, active_cand);
                    }
                }

                // Explicit refresh reconciles up to MAX_REFRESH_CHANNELS via delta with bounded
                // concurrency so new posts, @me mentions, deletions, and unread counts surface
                // quickly without a 20-RTT serial waterfall.
                const REFRESH_CHANNEL_CONCURRENCY: usize = 5;
                let fallback_active = fallback_active_conv_key.map(str::to_string);
                futures_util::stream::iter(candidates.into_iter().take(MAX_REFRESH_CHANNELS))
                    .map(|cand| {
                        let graph = graph.clone();
                        let storage = storage.clone();
                        let event_tx = event_tx.clone();
                        let live_focus_rx = live_focus_rx.cloned();
                        let fallback_active = fallback_active.clone();
                        async move {
                            let live_active = live_focus_rx
                                .as_ref()
                                .and_then(|rx| {
                                    rx.borrow()
                                        .target
                                        .as_ref()
                                        .map(ConversationTarget::conv_key)
                                })
                                .or(fallback_active);
                            let is_active = live_active.as_deref() == Some(cand.conv_key.as_str());
                            let _ = refresh_channel_delta_once(
                                &graph,
                                &storage,
                                &event_tx,
                                &cand.team_id,
                                &cand.channel_id,
                                &cand.conv_key,
                                &cand.conv_title,
                                !is_active,
                                live_focus_rx.as_ref(),
                            )
                            .await;
                        }
                    })
                    .buffer_unordered(REFRESH_CHANNEL_CONCURRENCY)
                    .for_each(|()| async {})
                    .await;

                let all_convs = run_storage(storage, |st| st.list_conversations()).await?;
                let _ = event_tx.send(CoreEvent::ConversationsUpdated(all_convs));
                Ok(None)
            }
            Err(err) => Ok(Some(err)),
        }
    };

    let (teams_stage_res, ()) = tokio::join!(teams_fut, presence_fut);
    let teams_err = match teams_stage_res {
        Ok(err_opt) => err_opt,
        Err(db_err) => return Err(db_err),
    };
    if let Some(err) = teams_err {
        if let Some(prev) = first_err.take() {
            first_err = Some(anyhow::anyhow!("{prev}; Teams refresh failed: {err}"));
        } else {
            first_err = Some(err);
        }
    }

    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn collect_dirty_chat_ids(
    fresh_chats: &[ConversationSummary],
    cached_by_key: &HashMap<String, ConversationSummary>,
) -> Vec<String> {
    let mut dirty = Vec::new();
    for chat in fresh_chats {
        let ConversationTarget::Chat { chat_id } = &chat.target else {
            continue;
        };
        let is_dirty = match cached_by_key.get(&chat.conv_key) {
            None => chat.last_msg_id.is_some() || chat.last_updated_at.is_some(),
            Some(cached) => {
                (chat.last_msg_id.is_some() && chat.last_msg_id != cached.last_msg_id)
                    || (chat.last_updated_at.is_some()
                        && chat.last_updated_at != cached.last_updated_at)
                    || (chat.last_msg_preview != cached.last_msg_preview)
            }
        };
        if is_dirty {
            dirty.push(chat_id.clone());
        }
    }
    dirty
}
