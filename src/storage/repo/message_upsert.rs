//! Message batch upsert, FTS5 synchronization, reply-count updates, and preview generation.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Statement, Transaction};

use crate::models::MessageItem;

const CHECK_EXISTING_MSG_SQL: &str = "
    SELECT
        last_modified_at, deleted, reply_count, reactions_json, body_plain, author_name, subject,
        attachments_json, mentions_json, body_html = ?2, parent_msg_id, etag
    FROM messages
    WHERE msg_key = ?1
";

const UPSERT_MESSAGE_SQL: &str = "
    INSERT INTO messages (
        msg_key, conv_key, msg_id, parent_msg_id, reply_to_id, reply_to_author, reply_to_preview,
        subject, author_id, author_name, is_me, created_at, created_at_sort, last_modified_at, deleted,
        importance, message_type, body_html, body_plain, attachments_json, mentions_json,
        reactions_json, reply_count, web_url, has_mentions, etag
    ) VALUES (
        ?1, ?2, ?3, ?4, ?5, ?6, ?7,
        ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
        ?16, ?17, ?18, ?19, ?20, ?21,
        ?22, ?23, ?24, ?25, ?26
    )
    ON CONFLICT(msg_key) DO UPDATE SET
        parent_msg_id = COALESCE(excluded.parent_msg_id, messages.parent_msg_id),
        reply_to_id = excluded.reply_to_id,
        reply_to_author = excluded.reply_to_author,
        reply_to_preview = excluded.reply_to_preview,
        subject = excluded.subject,
        author_id = COALESCE(excluded.author_id, messages.author_id),
        author_name = CASE
            WHEN excluded.deleted = 1 AND excluded.author_name = 'Unknown' THEN messages.author_name
            ELSE excluded.author_name
        END,
        is_me = CASE
            WHEN excluded.deleted = 1 AND excluded.author_id IS NULL THEN messages.is_me
            ELSE excluded.is_me
        END,
        created_at = CASE
            WHEN excluded.created_at = '' THEN messages.created_at
            ELSE excluded.created_at
        END,
        created_at_sort = CASE
            WHEN excluded.created_at = '' THEN messages.created_at_sort
            ELSE excluded.created_at_sort
        END,
        last_modified_at = COALESCE(excluded.last_modified_at, messages.last_modified_at),
        deleted = excluded.deleted,
        importance = excluded.importance,
        message_type = excluded.message_type,
        body_html = excluded.body_html,
        body_plain = excluded.body_plain,
        attachments_json = excluded.attachments_json,
        mentions_json = excluded.mentions_json,
        has_mentions = excluded.has_mentions,
        reactions_json = excluded.reactions_json,
        reply_count = MAX(messages.reply_count, excluded.reply_count),
        web_url = COALESCE(excluded.web_url, messages.web_url),
        etag = COALESCE(excluded.etag, messages.etag)
    RETURNING rowid
";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UpsertMessagesOutcome {
    pub changed_ids: Vec<String>,
    pub inserted_ids: Vec<String>,
    pub preview_updated_convs: Vec<String>,
}

struct ExistingMessageRow {
    last_modified_at: Option<String>,
    deleted: i32,
    reply_count: i64,
    reactions_json: String,
    body_plain: String,
    author_name: String,
    subject: Option<String>,
    attachments_json: String,
    mentions_json: String,
    body_html_same: bool,
    parent_msg_id: Option<String>,
    etag: Option<String>,
}

enum ExistingDiff {
    Unchanged,
    Changed {
        fts_unchanged: bool,
        reactions_json: Cow<'static, str>,
        attachments_json: Cow<'static, str>,
        mentions_json: Cow<'static, str>,
    },
}

struct MessageUpsertBatchState<'a> {
    changed_count: usize,
    touched_threads: HashSet<(String, String)>,
    newest_by_conv: HashMap<String, &'a MessageItem>,
    empty_ts_tombstones: Vec<(String, String)>,
}

