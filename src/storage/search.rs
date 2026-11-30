//! Hybrid FTS5 (`trigram` / `unicode61`) + `LIKE` message search backed by `bitefoundry-sqlite`.

use anyhow::Result;
use bitefoundry_sqlite::{
    build_contextual_snippet, build_fts5_query, escape_like, should_use_like_fallback, FtsTokenizer,
};
use rusqlite::{params, Connection, Row};

use crate::models::{ConversationKind, SearchHit};

pub fn search_messages(
    conn: &Connection,
    query: &str,
    conv_key_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    if !should_use_like_fallback(trimmed, FtsTokenizer::Trigram) {
        if let Some(fts_query) = build_fts5_query(trimmed) {
            if let Ok(hits) = run_fts_search(conn, &fts_query, trimmed, conv_key_filter, limit) {
                return Ok(hits);
            }
        }
    }

    run_like_search(conn, trimmed, conv_key_filter, limit)
}

fn run_fts_search(
    conn: &Connection,
    fts_query: &str,
    raw_query: &str,
    conv_key_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let hits = if let Some(conv_key) = conv_key_filter {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                m.conv_key,
                COALESCE(c.title, m.conv_key) AS conv_title,
                c.kind,
                m.msg_id,
                m.parent_msg_id,
                m.author_name,
                m.created_at,
                m.body_plain,
                m.subject
            FROM messages_fts f
            JOIN messages m ON m.rowid = f.rowid
            LEFT JOIN conversations c ON c.conv_key = m.conv_key
            WHERE messages_fts MATCH ?1
              AND m.deleted = 0
              AND m.conv_key = ?2
            ORDER BY m.created_at_sort DESC, m.msg_id DESC
            LIMIT ?3
            ",
        )?;
        let rows = stmt.query_map(params![fts_query, conv_key, limit as i64], |row| {
            map_search_hit_row(row, raw_query)
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                m.conv_key,
                COALESCE(c.title, m.conv_key) AS conv_title,
                c.kind,
                m.msg_id,
                m.parent_msg_id,
                m.author_name,
                m.created_at,
                m.body_plain,
                m.subject
            FROM messages_fts f
            JOIN messages m ON m.rowid = f.rowid
            LEFT JOIN conversations c ON c.conv_key = m.conv_key
            WHERE messages_fts MATCH ?1
              AND m.deleted = 0
            ORDER BY m.created_at_sort DESC, m.msg_id DESC
            LIMIT ?2
            ",
        )?;
        let rows = stmt.query_map(params![fts_query, limit as i64], |row| {
            map_search_hit_row(row, raw_query)
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    Ok(hits)
}

fn run_like_search(
    conn: &Connection,
    raw_query: &str,
    conv_key_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let mut sql = String::from(
        "SELECT
            m.conv_key,
            COALESCE(c.title, m.conv_key) AS conv_title,
            c.kind,
            m.msg_id,
            m.parent_msg_id,
            m.author_name,
            m.created_at,
            m.body_plain,
            m.subject
        FROM messages m
        LEFT JOIN conversations c ON c.conv_key = m.conv_key
        WHERE m.deleted = 0",
    );
    let mut bind_values: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(conv_key) = conv_key_filter {
        bind_values.push(rusqlite::types::Value::Text(conv_key.to_string()));
        sql.push_str(&format!(" AND m.conv_key = ?{}", bind_values.len()));
    }
    let query_lower = raw_query.to_lowercase();
    for token in query_lower.split_whitespace() {
        let pattern = format!("%{}%", escape_like(token));
        bind_values.push(rusqlite::types::Value::Text(pattern));
        let p = bind_values.len();
        sql.push_str(&format!(
            " AND (
                LOWER(m.body_plain) LIKE ?{p} ESCAPE '\\'
                OR LOWER(COALESCE(m.subject, '')) LIKE ?{p} ESCAPE '\\'
                OR LOWER(m.author_name) LIKE ?{p} ESCAPE '\\'
            )"
        ));
    }
    bind_values.push(rusqlite::types::Value::Integer(limit as i64));
    sql.push_str(&format!(
        " ORDER BY m.created_at_sort DESC, m.msg_id DESC LIMIT ?{}",
        bind_values.len()
    ));

    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(bind_values), |row| {
        map_search_hit_row(row, raw_query)
    })?;
    let hits = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(hits)
}

fn map_search_hit_row(row: &Row<'_>, raw_query: &str) -> rusqlite::Result<SearchHit> {
    let conv_key: String = row.get(0)?;
    let conv_title: String = row.get(1)?;
    let kind_opt: Option<String> = row.get(2)?;
    let kind = match kind_opt.as_deref() {
        Some(k) => ConversationKind::from_db_str(k),
        None if conv_key.starts_with("chan:") => ConversationKind::Channel,
        None => ConversationKind::Group,
    };
    let msg_id: String = row.get(3)?;
    let parent_msg_id: Option<String> = row.get(4)?;
    let author_name: String = row.get(5)?;
    let created_at: String = row.get(6)?;
    let body_plain: String = row.get(7)?;
    let subject: Option<String> = row.get(8)?;

    let clean_body = body_plain.trim();
    let source = match subject.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(subj) if !clean_body.is_empty() => format!("[{subj}] {clean_body}"),
        Some(subj) => format!("[{subj}]"),
        None if !clean_body.is_empty() => clean_body.to_string(),
        None => author_name.clone(),
    };
    let snippet = build_contextual_snippet(&source, raw_query, 120);

    Ok(SearchHit {
        conv_key,
        conv_title,
        kind,
        msg_id,
        parent_msg_id,
        author_name,
        created_at,
        snippet,
    })
}
