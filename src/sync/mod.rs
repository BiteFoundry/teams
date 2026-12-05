//! Adaptive 2-lane background synchronization engine for Microsoft Teams (Fast Interactive Lane + Background Poll Lane).

mod active;
mod background;
mod backoff;
mod channels;
mod chats;
mod presence;
mod scheduler;

#[cfg(test)]
mod tests;

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use crate::{
    graph::GraphClient,
    models::{ConversationTarget, MessageItem, NotificationCandidate, SyncCursor},
    storage::Storage,
};

pub use scheduler::spawn_sync_engine;

pub(crate) use self::backoff::{SyncSharedState, WindowFocusState};
#[cfg(test)]
#[allow(unused_imports)]
use self::{
    active::{sync_active_focus, sync_active_focus_with_state},
    channels::{
        poll_channels_tier3_rotating, refresh_channel_delta_once, sync_channel_history,
        ChannelRotationState,
    },
    chats::{
        poll_chats_tier2_with_cache, poll_chats_tier2_with_rolling_cache,
        refresh_all_conversations_with_cache, ChatPollCache,
    },
    presence::{poll_presences_tier3_with_cache, PresencePollCache},
    scheduler::handle_lane1_error,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::{
    backoff::{
        classify_sync_error, effective_active_idle_multiplier, idle_multiplier,
        is_expired_delta_error, ErrorBackoffState, PeriodicBackoffTracker, SyncErrorKind,
    },
    channels::{build_channel_poll_candidates, ChannelPollCandidate},
    chats::collect_dirty_chat_ids,
};

pub(super) const IDLE_THRESHOLD_SECS: u64 = bitefoundry_runtime::sync::DEFAULT_IDLE_THRESHOLD_SECS;
#[cfg(test)]
pub(super) const DEEP_IDLE_THRESHOLD_SECS: u64 =
    bitefoundry_runtime::sync::DEFAULT_DEEP_IDLE_THRESHOLD_SECS;
pub(super) const AUTH_EXPIRY_PAUSE_SECS: u64 = 30;
pub(super) const MAX_POLLED_PRESENCE_PEERS: usize = 60;
pub(super) const MAX_TIER2_BATCH_SUBREQS: usize = 20;
pub(super) const ROLLING_CHAT_REVALIDATE_BATCH: usize = 5;
pub(super) const MIN_ROLLING_CHAT_SLOTS: usize = 2;
pub(super) const MAX_REFRESH_CHANNELS: usize = 20;
pub(super) const BACKGROUND_CHANNEL_BATCH_SIZE: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusTarget {
    pub target: Option<ConversationTarget>,
    pub thread_root_id: Option<String>,
}

#[derive(Clone)]
pub struct SyncController {
    focus_tx: watch::Sender<FocusTarget>,
    nudge_tx: mpsc::UnboundedSender<SyncCommand>,
    shared: Arc<SyncSharedState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SyncCommand {
    RefreshConversations,
    SyncActiveNow,
    SyncChannelHistory { team_id: String, channel_id: String },
    NotifyUserActivity,
    SetWindowFocus { focused: bool },
    Shutdown,
}

impl SyncController {
    pub fn from_channels(
        focus_tx: watch::Sender<FocusTarget>,
        nudge_tx: mpsc::UnboundedSender<SyncCommand>,
        _legacy_background_all: bool,
    ) -> Self {
        Self {
            focus_tx,
            nudge_tx,
            shared: Arc::new(SyncSharedState::new()),
        }
    }

    pub fn set_focus(&self, target: Option<ConversationTarget>, thread_root_id: Option<String>) {
        self.shared.record_activity(Instant::now());
        let _ = self.focus_tx.send(FocusTarget {
            target,
            thread_root_id,
        });
    }

    pub fn request(&self, cmd: SyncCommand) {
        let _ = self.nudge_tx.send(cmd);
    }

    pub fn send(&self, cmd: SyncCommand) {
        self.request(cmd);
    }

    pub fn notify_activity(&self) {
        self.request(SyncCommand::NotifyUserActivity);
    }

    pub fn set_window_focus(&self, focused: bool) {
        self.request(SyncCommand::SetWindowFocus { focused });
    }

    pub fn reset_window_focus(&self) {
        self.shared.set_window_focus(WindowFocusState::Unknown);
    }
}

async fn run_storage<F, T>(storage: &Storage, f: F) -> Result<T>
where
    F: FnOnce(&Storage) -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    let st = storage.clone();
    tokio::task::spawn_blocking(move || f(&st))
        .await
        .map_err(|e| anyhow::anyhow!("Storage blocking task failed: {e}"))?
}

fn compute_messages_signature(messages: &[MessageItem]) -> u64 {
    let mut hasher = DefaultHasher::new();
    messages.len().hash(&mut hasher);
    for m in messages {
        m.msg_id.hash(&mut hasher);
        m.last_modified_at.hash(&mut hasher);
        m.deleted.hash(&mut hasher);
        m.reply_count.hash(&mut hasher);
        m.body_plain.hash(&mut hasher);
        m.subject.hash(&mut hasher);
        m.attachments.len().hash(&mut hasher);
        m.mentions.len().hash(&mut hasher);
        for mt in &m.mentions {
            mt.id.hash(&mut hasher);
            mt.user_id.hash(&mut hasher);
            mt.display_name.hash(&mut hasher);
        }
        m.reactions.len().hash(&mut hasher);
        for r in &m.reactions {
            r.reaction_type.hash(&mut hasher);
            r.count.hash(&mut hasher);
            r.me_reacted.hash(&mut hasher);
            r.users.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn filter_changed_messages_ref(
    messages: &[MessageItem],
    changed_ids: &[String],
) -> Vec<MessageItem> {
    if changed_ids.is_empty() {
        return Vec::new();
    }
    messages
        .iter()
        .filter(|m| changed_ids.iter().any(|id| id == &m.msg_id))
        .cloned()
        .collect()
}

fn filter_changed_messages(messages: Vec<MessageItem>, changed_ids: &[String]) -> Vec<MessageItem> {
    if changed_ids.is_empty() {
        return Vec::new();
    }
    messages
        .into_iter()
        .filter(|m| changed_ids.iter().any(|id| id == &m.msg_id))
        .collect()
}

async fn current_token_fingerprint(graph: &GraphClient) -> String {
    match graph.auth().current_tokens().await {
        Some(tokens) => {
            let mut hasher = Sha256::new();
            hasher.update(tokens.access_token.as_bytes());
            crate::hex_encode(hasher.finalize())
        }
        None => String::new(),
    }
}

/// Performs an initial bootstrap sync (chats + joined teams/channels) into SQLite.
pub async fn bootstrap_conversations(graph: &GraphClient, storage: &Storage) -> Result<()> {
    let (chats_res, teams_res) = tokio::join!(
        bootstrap_chats(graph, storage),
        graph.list_joined_teams_with_channels(),
    );
    chats_res?;
    let fetched = teams_res?;
    run_storage(storage, move |st| {
        st.upsert_joined_teams(&fetched)?;
        if let Some(error) = fetched.channel_errors.first() {
            anyhow::bail!(
                "Could not load channels for {}: {}",
                error.display_name,
                error.error
            );
        }
        Ok(())
    })
    .await
}

/// Caches the first page of chats and records the list cursor for the pages after it.
pub async fn bootstrap_chats(graph: &GraphClient, storage: &Storage) -> Result<()> {
    let page = graph.list_chats_page_detailed(50, None).await?;
    run_storage(storage, move |st| {
        st.upsert_conversations_with_null_topics(&page.chats, &page.explicit_null_topic_keys)?;
        save_initial_chats_list_cursor(st, page.next_link)
    })
    .await
}

#[cfg_attr(not(test), allow(dead_code))]
fn maybe_shrink_on_idle(idle_duration: Duration, was_idle: &mut bool, storage: &Storage) {
    if idle_duration >= Duration::from_secs(IDLE_THRESHOLD_SECS) {
        if !*was_idle {
            *was_idle = true;
            storage.shrink_memory();
        }
    } else {
        *was_idle = false;
    }
}

fn maybe_shrink_on_idle_async(idle_duration: Duration, was_idle: &mut bool, storage: &Storage) {
    if idle_duration >= Duration::from_secs(IDLE_THRESHOLD_SECS) {
        if !*was_idle {
            *was_idle = true;
            let st = storage.clone();
            tokio::task::spawn_blocking(move || st.shrink_memory());
        }
    } else {
        *was_idle = false;
    }
}

pub(crate) fn save_initial_history_cursor_if_absent(
    storage: &Storage,
    conv_key: &str,
    msgs: &[MessageItem],
    next_link: Option<String>,
) -> Result<()> {
    let scope = SyncCursor::history_scope(conv_key);
    if storage.get_sync_cursor(&scope)?.is_none() {
        let oldest_msg_ts = if next_link.is_none() {
            Some(SyncCursor::HISTORY_EOF.to_string())
        } else {
            msgs.iter()
                .map(|m| m.created_at.as_str())
                .min()
                .map(str::to_string)
        };
        storage.save_sync_cursor(&SyncCursor {
            scope_key: scope,
            delta_link: next_link,
            oldest_msg_ts,
            synced_at: chrono::Utc::now().to_rfc3339(),
        })?;
    }
    Ok(())
}

/// Records the chat-list cursor from a fresh page-1 `/me/chats` response.
///
/// A stored link to a later page is kept, so page 1 never rewinds pagination. A stored
/// `HISTORY_EOF` or a cleared (expired) link is replaced: page 1 shows what Graph has now,
/// and an EOF saved when the list was shorter would otherwise hide older chats for good.
fn save_initial_chats_list_cursor(storage: &Storage, next_link: Option<String>) -> Result<()> {
    let next_link = next_link
        .map(|link| link.trim().to_string())
        .filter(|link| !link.is_empty());
    let keep_existing = storage
        .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)?
        .is_some_and(|cursor| {
            cursor
                .delta_link
                .as_deref()
                .is_some_and(|link| !link.trim().is_empty())
        });
    if keep_existing {
        return Ok(());
    }
    let oldest_msg_ts = if next_link.is_none() {
        Some(SyncCursor::HISTORY_EOF.to_string())
    } else {
        None
    };
    storage.save_sync_cursor(&SyncCursor {
        scope_key: SyncCursor::CHATS_LIST_SCOPE.to_string(),
        delta_link: next_link,
        oldest_msg_ts,
        synced_at: chrono::Utc::now().to_rfc3339(),
    })
}

pub(crate) fn build_notification_candidate(
    conv_key: &str,
    conv_title: &str,
    messages: &[MessageItem],
) -> Option<NotificationCandidate> {
    let newest = messages.iter().filter(|m| !m.deleted).max_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then(a.msg_id.cmp(&b.msg_id))
    })?;
    if newest.is_me {
        return None;
    }
    let preview = newest
        .body_plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(NotificationCandidate {
        conv_key: conv_key.to_string(),
        conv_title: conv_title.to_string(),
        sender: newest.author_name.clone(),
        preview,
    })
}