fn serialize_json_slice<T: serde::Serialize>(items: &[T]) -> Result<Cow<'static, str>> {
    if items.is_empty() {
        Ok(Cow::Borrowed("[]"))
    } else {
        Ok(Cow::Owned(serde_json::to_string(items)?))
    }
}

pub fn upsert_messages(conn: &mut Connection, messages: &[MessageItem]) -> Result<usize> {
    upsert_messages_inner(conn, messages, None)
}

pub fn upsert_messages_returning_changed_ids(
    conn: &mut Connection,
    messages: &[MessageItem],
) -> Result<Vec<String>> {
    let mut outcome = UpsertMessagesOutcome::default();
    upsert_messages_inner(conn, messages, Some(&mut outcome))?;
    Ok(outcome.changed_ids)
}

pub fn upsert_messages_detailed(
    conn: &mut Connection,
    messages: &[MessageItem],
) -> Result<UpsertMessagesOutcome> {
    let mut outcome = UpsertMessagesOutcome::default();
    upsert_messages_inner(conn, messages, Some(&mut outcome))?;
    Ok(outcome)
}

pub(crate) fn upsert_message_batches_detailed(
    conn: &mut Connection,
    batches: &[Vec<MessageItem>],
) -> Result<Vec<UpsertMessagesOutcome>> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.transaction()?;
    let mut outcomes = Vec::with_capacity(batches.len());
    for batch in batches {
        let mut outcome = UpsertMessagesOutcome::default();
        upsert_messages_in_transaction(&tx, batch, Some(&mut outcome))?;
        outcomes.push(outcome);
    }
    tx.commit()?;
    Ok(outcomes)
}

fn upsert_messages_inner(
    conn: &mut Connection,
    messages: &[MessageItem],
    outcome: Option<&mut UpsertMessagesOutcome>,
) -> Result<usize> {
    if messages.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction()?;
    let changed_count = upsert_messages_in_transaction(&tx, messages, outcome)?;
    tx.commit()?;
    Ok(changed_count)
}

fn fetch_existing_message(
    check_stmt: &mut Statement<'_>,
    msg_key: &str,
    body_html: &str,
) -> rusqlite::Result<Option<ExistingMessageRow>> {
    check_stmt
        .query_row(params![msg_key, body_html], |row| {
            Ok(ExistingMessageRow {
                last_modified_at: row.get(0)?,
                deleted: row.get(1)?,
                reply_count: row.get(2)?,
                reactions_json: row.get(3)?,
                body_plain: row.get(4)?,
                author_name: row.get(5)?,
                subject: row.get(6)?,
                attachments_json: row.get(7)?,
                mentions_json: row.get(8)?,
                body_html_same: row.get(9)?,
                parent_msg_id: row.get(10)?,
                etag: row.get(11)?,
            })
        })
        .optional()
}

fn diff_existing_message(
    msg: &MessageItem,
    existing: Option<&ExistingMessageRow>,
    deleted_int: i32,
    reply_count_i64: i64,
) -> Result<ExistingDiff> {
    let mut reactions_json_opt: Option<Cow<'static, str>> = None;
    let mut attachments_json_opt: Option<Cow<'static, str>> = None;
    let mut mentions_json_opt: Option<Cow<'static, str>> = None;

    let fts_unchanged = if let Some(ex) = existing {
        let effective_author_same =
            (msg.deleted && msg.author_name == "Unknown") || ex.author_name == msg.author_name;
        let scalars_unchanged = (ex.last_modified_at == msg.last_modified_at
            || (msg.deleted && msg.last_modified_at.is_none()))
            && ex.deleted == deleted_int
            && reply_count_i64 <= ex.reply_count
            && ex.body_plain == msg.body_plain
            && ex.body_html_same
            && effective_author_same
            && ex.subject == msg.subject
            && (msg.etag.is_none() || ex.etag == msg.etag);
        if scalars_unchanged {
            let rj = serialize_json_slice(&msg.reactions)?;
            let r_same = ex.reactions_json == rj.as_ref();
            reactions_json_opt = Some(rj);
            if r_same {
                let aj = serialize_json_slice(&msg.attachments)?;
                let a_same = ex.attachments_json == aj.as_ref();
                attachments_json_opt = Some(aj);
                if a_same {
                    let mj = serialize_json_slice(&msg.mentions)?;
                    let m_same = ex.mentions_json == mj.as_ref();
                    mentions_json_opt = Some(mj);
                    if m_same {
                        return Ok(ExistingDiff::Unchanged);
                    }
                }
            }
        }
        ex.deleted == deleted_int
            && effective_author_same
            && ex.body_plain == msg.body_plain
            && ex.subject == msg.subject
    } else {
        false
    };

    let reactions_json = match reactions_json_opt {
        Some(v) => v,
        None => serialize_json_slice(&msg.reactions)?,
    };
    let attachments_json = match attachments_json_opt {
        Some(v) => v,
        None => serialize_json_slice(&msg.attachments)?,
    };
    let mentions_json = match mentions_json_opt {
        Some(v) => v,
        None => serialize_json_slice(&msg.mentions)?,
    };

    Ok(ExistingDiff::Changed {
        fts_unchanged,
        reactions_json,
        attachments_json,
        mentions_json,
    })
}

