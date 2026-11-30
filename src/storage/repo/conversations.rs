//! Repository CRUD queries for conversations, teams, read/unread state, and pins.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};

use crate::models::{
    ChannelSummary, ConversationKind, ConversationSummary, ConversationTarget, TeamSummary,
};

pub fn upsert_conversations(conn: &mut Connection, items: &[ConversationSummary]) -> Result<()> {
    upsert_conversations_with_null_topics(conn, items, &HashSet::new())
}

pub(crate) fn upsert_conversations_with_null_topics(
    conn: &mut Connection,
    items: &[ConversationSummary],
    clear_null_topic_keys: &HashSet<String>,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO conversations (
                conv_key, target_json, kind, team_id, team_name, title, topic,
                unread_count, last_read_at, last_msg_id, last_msg_author, last_msg_preview,
                last_updated_at, pinned, peer_user_id, web_url
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16
            )
            ON CONFLICT(conv_key) DO UPDATE SET
                target_json = excluded.target_json,
                kind = excluded.kind,
                team_id = COALESCE(excluded.team_id, conversations.team_id),
                team_name = COALESCE(excluded.team_name, conversations.team_name),
                title = excluded.title,
                topic = CASE
                    WHEN ?17 = 1 THEN NULL
                    ELSE COALESCE(excluded.topic, conversations.topic)
                END,
                unread_count = excluded.unread_count,
                last_read_at = COALESCE(excluded.last_read_at, conversations.last_read_at),
                last_msg_id = COALESCE(excluded.last_msg_id, conversations.last_msg_id),
                last_msg_author = CASE
                    WHEN excluded.last_msg_id IS NOT NULL THEN excluded.last_msg_author
                    ELSE conversations.last_msg_author
                END,
                last_msg_preview = CASE
                    WHEN excluded.last_msg_id IS NOT NULL THEN excluded.last_msg_preview
                    ELSE conversations.last_msg_preview
                END,
                last_updated_at = CASE
                    WHEN excluded.last_updated_at IS NOT NULL
                        AND (conversations.last_updated_at IS NULL OR excluded.last_updated_at >= conversations.last_updated_at)
                    THEN excluded.last_updated_at
                    ELSE conversations.last_updated_at
                END,
                -- A pin is local state: Graph-derived summaries always carry pinned = 0, so an
                -- upsert may set a pin but never clear one (set_conversation_pinned does that).
                pinned = MAX(conversations.pinned, excluded.pinned),
                peer_user_id = COALESCE(excluded.peer_user_id, conversations.peer_user_id),
                web_url = COALESCE(excluded.web_url, conversations.web_url)
            ",
        )?;

        for item in items {
            let target_json = serde_json::to_string(&item.target)?;
            let clear_topic =
                i32::from(item.topic.is_none() && clear_null_topic_keys.contains(&item.conv_key));
            stmt.execute(params![
                item.conv_key,
                target_json,
                item.kind.as_str(),
                item.team_id,
                item.team_name,
                item.title,
                item.topic,
                item.unread_count,
                item.last_read_at,
                item.last_msg_id,
                item.last_msg_author,
                item.last_msg_preview,
                item.last_updated_at,
                if item.pinned { 1i32 } else { 0i32 },
                item.peer_user_id,
                item.web_url,
                clear_topic,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn save_updated_chat_topic(
    conn: &mut Connection,
    chat: &ConversationSummary,
) -> Result<ConversationSummary> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO conversations (conv_key, target_json, kind, title, topic, last_updated_at, web_url)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(conv_key) DO UPDATE SET title = excluded.title, topic = excluded.topic",
        params![
            chat.conv_key,
            serde_json::to_string(&chat.target)?,
            chat.kind.as_str(),
            chat.title,
            chat.topic,
            chat.last_updated_at,
            chat.web_url,
        ],
    )?;
    let saved =
        get_conversation(&tx, &chat.conv_key)?.context("Updated chat is missing from the cache")?;
    tx.commit()?;
    Ok(saved)
}

pub fn upsert_teams(conn: &mut Connection, teams: &[TeamSummary]) -> Result<()> {
    if teams.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    upsert_teams_in_transaction(&tx, teams)?;
    tx.commit()?;
    Ok(())
}

/// Stores a joined-teams fetch and drops what Graph no longer lists, in one transaction.
///
/// `teams` is the complete joined-team list; `channel_fetch_failed` names the teams whose
/// channel list could not be fetched, so their cached channels are kept. An empty `teams` is
/// indistinguishable from a failed fetch and changes nothing. Message rows are never removed.
pub(crate) fn upsert_joined_teams_and_prune(
    conn: &mut Connection,
    teams: &[TeamSummary],
    channel_fetch_failed: &HashSet<String>,
) -> Result<()> {
    if teams.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    upsert_teams_in_transaction(&tx, teams)?;

    // `None` = keep every cached channel of that team (its channel fetch failed).
    let fetched: HashMap<&str, Option<HashSet<String>>> = teams
        .iter()
        .map(|team| {
            let channels = (!channel_fetch_failed.contains(&team.id)).then(|| {
                team.channels
                    .iter()
                    .map(|ch| ch.target().conv_key())
                    .collect()
            });
            (team.id.as_str(), channels)
        })
        .collect();

    let cached_team_ids: Vec<String> = {
        let mut stmt = tx.prepare_cached("SELECT team_id FROM teams")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut del_team = tx.prepare_cached("DELETE FROM teams WHERE team_id = ?1")?;
        for team_id in cached_team_ids
            .iter()
            .filter(|id| !fetched.contains_key(id.as_str()))
        {
            del_team.execute(params![team_id])?;
        }
    }

    let cached_channels: Vec<(String, String)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT conv_key, team_id FROM conversations
             WHERE kind = 'channel' AND team_id IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut del_conv = tx.prepare_cached("DELETE FROM conversations WHERE conv_key = ?1")?;
        for (conv_key, team_id) in &cached_channels {
            let keep = match fetched.get(team_id.as_str()) {
                None => false,
                Some(None) => true,
                Some(Some(channels)) => channels.contains(conv_key),
            };
            if !keep {
                del_conv.execute(params![conv_key])?;
            }
        }
    }

    tx.commit()?;
    Ok(())
}

