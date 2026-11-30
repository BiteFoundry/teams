//! Tier-3 rotating channel delta polling and on-demand channel history sync.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};

use crate::{
    graph::GraphClient,
    models::{
        ConversationKind, ConversationSummary, ConversationTarget, CoreEvent, SyncCursor,
        TeamSummary,
    },
    storage::Storage,
};

use super::{
    backoff::{classify_sync_error, is_expired_delta_error, SyncErrorKind},
    build_notification_candidate, filter_changed_messages, filter_changed_messages_ref,
    run_storage, save_initial_history_cursor_if_absent, FocusTarget, BACKGROUND_CHANNEL_BATCH_SIZE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelPollCandidate {
    pub team_id: String,
    pub channel_id: String,
    pub conv_key: String,
    pub conv_title: String,
    pub pinned: bool,
    pub last_updated_at: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ChannelRotationState {
    pub(super) polled_in_round: HashSet<String>,
}

impl ChannelRotationState {
    pub(crate) fn take_next(
        &mut self,
        candidates: &[ChannelPollCandidate],
        already_picked_this_tick: &HashSet<String>,
    ) -> Option<ChannelPollCandidate> {
        if candidates.is_empty() {
            return None;
        }
        if let Some(cand) = candidates.iter().find(|c| {
            !self.polled_in_round.contains(&c.conv_key)
                && !already_picked_this_tick.contains(&c.conv_key)
        }) {
            return Some(cand.clone());
        }
        if candidates.iter().all(|c| {
            self.polled_in_round.contains(&c.conv_key)
                || already_picked_this_tick.contains(&c.conv_key)
        }) {
            self.polled_in_round.clear();
            return candidates
                .iter()
                .find(|c| !already_picked_this_tick.contains(&c.conv_key))
                .cloned();
        }
        None
    }

    pub(crate) fn mark_polled(&mut self, conv_key: &str) {
        self.polled_in_round.insert(conv_key.to_string());
    }

    pub(crate) fn unmark_polled(&mut self, conv_key: &str) {
        self.polled_in_round.remove(conv_key);
    }

    #[cfg(test)]
    pub(crate) fn select_next_batch(
        &mut self,
        candidates: &[ChannelPollCandidate],
        max_batch: usize,
    ) -> Vec<ChannelPollCandidate> {
        let mut picked = Vec::with_capacity(max_batch.min(candidates.len()));
        let mut picked_this_tick = HashSet::with_capacity(max_batch.min(candidates.len()));
        for _ in 0..max_batch {
            let Some(cand) = self.take_next(candidates, &picked_this_tick) else {
                break;
            };
            self.mark_polled(&cand.conv_key);
            picked_this_tick.insert(cand.conv_key.clone());
            picked.push(cand);
        }
        picked
    }
}

pub(crate) fn build_channel_poll_candidates(
    teams: &[TeamSummary],
    conversations: &[ConversationSummary],
    config_pinned: &HashSet<String>,
    active_conv_key: Option<&str>,
    restricted_channels: &HashSet<String>,
) -> Vec<ChannelPollCandidate> {
    let mut conv_meta: HashMap<&str, (bool, Option<&str>)> =
        HashMap::with_capacity(conversations.len());
    for c in conversations {
        if c.kind == ConversationKind::Channel || c.conv_key.starts_with("chan:") {
            conv_meta.insert(
                c.conv_key.as_str(),
                (c.pinned, c.last_updated_at.as_deref()),
            );
        }
    }

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for team in teams {
        for ch in &team.channels {
            let conv_key = ch.conv_key();
            if active_conv_key == Some(conv_key.as_str())
                || restricted_channels.contains(&conv_key)
                || !seen.insert(conv_key.clone())
            {
                continue;
            }
            let (db_pinned, last_updated_at) = conv_meta
                .get(conv_key.as_str())
                .copied()
                .unwrap_or((false, None));
            let pinned = db_pinned || config_pinned.contains(&conv_key);
            candidates.push(ChannelPollCandidate {
                team_id: ch.team_id.clone(),
                channel_id: ch.id.clone(),
                conv_title: format!("{} › #{}", team.display_name, ch.display_name),
                conv_key,
                pinned,
                last_updated_at: last_updated_at.map(str::to_string),
            });
        }
    }

    candidates.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                b.last_updated_at
                    .as_deref()
                    .unwrap_or("")
                    .cmp(a.last_updated_at.as_deref().unwrap_or(""))
            })
            .then_with(|| a.conv_title.cmp(&b.conv_title))
            .then_with(|| a.conv_key.cmp(&b.conv_key))
    });
    candidates
}