fn upsert_message_rows<'a>(
    tx: &Transaction<'_>,
    messages: &'a [MessageItem],
    outcome: &mut Option<&mut UpsertMessagesOutcome>,
) -> Result<MessageUpsertBatchState<'a>> {
    let mut state = MessageUpsertBatchState {
        changed_count: 0,
        touched_threads: HashSet::new(),
        newest_by_conv: HashMap::new(),
        empty_ts_tombstones: Vec::new(),
    };

    let mut check_stmt = tx.prepare_cached(CHECK_EXISTING_MSG_SQL)?;
    let mut msg_stmt = tx.prepare_cached(UPSERT_MESSAGE_SQL)?;
    let mut fts_del_stmt = tx.prepare_cached("DELETE FROM messages_fts WHERE rowid = ?1")?;
    let mut fts_ins_stmt = tx.prepare_cached(
        "
        INSERT INTO messages_fts (rowid, msg_key, conv_key, author_name, body_plain, subject)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ",
    )?;

    for msg in messages {
        let msg_key: Cow<'_, str> = if msg.msg_key.is_empty() {
            Cow::Owned(MessageItem::make_msg_key(&msg.conv_key, &msg.msg_id))
        } else {
            Cow::Borrowed(msg.msg_key.as_str())
        };
        let deleted_int = if msg.deleted { 1i32 } else { 0i32 };
        let reply_count_i64 = msg.reply_count as i64;
        let existing = fetch_existing_message(&mut check_stmt, msg_key.as_ref(), &msg.body_html)?;

        let ExistingDiff::Changed {
            fts_unchanged,
            reactions_json,
            attachments_json,
            mentions_json,
        } = diff_existing_message(msg, existing.as_ref(), deleted_int, reply_count_i64)?
        else {
            continue;
        };

        let has_mentions_int = i32::from(!msg.mentions.is_empty());
        let created_at_sort = crate::storage::db::normalize_timestamp_sort_key(&msg.created_at);

        let msg_rowid: i64 = msg_stmt.query_row(
            params![
                msg_key.as_ref(),
                msg.conv_key,
                msg.msg_id,
                msg.parent_msg_id,
                msg.reply_to_id,
                msg.reply_to_author,
                msg.reply_to_preview,
                msg.subject,
                msg.author_id,
                msg.author_name,
                if msg.is_me { 1i32 } else { 0i32 },
                msg.created_at,
                created_at_sort,
                msg.last_modified_at,
                deleted_int,
                msg.importance,
                msg.message_type,
                msg.body_html,
                msg.body_plain,
                attachments_json.as_ref(),
                mentions_json.as_ref(),
                reactions_json.as_ref(),
                reply_count_i64,
                msg.web_url,
                has_mentions_int,
                msg.etag,
            ],
            |row| row.get(0),
        )?;

        state.changed_count += 1;
        if let Some(out) = outcome.as_deref_mut() {
            if !out.changed_ids.iter().any(|id| id == &msg.msg_id) {
                out.changed_ids.push(msg.msg_id.clone());
            }
            if existing.is_none() && !out.inserted_ids.iter().any(|id| id == &msg.msg_id) {
                out.inserted_ids.push(msg.msg_id.clone());
            }
        }

        if !fts_unchanged {
            if existing.is_some() {
                fts_del_stmt.execute(params![msg_rowid])?;
            }
            if !msg.deleted {
                fts_ins_stmt.execute(params![
                    msg_rowid,
                    msg_key.as_ref(),
                    msg.conv_key,
                    msg.author_name,
                    msg.body_plain,
                    msg.subject.as_deref().unwrap_or(""),
                ])?;
            }
        }

        if msg.deleted && msg.created_at.is_empty() {
            state
                .empty_ts_tombstones
                .push((msg.conv_key.clone(), msg.msg_id.clone()));
        } else {
            state
                .newest_by_conv
                .entry(msg.conv_key.clone())
                .and_modify(|existing_newest| {
                    let existing_sort = crate::storage::db::normalize_timestamp_sort_key(
                        &existing_newest.created_at,
                    );
                    if created_at_sort > existing_sort
                        || (created_at_sort == existing_sort && msg.msg_id > existing_newest.msg_id)
                    {
                        *existing_newest = msg;
                    }
                })
                .or_insert(msg);
        }

        // A sparse delta tombstone can omit the already-stored parent ID.
        if let Some(root_id) = msg
            .parent_msg_id
            .as_ref()
            .or_else(|| existing.as_ref().and_then(|ex| ex.parent_msg_id.as_ref()))
        {
            state
                .touched_threads
                .insert((msg.conv_key.clone(), root_id.clone()));
        }
    }

    Ok(state)
}

