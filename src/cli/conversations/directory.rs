use anyhow::{bail, Context, Result};
use serde_json::json;

use super::chats_teams::resolve_target;
use crate::{
    cli::{
        format::{
            clamp_limit, fetch_stamp, paginate, users_search_json, wrap_graph_permission_error,
        },
        runtime::{open_runtime, open_storage_only, record_cli_sync_cursor},
    },
    config::AppConfig,
    graph::GraphClient,
    models::{ConversationSummary, MemberInfo},
    resolver,
    safe_text::sanitize_terminal_inline,
    storage::Storage,
};

/// One complete Graph fetch: replaces the cached member list, then records the completion marker.
pub(crate) async fn refresh_members(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
) -> Result<()> {
    let fetched = graph.list_members(&conv.target).await?;
    storage
        .replace_members(&conv.conv_key, &fetched)
        .context("Graph returned the members, but updating the local cache failed")?;
    record_cli_sync_cursor(storage, &format!("cli:members:{}", conv.conv_key));
    Ok(())
}

/// Reads one page from the cached member list.
pub(crate) fn members_page(
    storage: &Storage,
    conv: &ConversationSummary,
    limit: usize,
    cursor: Option<&str>,
) -> Result<serde_json::Value> {
    let marker = fetch_stamp(storage, &format!("cli:members:{}", conv.conv_key));
    let members = storage.list_members(&conv.conv_key)?;
    if marker.is_none() && members.is_empty() {
        bail!(
            "Members of {} have not been fetched yet. Read the members online first.",
            conv.conv_key
        );
    }
    let stamp = marker.as_ref().map_or(0, |(stamp, _)| *stamp);
    let page = paginate(members, limit, cursor, stamp)?;
    let known = marker.is_some();
    let returned = page.items.len();
    Ok(json!({
        "conv_key": conv.conv_key,
        "title": conv.title,
        "members": page.items,
        "returned": returned,
        "has_more": if page.has_more || known { json!(page.has_more) } else { serde_json::Value::Null },
        "next_cursor": page.next_cursor,
        "total": if known { json!(page.total) } else { serde_json::Value::Null },
        "fetched_at": marker.map(|(_, at)| at),
    }))
}

pub(in crate::cli) async fn cmd_members(
    cfg: &AppConfig,
    target: &str,
    limit: Option<usize>,
    cursor: Option<&str>,
    offline: bool,
    json_out: bool,
) -> Result<()> {
    let from_cache = offline || cursor.is_some();
    let (_auth, graph, storage) = open_runtime(cfg, !from_cache).await?;
    let conv = resolve_target(&storage, &graph, target, from_cache).await?;

    if !from_cache {
        refresh_members(&storage, &graph, &conv).await?;
    }

    let page_limit = if json_out {
        clamp_limit(limit.unwrap_or(50))
    } else if limit.is_none() && cursor.is_none() {
        1_000
    } else {
        clamp_limit(limit.unwrap_or(50))
    };

    let payload = members_page(&storage, &conv, page_limit, cursor)?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        let members: Vec<MemberInfo> =
            serde_json::from_value(payload["members"].clone()).unwrap_or_default();
        if members.is_empty() {
            println!("No member information available.");
        } else {
            let returned = payload["returned"].as_u64().unwrap_or(members.len() as u64);
            let header_count = payload["total"].as_u64().unwrap_or(returned);
            println!(
                "# {} ({}) Members ({})",
                sanitize_terminal_inline(&conv.title),
                conv.conv_key,
                header_count
            );
            for m in &members {
                let role = if m.roles.is_empty() {
                    String::new()
                } else {
                    let roles: Vec<String> = m
                        .roles
                        .iter()
                        .map(|r| sanitize_terminal_inline(r).into_owned())
                        .collect();
                    format!(" [{}]", roles.join(","))
                };
                let pres = m
                    .presence
                    .as_ref()
                    .map(|p| format!(" ({})", sanitize_terminal_inline(&p.availability)))
                    .unwrap_or_default();
                println!(
                    "  {}  <{}>{}{}",
                    sanitize_terminal_inline(&m.display_name),
                    sanitize_terminal_inline(m.email.as_deref().unwrap_or(&m.user_id)),
                    role,
                    pres
                );
            }
            if let Some(next) = payload["next_cursor"].as_str() {
                match payload["total"].as_u64() {
                    Some(total) => println!(
                        "(Showing {} of {} members. Next page: --cursor {next})",
                        returned, total
                    ),
                    None => println!("(Showing {} members. Next page: --cursor {next})", returned),
                }
            }
        }
    }
    Ok(())
}

pub(in crate::cli) async fn cmd_users(
    cfg: &AppConfig,
    query: &str,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let q = query.trim();
    if q.is_empty() {
        bail!("Search query is empty.");
    }
    let (_auth, graph, _storage) = open_runtime(cfg, true).await?;
    let users = match graph.search_users(q, clamp_limit(limit)).await {
        Ok(users) => users,
        Err(err) => return Err(wrap_graph_permission_error(&graph, err).await),
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&users_search_json(&users))?
        );
    } else if users.is_empty() {
        println!("No matching users found.");
    } else {
        for u in &users {
            if let Some(addr) = u.mail.as_deref().or(u.user_principal_name.as_deref()) {
                println!(
                    "{}  <{}>  {}",
                    sanitize_terminal_inline(&u.display_name),
                    sanitize_terminal_inline(addr),
                    u.id
                );
            } else {
                println!("{}  {}", sanitize_terminal_inline(&u.display_name), u.id);
            }
        }
    }
    Ok(())
}

pub(in crate::cli) async fn cmd_search(
    cfg: &AppConfig,
    query: &str,
    target: Option<&str>,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    if query.trim().is_empty() {
        bail!("Search query is empty.");
    }
    let storage = open_storage_only(cfg)?;
    let limit = clamp_limit(limit);

    let conv_key_filter = match target {
        Some(t) => {
            let cached = storage.list_conversations()?;
            Some(resolver::resolve_from_slice(&cached, t)?.conv_key)
        }
        None => None,
    };

    let hits = storage.search_messages(query, conv_key_filter.as_deref(), limit)?;

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "query": query,
                "hits": hits,
            }))?
        );
    } else if hits.is_empty() {
        println!("No messages matching '{query}'.");
    } else {
        for hit in &hits {
            println!(
                "[{}] {} | {}: {}",
                hit.created_at,
                sanitize_terminal_inline(&hit.conv_title),
                sanitize_terminal_inline(&hit.author_name),
                sanitize_terminal_inline(&hit.snippet)
            );
        }
    }
    Ok(())
}