#[derive(Debug, Default)]
pub(super) struct ChannelDeltaOutcome {
    pub(super) any_summary_changed: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn poll_channels_tier3_rotating(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    live_focus_rx: Option<&watch::Receiver<FocusTarget>>,
    config_pinned: &HashSet<String>,
    active_conv_key: Option<&str>,
    rotation: &mut ChannelRotationState,
    restricted_channels: &mut HashSet<String>,
) -> Result<()> {
    let (teams, convs) = run_storage(storage, |st| {
        Ok((st.list_teams()?, st.list_conversations()?))
    })
    .await?;
    let candidates = build_channel_poll_candidates(
        &teams,
        &convs,
        config_pinned,
        active_conv_key,
        restricted_channels,
    );
    if candidates.is_empty() {
        return Ok(());
    }

    let mut picked_this_tick: HashSet<String> =
        HashSet::with_capacity(BACKGROUND_CHANNEL_BATCH_SIZE);
    let mut batch: Vec<ChannelPollCandidate> = Vec::with_capacity(BACKGROUND_CHANNEL_BATCH_SIZE);

    for _ in 0..BACKGROUND_CHANNEL_BATCH_SIZE {
        let Some(cand) = rotation.take_next(&candidates, &picked_this_tick) else {
            break;
        };
        let now_active = live_focus_rx.is_some_and(|rx| {
            rx.borrow()
                .target
                .as_ref()
                .is_some_and(|t| t.conv_key() == cand.conv_key)
        });
        picked_this_tick.insert(cand.conv_key.clone());
        if now_active {
            continue;
        }

        rotation.mark_polled(&cand.conv_key);
        batch.push(cand);
    }

    if batch.is_empty() {
        return Ok(());
    }

    let mut any_summary_changed = false;
    let mut first_auth_err: Option<anyhow::Error> = None;
    let mut first_transient_err: Option<anyhow::Error> = None;

    let mut stream = futures_util::stream::iter(batch)
        .map(|cand| {
            let graph = graph.clone();
            let storage = storage.clone();
            let event_tx = event_tx.clone();
            let live_focus_rx = live_focus_rx.cloned();
            async move {
                let res = refresh_channel_delta_once(
                    &graph,
                    &storage,
                    &event_tx,
                    &cand.team_id,
                    &cand.channel_id,
                    &cand.conv_key,
                    &cand.conv_title,
                    true,
                    live_focus_rx.as_ref(),
                )
                .await;
                (cand.conv_key, res)
            }
        })
        .buffer_unordered(BACKGROUND_CHANNEL_BATCH_SIZE);

    while let Some((conv_key, res)) = stream.next().await {
        match res {
            Ok(outcome) => {
                any_summary_changed |= outcome.any_summary_changed;
            }
            Err(err) => match classify_sync_error(&err) {
                // A channel we may not read, or one that no longer exists (deleted, or its
                // team was left): drop it from the rotation until the next full teams refresh
                // and keep polling the rest of the batch.
                SyncErrorKind::Forbidden403 | SyncErrorKind::NotFound404 => {
                    restricted_channels.insert(conv_key);
                }
                SyncErrorKind::Unauthorized401 => {
                    rotation.unmark_polled(&conv_key);
                    if first_auth_err.is_none() {
                        first_auth_err = Some(err);
                    }
                }
                SyncErrorKind::Transient => {
                    rotation.unmark_polled(&conv_key);
                    if first_transient_err.is_none() {
                        first_transient_err = Some(err);
                    }
                }
            },
        }
    }

    if any_summary_changed {
        let all_convs = run_storage(storage, |st| st.list_conversations()).await?;
        let _ = event_tx.send(CoreEvent::ConversationsUpdated(all_convs));
    }

    if let Some(err) = first_auth_err.or(first_transient_err) {
        return Err(err);
    }
    Ok(())
}

pub(super) async fn clear_channel_delta_cursor(
    storage: &Storage,
    conv_key: &str,
    expected: Option<SyncCursor>,
) -> Result<Option<SyncCursor>> {
    let cleared = SyncCursor {
        scope_key: conv_key.to_string(),
        delta_link: None,
        oldest_msg_ts: expected
            .as_ref()
            .and_then(|cursor| cursor.oldest_msg_ts.clone()),
        synced_at: chrono::Utc::now().to_rfc3339(),
    };
    run_storage(storage, move |st| {
        let outcome = st.apply_channel_delta(expected.as_ref(), &cleared, &[], &HashSet::new())?;
        Ok(outcome.map(|_| cleared))
    })
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn refresh_channel_delta_once(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    team_id: &str,
    channel_id: &str,
    conv_key: &str,
    conv_title: &str,
    mark_unread_on_new: bool,
    live_focus_rx: Option<&watch::Receiver<FocusTarget>>,
) -> Result<ChannelDeltaOutcome> {
    let key = conv_key.to_string();
    let mut cursor = run_storage(storage, move |st| st.get_sync_cursor(&key)).await?;
    let delta_link = cursor
        .as_ref()
        .and_then(|c| c.delta_link.as_deref())
        .map(str::trim)
        .filter(|link| !link.is_empty());
    let requested_at = chrono::Utc::now();
    let (messages, next_link, incremental) = match graph
        .sync_channel_messages_delta(team_id, channel_id, delta_link)
        .await
    {
        Ok((messages, next_link)) => {
            let incremental = delta_link.is_some();
            let next_link = next_link.or_else(|| delta_link.map(str::to_string));
            (messages, next_link, incremental)
        }
        Err(err) if is_expired_delta_error(&err) => {
            let Some(cleared) = clear_channel_delta_cursor(storage, conv_key, cursor).await? else {
                return Ok(ChannelDeltaOutcome::default());
            };
            cursor = Some(cleared);
            let target = ConversationTarget::Channel {
                team_id: team_id.to_string(),
                channel_id: channel_id.to_string(),
            };
            let (messages, _) = graph.list_messages_page(&target, 50, None).await?;
            (messages, None, false)
        }
        Err(err) => return Err(err),
    };
    let oldest_ts = messages
        .iter()
        .map(|m| m.created_at.as_str())
        .filter(|ts| !ts.is_empty())
        .min()
        .map(str::to_string)
        .or_else(|| cursor.as_ref().and_then(|c| c.oldest_msg_ts.clone()));
    let new_cursor = SyncCursor {
        scope_key: conv_key.to_string(),
        delta_link: next_link,
        oldest_msg_ts: oldest_ts,
        synced_at: requested_at.to_rfc3339(),
    };

    // An original post can arrive late. Use the last request time only to distinguish
    // a fresh post that has already changed from an edit to uncached channel history.
    let last_request_at = cursor
        .as_ref()
        .and_then(|c| chrono::DateTime::parse_from_rfc3339(&c.synced_at).ok());
    let live_focus_rx = live_focus_rx.cloned();
    let applied = run_storage(storage, move |st| {
        let focused_now = live_focus_rx.as_ref().is_some_and(|rx| {
            rx.borrow()
                .target
                .as_ref()
                .is_some_and(|target| target.conv_key() == new_cursor.scope_key)
        });
        let eligible_unread: HashSet<&str> = messages
            .iter()
            .filter(|message| {
                if !incremental
                    || !mark_unread_on_new
                    || focused_now
                    || message.is_me
                    || message.deleted
                {
                    return false;
                }
                let Ok(created) = chrono::DateTime::parse_from_rfc3339(&message.created_at) else {
                    return false;
                };
                let original = message.reactions.is_empty()
                    && message.last_modified_at.as_deref().is_none_or(|modified| {
                        chrono::DateTime::parse_from_rfc3339(modified)
                            .is_ok_and(|modified| modified == created)
                    });
                original || last_request_at.is_some_and(|cutoff| created >= cutoff)
            })
            .map(|message| message.msg_id.as_str())
            .collect();
        let Some(outcome) =
            st.apply_channel_delta(cursor.as_ref(), &new_cursor, &messages, &eligible_unread)?
        else {
            return Ok(None);
        };
        let newly_inserted = outcome
            .inserted_ids
            .iter()
            .filter(|id| eligible_unread.contains(id.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let new_messages = filter_changed_messages_ref(&messages, &newly_inserted);
        let changed = filter_changed_messages(messages, &outcome.changed_ids);
        Ok(Some((outcome, changed, new_messages)))
    })
    .await?;
    let Some((outcome, changed_messages, newly_inserted)) = applied else {
        return Ok(ChannelDeltaOutcome::default());
    };

    let any_summary_changed =
        !newly_inserted.is_empty() || !outcome.preview_updated_convs.is_empty();
    if !outcome.changed_ids.is_empty() {
        let _ = event_tx.send(CoreEvent::MessagesUpdated {
            conv_key: conv_key.to_string(),
            parent_msg_id: None,
            messages: changed_messages,
            notify_candidate: build_notification_candidate(conv_key, conv_title, &newly_inserted),
            changed_msg_ids: Some(outcome.changed_ids),
        });
    }
    Ok(ChannelDeltaOutcome {
        any_summary_changed,
    })
}

pub(super) async fn sync_channel_history(
    team_id: &str,
    channel_id: &str,
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
) -> Result<()> {
    let target = ConversationTarget::Channel {
        team_id: team_id.to_string(),
        channel_id: channel_id.to_string(),
    };
    let conv_key = target.conv_key();
    let (messages, next_link) = graph.list_messages_page(&target, 50, None).await?;
    let msgs_for_db = messages.clone();
    let key_for_db = conv_key.clone();
    run_storage(storage, move |st| {
        st.upsert_messages(&msgs_for_db)?;
        save_initial_history_cursor_if_absent(st, &key_for_db, &msgs_for_db, next_link)
    })
    .await?;
    let _ = event_tx.send(CoreEvent::MessagesUpdated {
        conv_key,
        parent_msg_id: None,
        messages,
        notify_candidate: None,
        changed_msg_ids: None,
    });
    Ok(())
}