fn refresh_touched_thread_reply_counts(
    tx: &Transaction<'_>,
    touched_threads: HashSet<(String, String)>,
) -> Result<()> {
    if touched_threads.is_empty() {
        return Ok(());
    }
    let mut reply_count_stmt = tx.prepare_cached(
        "
        UPDATE messages
        SET reply_count = CASE
            WHEN (SELECT COUNT(*) FROM messages WHERE conv_key = ?1 AND parent_msg_id = ?2 AND deleted = 0) > 0
                 OR EXISTS(SELECT 1 FROM messages WHERE conv_key = ?1 AND parent_msg_id = ?2)
            THEN (SELECT COUNT(*) FROM messages WHERE conv_key = ?1 AND parent_msg_id = ?2 AND deleted = 0)
            ELSE reply_count
        END
        WHERE msg_key = ?3
        ",
    )?;
    for (conv_key, root_id) in touched_threads {
        let parent_msg_key = MessageItem::make_msg_key(&conv_key, &root_id);
        reply_count_stmt.execute(params![conv_key, root_id, parent_msg_key])?;
    }
    Ok(())
}

fn update_conversation_previews(
    tx: &Transaction<'_>,
    newest_by_conv: HashMap<String, &MessageItem>,
    outcome: &mut Option<&mut UpsertMessagesOutcome>,
) -> Result<()> {
    if newest_by_conv.is_empty() {
        return Ok(());
    }
    let mut conv_update_stmt = tx.prepare_cached(
        "
        UPDATE conversations
        SET
            last_msg_id = ?1,
            last_msg_author = CASE
                WHEN ?6 = 1 AND ?2 = 'Unknown' THEN last_msg_author
                ELSE ?2
            END,
            last_msg_preview = ?3,
            last_updated_at = CASE
                WHEN ?4 != '' AND (last_updated_at IS NULL OR last_updated_at < ?4) THEN ?4
                ELSE last_updated_at
            END
        WHERE conv_key = ?5
          AND (
              (
                  last_msg_id = ?1
                  AND (
                      last_msg_preview IS NOT ?3
                      OR (
                          CASE
                              WHEN ?6 = 1 AND ?2 = 'Unknown' THEN last_msg_author
                              ELSE ?2
                          END
                      ) IS NOT last_msg_author
                  )
              )
              OR (
                  ?4 != ''
                  AND (last_updated_at IS NULL OR last_updated_at < ?4)
              )
          )
        ",
    )?;
    for (conv_key, msg) in newest_by_conv {
        let preview = build_message_preview(msg);
        let rows = conv_update_stmt.execute(params![
            msg.msg_id,
            msg.author_name,
            preview,
            msg.created_at,
            conv_key,
            if msg.deleted { 1i32 } else { 0i32 },
        ])?;
        if rows > 0 {
            if let Some(out) = outcome.as_deref_mut() {
                if !out.preview_updated_convs.iter().any(|c| c == &conv_key) {
                    out.preview_updated_convs.push(conv_key);
                }
            }
        }
    }
    Ok(())
}

