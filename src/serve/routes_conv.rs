//! HTTP route handlers for conversations, chats, teams, members, search, and presence.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    Json,
};
use bitefoundry_serve::ApiError;
use serde_json::{json, Value};

use crate::{
    cli,
    models::{ConversationKind, ConversationTarget},
    resolver, sync,
};

use super::{
    anyhow_api_error, map_graph_error, resolve_target_for_api,
    types::{
        parse_kind_filter, ConversationsQuery, CreateChatBody, PresenceQuery, SearchQuery,
        SetPresenceBody, TeamsQuery,
    },
    with_storage, AppState,
};

pub(super) async fn list_conversations(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ConversationsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.map(cli::clamp_limit);
    let kind_filter = match query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(parse_kind_filter(raw)?),
    };

    let mut out = json!({});
    if query.refresh {
        // 1:1 and group chats never come from joined teams, so those kinds skip that fan-out.
        let query_teams = !matches!(
            kind_filter,
            Some(ConversationKind::OneOnOne | ConversationKind::Group)
        );
        let teams = async {
            if query_teams {
                Some(state.graph.list_joined_teams_with_channels().await)
            } else {
                None
            }
        };
        let (chats_res, teams_res) = tokio::join!(refresh_chats(&state, limit), teams);
        chats_res?;
        match teams_res {
            Some(Ok(fetched)) => {
                out["channel_errors"] = json!(fetched.channel_errors);
                with_storage(&state.storage, move |s| {
                    s.upsert_joined_teams(&fetched)?;
                    Ok(())
                })
                .await
                .map_err(anyhow_api_error)?;
            }
            Some(Err(err)) => out["teams_error"] = json!(format!("{err:#}")),
            None => {}
        }
    }

    let conversations = with_storage(&state.storage, move |s| {
        let mut items = s.list_conversations()?;
        if let Some(kind) = kind_filter {
            items.retain(|c| c.kind == kind);
        }
        if let Some(max_items) = limit {
            items.truncate(max_items);
        }
        Ok(items)
    })
    .await
    .map_err(anyhow_api_error)?;

    out["conversations"] = json!(conversations);
    Ok(Json(out))
}

/// Refreshes the cached chat list: up to `limit` chats, or the first page without one.
async fn refresh_chats(state: &AppState, limit: Option<usize>) -> Result<(), ApiError> {
    let Some(chat_limit) = limit else {
        return match sync::bootstrap_chats(&state.graph, &state.storage).await {
            Ok(()) => Ok(()),
            Err(err) => Err(map_graph_error(&state.graph, err).await),
        };
    };
    let chats = match state.graph.list_chats_with_cursor(chat_limit).await {
        Ok(c) => c,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };
    with_storage(&state.storage, move |s| {
        s.upsert_conversations_with_null_topics(&chats.chats, &chats.explicit_null_topic_keys)?;
        cli::record_chats_list_cursor(s, chats.next_link, chats.eof);
        Ok(())
    })
    .await
    .map_err(anyhow_api_error)
}

pub(super) async fn create_chat(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateChatBody>,
) -> Result<Json<Value>, ApiError> {
    let members: Vec<String> = body
        .members
        .into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    if members.is_empty() {
        return Err(ApiError::bad_request("members must not be empty"));
    }

    let chat = match state
        .graph
        .create_chat(&members, body.topic.as_deref())
        .await
    {
        Ok(c) => c,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };
    let chat_to_store = chat.clone();
    with_storage(&state.storage, move |s| {
        s.upsert_conversations(std::slice::from_ref(&chat_to_store))?;
        Ok(())
    })
    .await
    .map_err(anyhow_api_error)?;

    Ok(Json(json!({ "ok": true, "conversation": chat })))
}

pub(super) async fn list_teams(
    State(state): State<Arc<AppState>>,
    Query(query): Query<TeamsQuery>,
) -> Result<Json<Value>, ApiError> {
    let teams = if query.refresh {
        let fetched = match state.graph.list_joined_teams_with_channels().await {
            Ok(t) => t,
            Err(err) => return Err(map_graph_error(&state.graph, err).await),
        };
        with_storage(&state.storage, move |s| {
            let merged = s.upsert_joined_teams(&fetched)?;
            let stored = s.list_teams()?;
            Ok(if stored.is_empty() { merged } else { stored })
        })
        .await
        .map_err(anyhow_api_error)?
    } else {
        with_storage(&state.storage, |s| s.list_teams())
            .await
            .map_err(anyhow_api_error)?
    };

    Ok(Json(json!({ "teams": teams })))
}

