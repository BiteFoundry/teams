//! Message read/list/mention queries and row mapping.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::models::{AttachmentInfo, MentionInfo, MessageItem, ReactionSummary};

use super::escape_like;

#[cfg(test)]
thread_local! {
    static TEST_MAPPED_MESSAGE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_mapped_message_rows() {
    TEST_MAPPED_MESSAGE_ROWS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn mapped_message_rows() -> usize {
    TEST_MAPPED_MESSAGE_ROWS.with(|c| c.get())
}

pub fn list_root_messages(
    conn: &Connection,
    conv_key: &str,
    limit: usize,
    before_created_at: Option<&str>,
) -> Result<Vec<MessageItem>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    if let Some(before) = before_created_at {
        return list_older_root_messages(conn, conv_key, limit, before, None);
    }

    let mut stmt = conn.prepare_cached(
        "
        SELECT
            msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
            subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
            importance, message_type, body_html, body_plain, attachments_json, mentions_json,
            reactions_json, reply_count, web_url, etag
        FROM messages
        WHERE conv_key = ?1 AND parent_msg_id IS NULL
        ORDER BY created_at_sort DESC, msg_id DESC
        LIMIT ?2
        ",
    )?;
    let rows = stmt.query_map(params![conv_key, limit as i64], map_message_row)?;
    let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    out.reverse();
    Ok(out)
}

/// Lists root messages from `(from_created_at, from_msg_id)` on (inclusive), oldest first.
pub fn list_root_messages_from(
    conn: &Connection,
    conv_key: &str,
    from_created_at: &str,
    from_msg_id: &str,
    limit: usize,
) -> Result<Vec<MessageItem>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let from_sort = crate::storage::db::normalize_timestamp_sort_key(from_created_at);
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
            subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
            importance, message_type, body_html, body_plain, attachments_json, mentions_json,
            reactions_json, reply_count, web_url, etag
        FROM messages
        WHERE parent_msg_id IS NULL
          AND conv_key = ?1
          AND (created_at_sort, msg_id) >= (?2, ?3)
        ORDER BY created_at_sort ASC, msg_id ASC
        LIMIT ?4
        ",
    )?;
    let rows = stmt.query_map(
        params![conv_key, from_sort, from_msg_id, limit as i64],
        map_message_row,
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Lists older root messages strictly preceding `(before_created_at, before_msg_id)` in chronological order (oldest first).
pub fn list_older_root_messages(
    conn: &Connection,
    conv_key: &str,
    limit: usize,
    before_created_at: &str,
    before_msg_id: Option<&str>,
) -> Result<Vec<MessageItem>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let before_sort = crate::storage::db::normalize_timestamp_sort_key(before_created_at);
    let mut out = if let Some(b_id) = before_msg_id {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
                subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
                importance, message_type, body_html, body_plain, attachments_json, mentions_json,
                reactions_json, reply_count, web_url, etag
            FROM messages
            WHERE parent_msg_id IS NULL
              AND conv_key = ?1
              AND (created_at_sort, msg_id) < (?2, ?3)
            ORDER BY created_at_sort DESC, msg_id DESC
            LIMIT ?4
            ",
        )?;
        let rows = stmt.query_map(
            params![conv_key, before_sort, b_id, limit as i64],
            map_message_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
                subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
                importance, message_type, body_html, body_plain, attachments_json, mentions_json,
                reactions_json, reply_count, web_url, etag
            FROM messages
            WHERE parent_msg_id IS NULL
              AND conv_key = ?1
              AND created_at_sort < ?2
            ORDER BY created_at_sort DESC, msg_id DESC
            LIMIT ?3
            ",
        )?;
        let rows = stmt.query_map(
            params![conv_key, before_sort, limit as i64],
            map_message_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    out.reverse();
    Ok(out)
}

pub fn list_thread_replies(
    conn: &Connection,
    conv_key: &str,
    root_msg_id: &str,
    limit: usize,
) -> Result<Vec<MessageItem>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
            subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
            importance, message_type, body_html, body_plain, attachments_json, mentions_json,
            reactions_json, reply_count, web_url, etag
        FROM messages
        WHERE conv_key = ?1 AND parent_msg_id = ?2
        ORDER BY created_at_sort DESC, msg_id DESC
        LIMIT ?3
        ",
    )?;
    let rows = stmt.query_map(
        params![conv_key, root_msg_id, limit as i64],
        map_message_row,
    )?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    out.reverse();
    Ok(out)
}

