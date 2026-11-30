use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};

use crate::{
    cli::format::{clamp_limit, wrap_graph_permission_error},
    graph::GraphClient,
    models::{ConversationSummary, MessageItem, SyncCursor},
    storage::Storage,
};

pub(crate) struct ReadMessagesResult {
    pub messages: Vec<MessageItem>,
    pub has_more: bool,
    pub next_before: Option<String>,
}

/// Resolves `--before` (`TIMESTAMP_OR_MSG_ID`) into `(before_created_at, Option<before_msg_id>)`.
pub(crate) fn resolve_before_cursor(
    storage: &Storage,
    conv_key: &str,
    before_input: &str,
) -> Result<(String, Option<String>)> {
    let trimmed = before_input.trim();
    if trimmed.is_empty() {
        bail!("--before value is empty.");
    }

    if let Some(msg) = storage.get_message(conv_key, trimmed)? {
        return Ok((
            crate::storage::db::normalize_timestamp_sort_key(&msg.created_at),
            Some(msg.msg_id),
        ));
    }

    let ts = normalize_before_timestamp(trimmed)?;
    Ok((ts, None))
}

pub(in crate::cli) fn normalize_before_timestamp(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Nanos, true));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let dt = date
            .and_hms_opt(0, 0, 0)
            .context("Failed to construct midnight UTC timestamp")?
            .and_utc();
        return Ok(dt.to_rfc3339_opts(SecondsFormat::Nanos, true));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%d_%H:%M:%S",
        "%Y-%m-%d_%H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let local_dt = Local
                .from_local_datetime(&ndt)
                .single()
                .or_else(|| Local.from_local_datetime(&ndt).earliest())
                .context("Failed to convert local timestamp")?;
            return Ok(local_dt
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Nanos, true));
        }
    }
    bail!(
        "Invalid --before value: '{trimmed}' (expected ISO-8601 timestamp, YYYY-MM-DD, or cached message ID)"
    )
}

pub(in crate::cli) fn trim_older_window(
    mut rows: Vec<MessageItem>,
    limit: usize,
) -> (Vec<MessageItem>, bool) {
    if rows.len() > limit {
        let excess = rows.len() - limit;
        rows.drain(..excess);
        (rows, true)
    } else {
        (rows, false)
    }
}

pub(crate) fn hydrate_message_attachments(msg: &mut MessageItem) {
    if msg.deleted {
        return;
    }
    if let std::borrow::Cow::Owned(effective) = crate::parser::effective_attachments(msg) {
        msg.attachments = effective;
    }
}

pub(crate) fn hydrate_messages_attachments(messages: &mut [MessageItem]) {
    for msg in messages {
        hydrate_message_attachments(msg);
    }
}

pub(crate) fn hydrate_thread_attachments(thread: &mut crate::models::ThreadView) {
    hydrate_message_attachments(&mut thread.root);
    hydrate_messages_attachments(&mut thread.replies);
}

pub(crate) fn read_conversation_messages_offline(
    storage: &Storage,
    conv: &ConversationSummary,
    limit: usize,
    before: Option<&str>,
) -> Result<ReadMessagesResult> {
    let limit = clamp_limit(limit);
    let (mut messages, has_more) = match before {
        None => {
            let rows = storage.list_root_messages(&conv.conv_key, limit + 1, None)?;
            trim_older_window(rows, limit)
        }
        Some(raw_before) => {
            let (before_ts, before_id) =
                resolve_before_cursor(storage, &conv.conv_key, raw_before)?;
            let rows = storage.list_older_root_messages(
                &conv.conv_key,
                limit + 1,
                &before_ts,
                before_id.as_deref(),
            )?;
            trim_older_window(rows, limit)
        }
    };
    hydrate_messages_attachments(&mut messages);
    let next_before = messages.first().map(|m| m.msg_id.clone());
    Ok(ReadMessagesResult {
        messages,
        has_more,
        next_before,
    })
}