pub(super) async fn mark_read(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let conv = resolve_target_for_api(&state, &key, false).await?;

    if let ConversationTarget::Chat { ref chat_id } = conv.target {
        if let Err(err) = state.graph.mark_chat_read(chat_id).await {
            return Err(map_graph_error(&state.graph, err).await);
        }
    }
    let now = chrono::Utc::now().to_rfc3339();
    let conv_key = conv.conv_key.clone();
    with_storage(&state.storage, move |s| {
        s.mark_conversation_read(&conv_key, &now)
    })
    .await
    .map_err(anyhow_api_error)?;

    Ok(Json(json!({
        "ok": true,
        "conv_key": conv.conv_key,
    })))
}

pub(super) async fn list_members(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let conv = resolve_target_for_api(&state, &key, false).await?;

    let members = match state.graph.list_members(&conv.target).await {
        Ok(m) => m,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };
    let conv_key = conv.conv_key.clone();
    let members_clone = members.clone();
    let _ = with_storage(&state.storage, move |s| {
        s.upsert_members(&conv_key, &members_clone)
    })
    .await;

    Ok(Json(json!({
        "conv_key": conv.conv_key,
        "title": conv.title,
        "members": members,
    })))
}

pub(super) async fn search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let q = query.q.trim().to_string();
    if q.is_empty() {
        return Err(ApiError::bad_request("q must not be empty"));
    }
    let limit = cli::clamp_limit(query.limit.unwrap_or(50));
    let target_opt = query
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let q_clone = q.clone();
    let hits = with_storage(&state.storage, move |s| {
        let conv_key_filter = match target_opt {
            Some(ref target) => {
                let cached = s.list_conversations()?;
                Some(resolver::resolve_from_slice(&cached, target)?.conv_key)
            }
            None => None,
        };
        s.search_messages(&q_clone, conv_key_filter.as_deref(), limit)
    })
    .await
    .map_err(|err| {
        let msg = format!("{err:#}");
        let lower = msg.to_ascii_lowercase();
        if lower.contains("conversation/channel not found")
            || lower.contains("ambiguous target")
            || lower.starts_with("multiple ")
        {
            ApiError::not_found(msg)
        } else {
            ApiError::internal(msg)
        }
    })?;

    Ok(Json(json!({
        "query": q,
        "hits": hits,
    })))
}

pub(super) async fn get_presence(
    State(state): State<Arc<AppState>>,
    Query(query): Query<PresenceQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(raw_ids) = query
        .user_ids
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ids: Vec<String> = raw_ids
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if ids.is_empty() {
            return Err(ApiError::bad_request(
                "user_ids must contain at least one ID",
            ));
        }
        let presences = match state.graph.get_presences_by_user_ids(&ids).await {
            Ok(p) => p,
            Err(err) => return Err(map_graph_error(&state.graph, err).await),
        };
        Ok(Json(json!({ "presences": presences })))
    } else {
        let presence = match state.graph.get_my_presence().await {
            Ok(p) => p,
            Err(err) => return Err(map_graph_error(&state.graph, err).await),
        };
        Ok(Json(json!({ "presence": presence })))
    }
}

pub(super) async fn set_presence(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetPresenceBody>,
) -> Result<Json<Value>, ApiError> {
    let availability = cli::normalize_presence_availability(&body.availability)
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    let activity = body
        .activity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&availability);

    if let Err(err) = state
        .graph
        .set_my_presence(&availability, activity, body.expiration_mins)
        .await
    {
        return Err(map_graph_error(&state.graph, err).await);
    }

    let (latest, to_cache) =
        cli::fetch_presence_after_set(&state.graph, &availability, activity).await;
    if let Some(status) = to_cache {
        let _ = with_storage(&state.storage, move |s| {
            s.upsert_presences(std::slice::from_ref(&status))
        })
        .await;
    }

    Ok(Json(json!({
        "ok": true,
        "availability": availability,
        "activity": activity,
        "expiration_mins": body.expiration_mins,
        "presence": latest,
    })))
}