pub fn get_message(conn: &Connection, conv_key: &str, msg_id: &str) -> Result<Option<MessageItem>> {
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
            subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
            importance, message_type, body_html, body_plain, attachments_json, mentions_json,
            reactions_json, reply_count, web_url, etag
        FROM messages
        WHERE conv_key = ?1 AND msg_id = ?2
        ",
    )?;
    stmt.query_row(params![conv_key, msg_id], map_message_row)
        .optional()
        .map_err(Into::into)
}

pub fn get_messages_by_ids(
    conn: &Connection,
    conv_key: &str,
    msg_ids: &[String],
) -> Result<Vec<MessageItem>> {
    let mut seen = HashSet::with_capacity(msg_ids.len());
    let mut out = Vec::with_capacity(msg_ids.len());
    for msg_id in msg_ids {
        if !seen.insert(msg_id.as_str()) {
            continue;
        }
        if let Some(msg) = get_message(conn, conv_key, msg_id)? {
            out.push(msg);
        }
    }
    Ok(out)
}

pub fn list_mentions_for_user(
    conn: &Connection,
    my_user_id: &str,
    limit: usize,
) -> Result<Vec<MessageItem>> {
    if my_user_id.trim().is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let pattern = format!("%{}%", escape_like(my_user_id));
    let sql_limit = i64::try_from(limit.saturating_mul(4)).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
            subject, author_id, author_name, is_me, created_at, last_modified_at, deleted,
            importance, message_type, body_html, body_plain, attachments_json, mentions_json,
            reactions_json, reply_count, web_url, etag
        FROM messages
        WHERE deleted = 0
          AND has_mentions = 1
          AND mentions_json LIKE ?1 ESCAPE '\\'
        ORDER BY created_at_sort DESC, msg_id DESC
        LIMIT ?2
        ",
    )?;
    let rows = stmt.query_map(params![pattern, sql_limit], map_message_row)?;
    let mut out = Vec::new();
    for row in rows {
        let msg = row?;
        if msg.mentions.iter().any(|m| m.user_id == my_user_id) {
            out.push(msg);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

fn map_message_row(row: &Row<'_>) -> rusqlite::Result<MessageItem> {
    #[cfg(test)]
    TEST_MAPPED_MESSAGE_ROWS.with(|c| c.set(c.get() + 1));

    let is_me_int: i32 = row.get(10)?;
    let deleted_int: i32 = row.get(13)?;
    let attachments_json: String = row.get(18)?;
    let mentions_json: String = row.get(19)?;
    let reactions_json: String = row.get(20)?;
    let reply_count_i64: i64 = row.get(21)?;

    let attachments: Vec<AttachmentInfo> =
        serde_json::from_str(&attachments_json).unwrap_or_default();
    let mentions: Vec<MentionInfo> = serde_json::from_str(&mentions_json).unwrap_or_default();
    let reactions: Vec<ReactionSummary> = serde_json::from_str(&reactions_json).unwrap_or_default();

    Ok(MessageItem {
        msg_key: row.get(0)?,
        conv_key: row.get(1)?,
        msg_id: row.get(2)?,
        parent_msg_id: row.get(3)?,
        reply_to_id: row.get(4)?,
        reply_to_author: row.get(5)?,
        reply_to_preview: row.get(6)?,
        subject: row.get(7)?,
        author_id: row.get(8)?,
        author_name: row.get(9)?,
        is_me: is_me_int != 0,
        created_at: row.get(11)?,
        last_modified_at: row.get(12)?,
        deleted: deleted_int != 0,
        importance: row.get(14)?,
        message_type: row.get(15)?,
        body_html: row.get(16)?,
        body_plain: row.get(17)?,
        attachments,
        mentions,
        reactions,
        reply_count: reply_count_i64.max(0) as usize,
        web_url: row.get(22)?,
        etag: row.get(23)?,
    })
}
