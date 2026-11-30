//! Repository CRUD queries for conversation members and user presences.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::models::{MemberInfo, PresenceStatus};

pub fn upsert_members(conn: &mut Connection, conv_key: &str, members: &[MemberInfo]) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO members (conv_key, user_id, member_id, display_name, email, roles_json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(conv_key, user_id) DO UPDATE SET
                member_id = COALESCE(excluded.member_id, members.member_id),
                display_name = excluded.display_name,
                email = COALESCE(excluded.email, members.email),
                roles_json = excluded.roles_json
            ",
        )?;
        for m in members {
            let roles_json = serde_json::to_string(&m.roles)?;
            stmt.execute(params![
                conv_key,
                m.user_id,
                m.member_id,
                m.display_name,
                m.email,
                roles_json,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn replace_members(
    conn: &mut Connection,
    conv_key: &str,
    members: &[MemberInfo],
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        if !members.is_empty() {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO members (conv_key, user_id, member_id, display_name, email, roles_json)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(conv_key, user_id) DO UPDATE SET
                    member_id = COALESCE(excluded.member_id, members.member_id),
                    display_name = excluded.display_name,
                    email = COALESCE(excluded.email, members.email),
                    roles_json = excluded.roles_json
                ",
            )?;
            for m in members {
                let roles_json = serde_json::to_string(&m.roles)?;
                stmt.execute(params![
                    conv_key,
                    m.user_id,
                    m.member_id,
                    m.display_name,
                    m.email,
                    roles_json,
                ])?;
            }
        }

        let keep: HashSet<&str> = members.iter().map(|m| m.user_id.as_str()).collect();
        let existing_ids: Vec<String> = {
            let mut sel = tx.prepare_cached("SELECT user_id FROM members WHERE conv_key = ?1")?;
            let rows = sel.query_map(params![conv_key], |row| row.get::<_, String>(0))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row?);
            }
            ids
        };
        let mut del =
            tx.prepare_cached("DELETE FROM members WHERE conv_key = ?1 AND user_id = ?2")?;
        for uid in existing_ids {
            if !keep.contains(uid.as_str()) {
                del.execute(params![conv_key, uid])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn list_members(conn: &Connection, conv_key: &str) -> Result<Vec<MemberInfo>> {
    let mut stmt = conn.prepare_cached(
        "
        SELECT
            m.user_id, m.member_id, m.display_name, m.email, m.roles_json,
            p.availability, p.activity
        FROM members m
        LEFT JOIN presences p ON m.user_id = p.user_id
        WHERE m.conv_key = ?1
        ORDER BY m.display_name ASC, m.user_id ASC
        ",
    )?;
    let rows = stmt.query_map(params![conv_key], |row| {
        let user_id: String = row.get(0)?;
        let roles_json: String = row.get(4)?;
        let roles: Vec<String> = serde_json::from_str(&roles_json).unwrap_or_default();
        let availability: Option<String> = row.get(5)?;
        let activity: Option<String> = row.get(6)?;
        let presence = availability.map(|avail| PresenceStatus {
            user_id: user_id.clone(),
            availability: avail,
            activity: activity.unwrap_or_default(),
        });
        Ok(MemberInfo {
            user_id,
            member_id: row.get(1)?,
            display_name: row.get(2)?,
            email: row.get(3)?,
            roles,
            presence,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn upsert_presences(conn: &mut Connection, presences: &[PresenceStatus]) -> Result<()> {
    if presences.is_empty() {
        return Ok(());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO presences (user_id, availability, activity, updated_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(user_id) DO UPDATE SET
                availability = excluded.availability,
                activity = excluded.activity,
                updated_at = excluded.updated_at
            ",
        )?;
        for p in presences {
            stmt.execute(params![p.user_id, p.availability, p.activity, now])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn get_presences(conn: &Connection) -> Result<HashMap<String, PresenceStatus>> {
    let mut stmt = conn.prepare_cached("SELECT user_id, availability, activity FROM presences")?;
    let rows = stmt.query_map([], |row| {
        Ok(PresenceStatus {
            user_id: row.get(0)?,
            availability: row.get(1)?,
            activity: row.get(2)?,
        })
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let p = row?;
        out.insert(p.user_id.clone(), p);
    }
    Ok(out)
}
