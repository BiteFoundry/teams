//! Repository queries for sync cursors and atomic channel-delta application.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::models::{MessageItem, SyncCursor};

use super::conversations::increment_conversation_unread;
use super::message_upsert::{upsert_messages_in_transaction, UpsertMessagesOutcome};

pub fn get_sync_cursor(conn: &Connection, scope_key: &str) -> Result<Option<SyncCursor>> {
    let mut stmt = conn.prepare_cached(
        "SELECT scope_key, delta_link, oldest_msg_ts, synced_at FROM sync_cursors WHERE scope_key = ?1",
    )?;
    stmt.query_row(params![scope_key], |row| {
        Ok(SyncCursor {
            scope_key: row.get(0)?,
            delta_link: row.get(1)?,
            oldest_msg_ts: row.get(2)?,
            synced_at: row.get(3)?,
        })
    })
    .optional()
    .map_err(Into::into)
}

/// Deletes `scope_key`'s cursor if it still holds `delta_link`; returns whether it did.
pub fn delete_sync_cursor_with_link(
    conn: &Connection,
    scope_key: &str,
    delta_link: &str,
) -> Result<bool> {
    let mut stmt =
        conn.prepare_cached("DELETE FROM sync_cursors WHERE scope_key = ?1 AND delta_link = ?2")?;
    Ok(stmt.execute(params![scope_key, delta_link])? > 0)
}

pub fn save_sync_cursor(conn: &Connection, cursor: &SyncCursor) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "
        INSERT INTO sync_cursors (scope_key, delta_link, oldest_msg_ts, synced_at)
        VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(scope_key) DO UPDATE SET
            delta_link = excluded.delta_link,
            oldest_msg_ts = COALESCE(excluded.oldest_msg_ts, sync_cursors.oldest_msg_ts),
            synced_at = excluded.synced_at
        ",
    )?;
    stmt.execute(params![
        cursor.scope_key,
        cursor.delta_link,
        cursor.oldest_msg_ts,
        cursor.synced_at,
    ])?;
    Ok(())
}

/// Saves a history cursor unless the stored one is at least as deep:
/// - no stored cursor, or the new one is EOF: save;
/// - the stored cursor is EOF, or its oldest timestamp is not newer than the new one: keep it.
///
/// Timestamps are compared as sort keys, because writers store them raw or normalised.
pub(crate) fn save_history_cursor_if_deeper(
    conn: &mut Connection,
    cursor: &SyncCursor,
) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let keep_existing = match get_sync_cursor(&tx, &cursor.scope_key)? {
        None => false,
        Some(_) if cursor.is_history_eof() => false,
        Some(existing) if existing.is_history_eof() => true,
        Some(existing) => {
            let sort_key = |ts: &Option<String>| {
                ts.as_deref()
                    .map(crate::storage::db::normalize_timestamp_sort_key)
                    .filter(|key| !key.is_empty())
            };
            match (
                sort_key(&existing.oldest_msg_ts),
                sort_key(&cursor.oldest_msg_ts),
            ) {
                (Some(old), Some(new)) => old <= new,
                _ => false,
            }
        }
    };
    if !keep_existing {
        save_sync_cursor(&tx, cursor)?;
        tx.commit()?;
    }
    Ok(!keep_existing)
}

pub(crate) fn apply_channel_delta(
    conn: &mut Connection,
    expected: Option<&SyncCursor>,
    cursor: &SyncCursor,
    messages: &[MessageItem],
    eligible_unread: &HashSet<&str>,
) -> Result<Option<UpsertMessagesOutcome>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get_sync_cursor(&tx, &cursor.scope_key)?.as_ref() != expected {
        return Ok(None);
    }

    let mut outcome = UpsertMessagesOutcome::default();
    upsert_messages_in_transaction(&tx, messages, Some(&mut outcome))?;
    let unread = outcome
        .inserted_ids
        .iter()
        .filter(|id| eligible_unread.contains(id.as_str()))
        .count() as i32;
    if unread > 0 {
        increment_conversation_unread(&tx, &cursor.scope_key, unread)?;
    }
    save_sync_cursor(&tx, cursor)?;
    tx.commit()?;
    Ok(Some(outcome))
}