fn upsert_teams_in_transaction(tx: &Transaction<'_>, teams: &[TeamSummary]) -> Result<()> {
    {
        let mut team_stmt = tx.prepare_cached(
            "
            INSERT INTO teams (team_id, display_name, description, channels_json)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(team_id) DO UPDATE SET
                display_name = excluded.display_name,
                description = excluded.description,
                channels_json = excluded.channels_json
            ",
        )?;

        let mut conv_stmt = tx.prepare_cached(
            "
            INSERT INTO conversations (
                conv_key, target_json, kind, team_id, team_name, title, topic,
                unread_count, last_read_at, last_msg_id, last_msg_author, last_msg_preview,
                last_updated_at, pinned, peer_user_id, web_url
            ) VALUES (
                ?1, ?2, 'channel', ?3, ?4, ?5, ?6,
                0, NULL, NULL, NULL, NULL,
                NULL, 0, NULL, ?7
            )
            ON CONFLICT(conv_key) DO UPDATE SET
                target_json = excluded.target_json,
                kind = 'channel',
                team_id = excluded.team_id,
                team_name = excluded.team_name,
                title = excluded.title,
                topic = COALESCE(excluded.topic, conversations.topic),
                web_url = COALESCE(excluded.web_url, conversations.web_url)
            ",
        )?;

        for team in teams {
            let channels_json = serde_json::to_string(&team.channels)?;
            team_stmt.execute(params![
                team.id,
                team.display_name,
                team.description,
                channels_json,
            ])?;

            for ch in &team.channels {
                let target = ch.target();
                let conv_key = target.conv_key();
                let target_json = serde_json::to_string(&target)?;
                let team_name = if ch.team_name.trim().is_empty() {
                    team.display_name.as_str()
                } else {
                    ch.team_name.as_str()
                };
                conv_stmt.execute(params![
                    conv_key,
                    target_json,
                    ch.team_id,
                    team_name,
                    ch.display_name,
                    ch.description,
                    ch.web_url,
                ])?;
            }
        }
    }
    Ok(())
}