fn oldest_root_sort_key(messages: &[MessageItem]) -> Option<String> {
    messages
        .iter()
        .filter(|m| m.parent_msg_id.is_none())
        .map(|m| crate::storage::db::normalize_timestamp_sort_key(&m.created_at))
        .filter(|s| !s.is_empty())
        .min()
}

async fn read_latest_messages(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
    scope_key: &str,
    limit: usize,
) -> Result<ReadMessagesResult> {
    let (fetched, next_link) = match graph.list_messages_with_cursor(&conv.target, limit).await {
        Ok(res) => res,
        Err(err) => return Err(wrap_graph_permission_error(graph, err).await),
    };
    storage.upsert_messages(&fetched)?;
    let oldest_ts = if next_link.is_none() {
        Some(SyncCursor::HISTORY_EOF.to_string())
    } else {
        oldest_root_sort_key(&fetched)
    };
    if oldest_ts.is_some() {
        // A plain read only sees the newest page: it must not replace a cursor that
        // an earlier `--before` walk or the TUI already moved deeper (or to EOF).
        let _ = storage.save_history_cursor_if_deeper(&SyncCursor {
            scope_key: scope_key.to_string(),
            delta_link: next_link.clone(),
            oldest_msg_ts: oldest_ts,
            synced_at: Utc::now().to_rfc3339(),
        });
    }

    let rows = storage.list_root_messages(&conv.conv_key, limit + 1, None)?;
    let (mut messages, mut has_more) = trim_older_window(rows, limit);
    if messages.is_empty() {
        messages = fetched;
    }
    if !has_more {
        has_more = next_link.is_some()
            || storage
                .get_sync_cursor(scope_key)
                .ok()
                .flatten()
                .is_some_and(|c| !c.is_history_eof() && c.delta_link.is_some());
    }
    hydrate_messages_attachments(&mut messages);
    let next_before = messages.first().map(|m| m.msg_id.clone());
    Ok(ReadMessagesResult {
        messages,
        has_more,
        next_before,
    })
}

struct OlderHistoryFetch<'a> {
    conv: &'a ConversationSummary,
    scope_key: &'a str,
    before_ts: &'a str,
    before_id: Option<&'a str>,
    limit: usize,
}

async fn revalidate_older_window(
    storage: &Storage,
    graph: &GraphClient,
    req: &OlderHistoryFetch<'_>,
    cursor: Option<&SyncCursor>,
    cursor_is_eof: bool,
) -> Result<()> {
    // Online history revalidation: reconcile the requested older window against Graph
    // so edits/deletes/reactions in previously cached older pages are reflected.
    let (fetched, new_next_link) = match graph
        .fetch_older_messages(&req.conv.target, None, Some(req.before_ts), req.limit)
        .await
    {
        Ok(res) => res,
        Err(err) => return Err(wrap_graph_permission_error(graph, err).await),
    };
    if !fetched.is_empty() {
        storage.upsert_messages(&fetched)?;
    }
    if new_next_link.is_none() || !cursor_is_eof {
        let oldest_ts = if new_next_link.is_none() {
            Some(SyncCursor::HISTORY_EOF.to_string())
        } else {
            oldest_root_sort_key(&fetched).or_else(|| cursor.and_then(|c| c.oldest_msg_ts.clone()))
        };
        let _ = storage.save_sync_cursor(&SyncCursor {
            scope_key: req.scope_key.to_string(),
            delta_link: new_next_link,
            oldest_msg_ts: oldest_ts,
            synced_at: Utc::now().to_rfc3339(),
        });
    }
    Ok(())
}

