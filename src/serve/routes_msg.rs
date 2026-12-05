//! HTTP route handlers for messages, threads, replies, files, attachments, and reactions.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use bitefoundry_serve::{require_json_content_type_for_body, ApiError};
use serde_json::{json, Value};

use crate::{cli, models::ConversationTarget, parser};

use super::{
    anyhow_api_error, map_download_error, map_graph_error, map_target_error, resolve_api_out_dir,
    resolve_target_for_api,
    types::{
        parse_mention_inputs, DeleteMessageParams, DownloadBody, EditMessageBody, MessagesQuery,
        ReactionBody, ReplyBody, SendFileBody, SendMessageBody, ThreadQuery,
    },
    with_storage, AppState, ALLOW_ANY_OUT_DIR_ENV,
};

pub(super) async fn get_messages(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = cli::clamp_limit(query.limit.unwrap_or(50));
    let conv = resolve_target_for_api(&state, &key, query.offline).await?;

    let before_owned = query
        .before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref raw_before) = before_owned {
        let conv_key = conv.conv_key.clone();
        let before_val = raw_before.clone();
        with_storage(&state.storage, move |s| {
            cli::resolve_before_cursor(s, &conv_key, &before_val)
        })
        .await
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    }

    if query.offline {
        let conv_clone = conv.clone();
        let res = with_storage(&state.storage, move |s| {
            cli::read_conversation_messages_offline(s, &conv_clone, limit, before_owned.as_deref())
        })
        .await
        .map_err(anyhow_api_error)?;
        return Ok(Json(json!({
            "conversation": conv,
            "messages": res.messages,
            "has_more": res.has_more,
            "next_before": res.next_before,
        })));
    }

    let fetch_older = query.fetch_older.unwrap_or(before_owned.is_some());
    let res = match cli::read_conversation_messages(
        &state.storage,
        &state.graph,
        &conv,
        limit,
        before_owned.as_deref(),
        false,
        fetch_older,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };

    Ok(Json(json!({
        "conversation": conv,
        "messages": res.messages,
        "has_more": res.has_more,
        "next_before": res.next_before,
    })))
}