fn apply_empty_ts_tombstone_previews(
    tx: &Transaction<'_>,
    empty_ts_tombstones: Vec<(String, String)>,
    outcome: &mut Option<&mut UpsertMessagesOutcome>,
) -> Result<()> {
    if empty_ts_tombstones.is_empty() {
        return Ok(());
    }
    let mut tombstone_stmt = tx.prepare_cached(
        "
        UPDATE conversations
        SET last_msg_preview = '(deleted message)'
        WHERE conv_key = ?1 AND last_msg_id = ?2
        ",
    )?;
    for (conv_key, msg_id) in empty_ts_tombstones {
        let rows = tombstone_stmt.execute(params![conv_key, msg_id])?;
        if rows > 0 {
            if let Some(out) = outcome.as_deref_mut() {
                if !out.preview_updated_convs.iter().any(|c| c == &conv_key) {
                    out.preview_updated_convs.push(conv_key);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn upsert_messages_in_transaction(
    tx: &Transaction<'_>,
    messages: &[MessageItem],
    mut outcome: Option<&mut UpsertMessagesOutcome>,
) -> Result<usize> {
    if messages.is_empty() {
        return Ok(0);
    }
    let state = upsert_message_rows(tx, messages, &mut outcome)?;
    refresh_touched_thread_reply_counts(tx, state.touched_threads)?;
    update_conversation_previews(tx, state.newest_by_conv, &mut outcome)?;
    apply_empty_ts_tombstone_previews(tx, state.empty_ts_tombstones, &mut outcome)?;
    Ok(state.changed_count)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(text.len()));
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            while out.chars().count() >= max_chars {
                out.pop();
            }
            out.push('…');
            return out;
        }
        out.push(ch);
    }
    out
}

fn build_message_preview(msg: &MessageItem) -> String {
    if msg.deleted {
        return "(deleted message)".to_string();
    }
    const MAX_CHARS: usize = 120;
    let mut single_line = String::with_capacity(MAX_CHARS.min(msg.body_plain.len()));
    let mut char_count = 0usize;
    let mut truncated = false;

    for word in msg.body_plain.split_whitespace() {
        if char_count > 0 {
            if char_count >= MAX_CHARS - 1 {
                truncated = true;
                break;
            }
            single_line.push(' ');
            char_count += 1;
        }
        for ch in word.chars() {
            if char_count >= MAX_CHARS {
                truncated = true;
                break;
            }
            single_line.push(ch);
            char_count += 1;
        }
        if truncated {
            break;
        }
    }

    if truncated {
        while single_line.chars().count() >= MAX_CHARS {
            single_line.pop();
        }
        single_line.push('…');
        return single_line;
    }
    if !single_line.is_empty() {
        return single_line;
    }

    if let Some(subj) = msg
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        truncate_chars(subj, MAX_CHARS)
    } else if let Some(att) = msg.attachments.iter().find(|a| !a.is_message_reference()) {
        let label = format!(
            "[Attachment: {}]",
            att.name.as_deref().unwrap_or(att.id.as_str())
        );
        truncate_chars(&label, MAX_CHARS)
    } else {
        String::new()
    }
}