async fn walk_older_history_pages(
    storage: &Storage,
    graph: &GraphClient,
    req: &OlderHistoryFetch<'_>,
    cursor: Option<&SyncCursor>,
) -> Result<()> {
    let cursor_connected = cursor.is_some_and(|c| {
        !c.is_history_eof()
            && c.delta_link.is_some()
            && c.oldest_msg_ts.as_deref().is_some_and(|ots| {
                let norm_ots = crate::storage::db::normalize_timestamp_sort_key(ots);
                !norm_ots.is_empty() && norm_ots.as_str() >= req.before_ts
            })
    });
    let mut next_cursor_link = if cursor_connected {
        cursor.and_then(|c| c.delta_link.clone())
    } else {
        None
    };
    let mut fetched_older_ids = std::collections::HashSet::new();

    loop {
        let prev_link = next_cursor_link.clone();
        let remaining = req.limit.saturating_sub(fetched_older_ids.len()).max(1);
        let (fetched, new_next_link) = match graph
            .fetch_older_messages(
                &req.conv.target,
                prev_link.as_deref(),
                Some(req.before_ts),
                remaining,
            )
            .await
        {
            Ok(res) => res,
            Err(err) => return Err(wrap_graph_permission_error(graph, err).await),
        };

        if !fetched.is_empty() {
            for m in &fetched {
                if m.parent_msg_id.is_none() {
                    let m_sort = crate::storage::db::normalize_timestamp_sort_key(&m.created_at);
                    let is_older = match req.before_id {
                        Some(bid) => (m_sort.as_str(), m.msg_id.as_str()) < (req.before_ts, bid),
                        None => m_sort.as_str() < req.before_ts,
                    };
                    if is_older {
                        fetched_older_ids.insert(m.msg_id.clone());
                    }
                }
            }
            storage.upsert_messages(&fetched)?;
        }
        let oldest_ts = if new_next_link.is_none() {
            Some(SyncCursor::HISTORY_EOF.to_string())
        } else {
            oldest_root_sort_key(&fetched)
        };
        if oldest_ts.is_some() {
            let _ = storage.save_sync_cursor(&SyncCursor {
                scope_key: req.scope_key.to_string(),
                delta_link: new_next_link.clone(),
                oldest_msg_ts: oldest_ts,
                synced_at: Utc::now().to_rfc3339(),
            });
        }

        next_cursor_link = new_next_link;
        if fetched_older_ids.len() >= req.limit
            || next_cursor_link.is_none()
            || (fetched.is_empty() && next_cursor_link == prev_link)
        {
            break;
        }
    }
    Ok(())
}

pub(crate) async fn read_conversation_messages(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
    limit: usize,
    before: Option<&str>,
    offline: bool,
    fetch_older: bool,
) -> Result<ReadMessagesResult> {
    let limit = clamp_limit(limit);
    if offline {
        return read_conversation_messages_offline(storage, conv, limit, before);
    }

    let scope_key = SyncCursor::history_scope(&conv.conv_key);
    let Some(raw_before) = before else {
        return read_latest_messages(storage, graph, conv, &scope_key, limit).await;
    };

    let (before_ts, before_id) = resolve_before_cursor(storage, &conv.conv_key, raw_before)?;
    if fetch_older {
        let cursor = storage.get_sync_cursor(&scope_key)?;
        let cursor_is_eof = cursor.as_ref().is_some_and(SyncCursor::is_history_eof);
        let local = storage.list_older_root_messages(
            &conv.conv_key,
            limit,
            &before_ts,
            before_id.as_deref(),
        )?;
        let req = OlderHistoryFetch {
            conv,
            scope_key: &scope_key,
            before_ts: &before_ts,
            before_id: before_id.as_deref(),
            limit,
        };
        if local.len() >= limit || cursor_is_eof {
            revalidate_older_window(storage, graph, &req, cursor.as_ref(), cursor_is_eof).await?;
        } else {
            walk_older_history_pages(storage, graph, &req, cursor.as_ref()).await?;
        }
    }

    let rows = storage.list_older_root_messages(
        &conv.conv_key,
        limit + 1,
        &before_ts,
        before_id.as_deref(),
    )?;
    let (mut messages, mut has_more) = trim_older_window(rows, limit);
    if !has_more {
        has_more = storage
            .get_sync_cursor(&scope_key)
            .ok()
            .flatten()
            .is_some_and(|c| !c.is_history_eof() && c.delta_link.is_some());
    }
    hydrate_messages_attachments(&mut messages);
    let next_before = messages.first().map(|m| m.msg_id.clone());
    Ok(ReadMessagesResult {
        messages,
        has_more,
        next_before,
    })
}