pub fn list_conversations(conn: &Connection) -> Result<Vec<ConversationSummary>> {
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            conv_key, target_json, kind, team_id, team_name, title, topic,
            unread_count, last_read_at, last_msg_id, last_msg_author, last_msg_preview,
            last_updated_at, pinned, peer_user_id, web_url
        FROM conversations
        ORDER BY pinned DESC, COALESCE(last_updated_at, '') DESC, title ASC
        ",
    )?;
    let rows = stmt.query_map([], map_conversation_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn list_teams(conn: &Connection) -> Result<Vec<TeamSummary>> {
    let mut stmt = conn.prepare_cached(
        "
        SELECT team_id, display_name, description, channels_json
        FROM teams
        ORDER BY display_name ASC
        ",
    )?;
    let rows = stmt.query_map([], |row| {
        let channels_json: String = row.get(3)?;
        let channels: Vec<ChannelSummary> =
            serde_json::from_str(&channels_json).unwrap_or_default();
        Ok(TeamSummary {
            id: row.get(0)?,
            display_name: row.get(1)?,
            description: row.get(2)?,
            channels,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn get_conversation(conn: &Connection, conv_key: &str) -> Result<Option<ConversationSummary>> {
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            conv_key, target_json, kind, team_id, team_name, title, topic,
            unread_count, last_read_at, last_msg_id, last_msg_author, last_msg_preview,
            last_updated_at, pinned, peer_user_id, web_url
        FROM conversations
        WHERE conv_key = ?1
        ",
    )?;
    stmt.query_row(params![conv_key], map_conversation_row)
        .optional()
        .map_err(Into::into)
}

pub fn mark_conversation_read(conn: &Connection, conv_key: &str, read_at: &str) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "UPDATE conversations SET unread_count = 0, last_read_at = ?1 WHERE conv_key = ?2",
    )?;
    stmt.execute(params![read_at, conv_key])?;
    Ok(())
}

pub fn increment_conversation_unread(conn: &Connection, conv_key: &str, delta: i32) -> Result<()> {
    if delta <= 0 {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(
        "UPDATE conversations SET unread_count = MAX(0, unread_count) + ?1 WHERE conv_key = ?2",
    )?;
    stmt.execute(params![delta, conv_key])?;
    Ok(())
}

pub fn set_conversation_pinned(conn: &Connection, conv_key: &str, pinned: bool) -> Result<()> {
    let mut stmt =
        conn.prepare_cached("UPDATE conversations SET pinned = ?1 WHERE conv_key = ?2")?;
    stmt.execute(params![if pinned { 1i32 } else { 0i32 }, conv_key])?;
    Ok(())
}

fn map_conversation_row(row: &Row<'_>) -> rusqlite::Result<ConversationSummary> {
    let conv_key: String = row.get(0)?;
    let target_json: String = row.get(1)?;
    let target: ConversationTarget = serde_json::from_str(&target_json)
        .ok()
        .or_else(|| ConversationTarget::from_conv_key(&conv_key))
        .unwrap_or_else(|| ConversationTarget::Chat {
            chat_id: conv_key.clone(),
        });
    let kind_str: String = row.get(2)?;
    let pinned_int: i32 = row.get(13)?;
    Ok(ConversationSummary {
        conv_key,
        target,
        kind: ConversationKind::from_db_str(&kind_str),
        team_id: row.get(3)?,
        team_name: row.get(4)?,
        title: row.get(5)?,
        topic: row.get(6)?,
        unread_count: row.get(7)?,
        last_read_at: row.get(8)?,
        last_msg_id: row.get(9)?,
        last_msg_author: row.get(10)?,
        last_msg_preview: row.get(11)?,
        last_updated_at: row.get(12)?,
        pinned: pinned_int != 0,
        peer_user_id: row.get(14)?,
        web_url: row.get(15)?,
    })
}
