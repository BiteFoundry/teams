//! Thread read queries and verified reply-window caching.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::models::{ThreadCoverage, ThreadView};

use super::message_upsert::upsert_messages_in_transaction;
use super::messages::{get_message, get_messages_by_ids, list_thread_replies};

pub fn get_thread(
    conn: &Connection,
    conv_key: &str,
    root_msg_id: &str,
    limit: usize,
) -> Result<Option<ThreadView>> {
    let Some(root) = get_message(conn, conv_key, root_msg_id)? else {
        return Ok(None);
    };
    let replies = list_thread_replies(conn, conv_key, root_msg_id, limit)?;
    Ok(Some(ThreadView {
        conv_key: conv_key.to_string(),
        root,
        replies,
    }))
}

pub(crate) fn save_fetched_thread(
    conn: &mut Connection,
    thread: &ThreadView,
    complete: bool,
) -> Result<()> {
    let messages: Vec<_> = std::iter::once(&thread.root)
        .chain(&thread.replies)
        .cloned()
        .collect();
    let reply_ids: Vec<_> = thread.replies.iter().map(|reply| &reply.msg_id).collect();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    upsert_messages_in_transaction(&tx, &messages, None)?;
    tx.execute(
        "INSERT INTO thread_reply_windows (conv_key, root_msg_id, reply_ids_json, complete)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(conv_key, root_msg_id) DO UPDATE SET
             reply_ids_json = excluded.reply_ids_json, complete = excluded.complete",
        params![
            thread.conv_key,
            thread.root.msg_id,
            serde_json::to_string(&reply_ids)?,
            complete
        ],
    )?;
    tx.commit()?;
    Ok(())
}

/// Extends a complete reply window with the replies sync cached for the same root afterwards.
///
/// The window is a full snapshot, so it stays authoritative for everything up to its newest
/// reply: a cached row that sorts before it and is not in the window did not exist on the
/// server at snapshot time and stays out. Only replies created after the newest window reply
/// are appended. An empty window has no such anchor and is returned as it is. Returns the ids
/// (oldest first) and how many of them are not deleted, or `None` when a window id has no
/// cached row (the cache cannot answer; the caller reads online).
fn merge_thread_window_with_cache(
    conn: &Connection,
    conv_key: &str,
    root_msg_id: &str,
    window_ids: &[String],
) -> Result<Option<(Vec<String>, usize)>> {
    let mut live = 0usize;
    let mut anchor: Option<(String, String)> = None;
    {
        let mut by_id_stmt = conn.prepare_cached(
            "SELECT created_at_sort, deleted FROM messages WHERE conv_key = ?1 AND msg_id = ?2",
        )?;
        for id in window_ids {
            let row: Option<(String, bool)> = by_id_stmt
                .query_row(params![conv_key, id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            let Some((sort, deleted)) = row else {
                return Ok(None);
            };
            live += usize::from(!deleted);
            let key = (sort, id.clone());
            if anchor.as_ref().is_none_or(|newest| key > *newest) {
                anchor = Some(key);
            }
        }
    }
    let mut merged = window_ids.to_vec();
    let Some(anchor) = anchor else {
        return Ok(Some((merged, live)));
    };

    let mut newer: Vec<(String, String, bool)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT created_at_sort, msg_id, deleted FROM messages
             WHERE conv_key = ?1 AND parent_msg_id = ?2
               AND (created_at_sort > ?3 OR (created_at_sort = ?3 AND msg_id > ?4))",
        )?;
        let mapped = stmt.query_map(params![conv_key, root_msg_id, anchor.0, anchor.1], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    newer.sort();
    for (_, id, deleted) in newer {
        if !window_ids.contains(&id) {
            live += usize::from(!deleted);
            merged.push(id);
        }
    }
    Ok(Some((merged, live)))
}

pub(crate) fn get_fetched_thread(
    conn: &Connection,
    conv_key: &str,
    root_msg_id: &str,
    limit: usize,
) -> Result<Option<(ThreadView, ThreadCoverage)>> {
    let tx = conn.unchecked_transaction()?;
    let window: Option<(String, bool)> = tx
        .query_row(
            "SELECT reply_ids_json, complete FROM thread_reply_windows
             WHERE conv_key = ?1 AND root_msg_id = ?2",
            params![conv_key, root_msg_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((reply_ids_json, complete)) = window else {
        return Ok(None);
    };
    let mut ids: Vec<String> = serde_json::from_str(&reply_ids_json)?;
    if !complete && ids.len() < limit {
        return Ok(None);
    }
    let Some(mut root) = get_message(&tx, conv_key, root_msg_id)? else {
        return Ok(None);
    };
    if complete {
        // The window is a snapshot from the last online read. Sync keeps writing replies and
        // tombstones for the same root afterwards, so reconcile with the rows cached now.
        let Some((merged, live)) =
            merge_thread_window_with_cache(&tx, conv_key, root_msg_id, &ids)?
        else {
            return Ok(None);
        };
        ids = merged;
        root.reply_count = live;
    }
    let requested_ids = &ids[ids.len().saturating_sub(limit)..];
    let replies = get_messages_by_ids(&tx, conv_key, requested_ids)?;
    if replies.len() != requested_ids.len() {
        return Ok(None);
    }
    tx.commit()?;
    let coverage = if complete {
        ThreadCoverage {
            has_more: ids.len() > limit,
            reply_total: Some(ids.len()),
        }
    } else {
        ThreadCoverage {
            has_more: true,
            reply_total: None,
        }
    };
    Ok(Some((
        ThreadView {
            conv_key: conv_key.to_string(),
            root,
            replies,
        },
        coverage,
    )))
}