pub(super) async fn send_message(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Json<Value>, ApiError> {
    if body.markdown.trim().is_empty() {
        return Err(ApiError::bad_request("markdown must not be empty"));
    }

    let mentions = parse_mention_inputs(&body.mentions)?;
    let requested_mentions = mentions.clone();
    let conv = match cli::resolve_post_target(&state.storage, &state.graph, &key).await {
        Ok(conv) => conv,
        Err(err) => return Err(map_target_error(&state.graph, err).await),
    };

    let mut outgoing = parser::compile_outgoing_markdown(
        &body.markdown,
        body.subject,
        mentions,
        vec![],
        vec![],
        None,
    );
    cli::ensure_mentions_used(&requested_mentions, &outgoing.mentions)
        .map_err(|err| ApiError::bad_request(format!("{err:#}")))?;
    if body.important {
        outgoing.importance = Some("high".to_string());
    }

    let mut sent = match state.graph.send_message(&conv.target, &outgoing).await {
        Ok(m) => m,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };
    let sent_clone = sent.clone();
    let _ = with_storage(&state.storage, move |s| {
        s.upsert_messages(std::slice::from_ref(&sent_clone))
    })
    .await;
    cli::hydrate_message_attachments(&mut sent);

    Ok(Json(json!({
        "ok": true,
        "conversation": conv,
        "message": sent,
    })))
}

pub(super) async fn get_thread(
    State(state): State<Arc<AppState>>,
    Path((key, root_id)): Path<(String, String)>,
    Query(query): Query<ThreadQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = cli::clamp_limit(query.limit.unwrap_or(50));
    let conv = resolve_target_for_api(&state, &key, query.offline).await?;

    if !matches!(conv.target, ConversationTarget::Channel { .. }) {
        return Err(ApiError::bad_request(format!(
            "threads are only supported on team channels: {}",
            conv.conv_key
        )));
    }

    let (thread, coverage) = if query.offline {
        let conv_clone = conv.clone();
        let root_id_clone = root_id.clone();
        with_storage(&state.storage, move |s| {
            cli::read_thread_offline(s, &conv_clone, &root_id_clone, limit)
        })
        .await
        .map_err(anyhow_api_error)?
        .ok_or_else(|| ApiError::not_found(cli::thread_cache_miss(&root_id, limit).to_string()))?
    } else {
        match cli::read_thread(&state.storage, &state.graph, &conv, &root_id, limit).await {
            Ok(v) => v,
            Err(err) => return Err(map_graph_error(&state.graph, err).await),
        }
    };

    let returned = thread.replies.len();
    Ok(Json(json!({
        "thread": cli::finish_thread_value(json!(thread), returned, coverage)
    })))
}

pub(super) async fn reply_message(
    State(state): State<Arc<AppState>>,
    Path((key, msg_id)): Path<(String, String)>,
    Json(body): Json<ReplyBody>,
) -> Result<Json<Value>, ApiError> {
    if body.markdown.trim().is_empty() {
        return Err(ApiError::bad_request("markdown must not be empty"));
    }

    let mentions = parse_mention_inputs(&body.mentions)?;
    let requested_mentions = mentions.clone();
    let conv = resolve_target_for_api(&state, &key, false).await?;

    let quote = cli::build_quote_reply(&state.storage, &state.graph, &conv, &msg_id).await;
    let mut outgoing =
        parser::compile_outgoing_markdown(&body.markdown, None, mentions, vec![], vec![], quote);
    cli::ensure_mentions_used(&requested_mentions, &outgoing.mentions)
        .map_err(|err| ApiError::bad_request(format!("{err:#}")))?;
    if body.important {
        outgoing.importance = Some("high".to_string());
    }

    let mut sent = match state
        .graph
        .reply_message(&conv.target, &msg_id, &outgoing)
        .await
    {
        Ok(m) => m,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };
    let sent_clone = sent.clone();
    let _ = with_storage(&state.storage, move |s| {
        s.upsert_messages(std::slice::from_ref(&sent_clone))
    })
    .await;
    cli::hydrate_message_attachments(&mut sent);

    Ok(Json(json!({
        "ok": true,
        "conversation": conv,
        "reply_to": msg_id,
        "message": sent,
    })))
}

pub(super) async fn send_file(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Json(body): Json<SendFileBody>,
) -> Result<Json<Value>, ApiError> {
    let trimmed_path = body.path.trim();
    if trimmed_path.is_empty() {
        return Err(ApiError::bad_request("path must not be empty"));
    }
    let path = std::path::Path::new(trimmed_path);
    if !path.exists() || !path.is_file() {
        return Err(ApiError::bad_request(format!(
            "file does not exist on host: {}",
            path.display()
        )));
    }
    if body.inline && cli::image_mime_for_path(path).is_none() {
        return Err(ApiError::bad_request(
            "inline=true requires an image file (png, jpg, jpeg, gif, webp, bmp)",
        ));
    }

    let conv = match cli::resolve_post_target(&state.storage, &state.graph, &key).await {
        Ok(conv) => conv,
        Err(err) => return Err(map_target_error(&state.graph, err).await),
    };

    let sent = match cli::send_file_or_inline(
        &state.graph,
        &state.storage,
        &conv,
        path,
        body.caption.as_deref(),
        body.thread_root_id.as_deref(),
        body.inline,
    )
    .await
    {
        Ok(m) => m,
        Err(err) => return Err(map_graph_error(&state.graph, err).await),
    };

    Ok(Json(json!({
        "ok": true,
        "conversation": conv,
        "message": sent,
    })))
}

pub(super) async fn download_attachment(
    State(state): State<Arc<AppState>>,
    Path((key, msg_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    require_json_content_type_for_body(&headers, &body)?;
    let parsed: DownloadBody = if body.iter().all(u8::is_ascii_whitespace) {
        DownloadBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    // Decide where the file may land before any Graph request is made.
    let allow_any_out_dir = std::env::var(ALLOW_ANY_OUT_DIR_ENV).ok();
    let dest_dir = resolve_api_out_dir(
        &state.config.resolved_download_dir(),
        parsed.out_dir.as_deref(),
        state.has_token,
        allow_any_out_dir.as_deref(),
    )?;

    let conv = resolve_target_for_api(&state, &key, false).await?;

    let downloaded = match cli::download_message_attachment(
        &state.graph,
        &state.storage,
        &conv,
        &msg_id,
        parsed.index.unwrap_or(0),
        parsed.thread_root_id.as_deref(),
        &dest_dir,
    )
    .await
    {
        Ok(d) => d,
        Err(err) => return Err(map_download_error(&state.graph, err).await),
    };

    Ok(Json(json!({
        "ok": true,
        "path": downloaded.path,
        "file_name": downloaded.file_name,
        "mime_type": downloaded.mime_type,
        "size_bytes": downloaded.bytes_written,
        "bytes_written": downloaded.bytes_written,
        "is_image": downloaded.is_image,
    })))
}

pub(super) async fn react_message(
    State(state): State<Arc<AppState>>,
    Path((key, msg_id)): Path<(String, String)>,
    Json(body): Json<ReactionBody>,
) -> Result<Json<Value>, ApiError> {
    let normalized = cli::normalize_reaction(&body.reaction)
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    let conv = resolve_target_for_api(&state, &key, false).await?;

    if let Err(err) = state
        .graph
        .set_reaction(
            &conv.target,
            &msg_id,
            body.thread_root_id.as_deref(),
            &normalized,
            body.enable,
        )
        .await
    {
        return Err(map_graph_error(&state.graph, err).await);
    }

    let my_name = state
        .graph
        .auth()
        .current_tokens()
        .await
        .and_then(|t| t.user_display_name);
    let ck = conv.conv_key.clone();
    let mid = msg_id.clone();
    let rx = normalized.clone();
    let enable = body.enable;
    let _ = with_storage(&state.storage, move |s| {
        s.apply_local_reaction(&ck, &mid, &rx, enable, my_name.as_deref())
            .map(|_| ())
    })
    .await;

    Ok(Json(json!({
        "ok": true,
        "conv_key": conv.conv_key,
        "msg_id": msg_id,
        "reaction": normalized,
        "enable": body.enable,
    })))
}

pub(super) async fn edit_message(
    State(state): State<Arc<AppState>>,
    Path((key, msg_id)): Path<(String, String)>,
    Json(body): Json<EditMessageBody>,
) -> Result<Json<Value>, ApiError> {
    let edit = cli::MessageEdit::from_args(
        body.markdown.as_deref(),
        body.find.as_deref(),
        body.replace.as_deref(),
        body.subject.as_deref(),
    )
    .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;

    let parent_msg_id = body
        .thread_root_id
        .as_deref()
        .filter(|id| !id.trim().is_empty());
    if matches!(edit, cli::MessageEdit::Subject(_)) && parent_msg_id.is_some() {
        return Err(ApiError::bad_request(
            "Subject edits require a channel root post.",
        ));
    }

    let conv = resolve_target_for_api(&state, &key, false).await?;
    if let Err(err) = cli::edit_sent_message(
        &state.storage,
        &state.graph,
        &conv,
        &msg_id,
        parent_msg_id,
        edit,
        body.if_match.as_deref(),
    )
    .await
    {
        let msg = format!("{err:#}");
        if msg.contains(crate::graph::ETAG_CONFLICT) {
            return Err(ApiError::conflict(msg));
        }
        return Err(map_graph_error(&state.graph, err).await);
    }

    Ok(Json(json!({
        "ok": true,
        "conv_key": conv.conv_key,
        "msg_id": msg_id,
    })))
}

pub(super) async fn delete_message(
    State(state): State<Arc<AppState>>,
    Path((key, msg_id)): Path<(String, String)>,
    Query(query): Query<DeleteMessageParams>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    require_json_content_type_for_body(&headers, &body)?;
    let body_params: DeleteMessageParams = if body.iter().all(u8::is_ascii_whitespace) {
        DeleteMessageParams::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    let thread_root_id = body_params
        .thread_root_id
        .or(query.thread_root_id)
        .filter(|s| !s.trim().is_empty());

    let conv = resolve_target_for_api(&state, &key, false).await?;

    if let Err(err) = state
        .graph
        .delete_message(&conv.target, &msg_id, thread_root_id.as_deref())
        .await
    {
        return Err(map_graph_error(&state.graph, err).await);
    }

    let ck = conv.conv_key.clone();
    let mid = msg_id.clone();
    let now = chrono::Utc::now().to_rfc3339();
    let _ = with_storage(&state.storage, move |s| {
        s.apply_local_soft_delete(&ck, &mid, &now).map(|_| ())
    })
    .await;

    Ok(Json(json!({
        "ok": true,
        "conv_key": conv.conv_key,
        "msg_id": msg_id,
    })))
}
