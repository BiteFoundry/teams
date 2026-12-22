//! Local HTTP JSON API (`teams serve` / `teams api`) powered by `axum` and [`bitefoundry_serve`].

mod routes_conv;
mod routes_msg;
mod types;

#[cfg(test)]
mod tests;

use std::{
    path::{Component, Path as FsPath, PathBuf, Prefix},
    sync::Arc,
};

use anyhow::{Context, Result};
use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, patch, post},
    Json, Router,
};
use bitefoundry_runtime::canonicalize_existing_ancestor;
pub use bitefoundry_serve::ApiError;
use bitefoundry_serve::{
    bind_and_serve, harden_router, AuthConfig, HardenedServeConfig, RequestGuardConfig, ServeAuth,
    DEFAULT_BIND,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

pub use self::types::{
    ConversationsQuery, CreateChatBody, DeleteMessageParams, DownloadBody, EditMessageBody,
    HealthResponse, MentionInput, MessagesQuery, PresenceQuery, ReactionBody, ReplyBody,
    SearchQuery, SendFileBody, SendMessageBody, SetPresenceBody, TeamsQuery, ThreadQuery,
};
use crate::{
    cli,
    config::AppConfig,
    graph::GraphClient,
    models::ConversationSummary,
    resolver,
    storage::Storage,
    sync::{self, SyncCommand},
};

/// Default TCP port for `teams serve` (`127.0.0.1:8788`).
pub const DEFAULT_PORT: u16 = 8788;

/// Env opt-out for the keyless `out_dir` containment rule (see [`resolve_api_out_dir`]).
pub(super) const ALLOW_ANY_OUT_DIR_ENV: &str = "TEAMS_SERVE_ALLOW_ANY_OUT_DIR";

#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub bind: String,
    pub port: u16,
    pub token: Option<String>,
    /// `--allow-keyless`: run a loopback server with no bearer token at all instead of
    /// generating one for the session.
    pub allow_keyless: bool,
    /// `--cors-origin` (repeatable): exact browser origins allowed to call the API.
    pub cors_origins: Vec<String>,
    /// `--mcp-allow-write`: expose write tools on `POST /mcp` (read-only by default).
    pub mcp_allow_write: bool,
    /// `--mcp-max-output-chars`: truncation threshold for `POST /mcp` tool results.
    pub mcp_max_output_chars: usize,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_string(),
            port: DEFAULT_PORT,
            token: None,
            allow_keyless: false,
            cors_origins: Vec::new(),
            mcp_allow_write: false,
            mcp_max_output_chars: bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

impl ServeOptions {
    fn to_shared(&self) -> bitefoundry_serve::ServeOptions {
        bitefoundry_serve::ServeOptions {
            bind: self.bind.clone(),
            port: self.port,
            token: self.token.clone(),
            allow_keyless: self.allow_keyless,
            allowed_origins: self.cors_origins.clone(),
            accept_x_api_key: false,
            foreign_host_status: StatusCode::FORBIDDEN,
        }
    }
}

/// Request-level hardening applied by [`build_router_with`].
#[derive(Debug, Clone)]
pub struct RouterSecurity {
    /// The listener is bound to a loopback address, so the `Host` header must name the
    /// loopback interface too (DNS-rebinding guard).
    pub loopback_bind: bool,
    /// Exact origins (`scheme://host[:port]`) that may call the API from a browser. Every
    /// other request carrying an `Origin` header is refused; there is no wildcard.
    pub cors_origins: Vec<String>,
    /// Expose write tools on `POST /mcp`; read-only by default.
    pub mcp_allow_write: bool,
}

impl Default for RouterSecurity {
    fn default() -> Self {
        Self {
            loopback_bind: true,
            cors_origins: Vec::new(),
            mcp_allow_write: false,
        }
    }
}

/// Shared state passed to every axum request handler.
pub struct AppState {
    pub config: AppConfig,
    pub graph: GraphClient,
    pub storage: Storage,
    pub has_token: bool,
}

/// The REST routes and `POST /mcp`, shared by [`build_router_with`] and [`run`].
fn build_inner_router(
    config: AppConfig,
    graph: GraphClient,
    storage: Storage,
    has_token: bool,
    mcp_allow_write: bool,
    mcp_max_output_chars: usize,
) -> Router {
    let mcp = crate::mcp::http_router(
        config.clone(),
        graph.clone(),
        storage.clone(),
        mcp_allow_write,
        mcp_max_output_chars,
    );
    let state = Arc::new(AppState {
        config,
        graph,
        storage,
        has_token,
    });

    Router::new()
        .route("/health", get(health))
        .route("/conversations", get(routes_conv::list_conversations))
        .route("/chats", post(routes_conv::create_chat))
        .route("/teams", get(routes_conv::list_teams))
        .route(
            "/conversations/{key}/messages",
            get(routes_msg::get_messages).post(routes_msg::send_message),
        )
        .route(
            "/conversations/{key}/threads/{root_id}",
            get(routes_msg::get_thread),
        )
        .route(
            "/conversations/{key}/messages/{msg_id}/replies",
            post(routes_msg::reply_message),
        )
        .route("/conversations/{key}/files", post(routes_msg::send_file))
        .route(
            "/conversations/{key}/messages/{msg_id}/attachments/download",
            post(routes_msg::download_attachment),
        )
        .route(
            "/conversations/{key}/messages/{msg_id}/reactions",
            post(routes_msg::react_message),
        )
        .route(
            "/conversations/{key}/messages/{msg_id}",
            patch(routes_msg::edit_message).delete(routes_msg::delete_message),
        )
        .route("/conversations/{key}/read", post(routes_conv::mark_read))
        .route(
            "/conversations/{key}/members",
            get(routes_conv::list_members),
        )
        .route("/search", get(routes_conv::search))
        .route(
            "/presence",
            get(routes_conv::get_presence).post(routes_conv::set_presence),
        )
        .route("/openapi.json", get(openapi_spec))
        .with_state(state)
        .merge(mcp)
}

/// Build the `axum::Router` for the local HTTP JSON API, assuming a loopback listener and
/// no extra browser origins. `token = None` is the keyless mode (`--allow-keyless`).
pub fn build_router(
    config: AppConfig,
    graph: GraphClient,
    storage: Storage,
    token: Option<String>,
) -> Router {
    build_router_with(config, graph, storage, token, RouterSecurity::default())
}

/// Build the router with explicit request-hardening settings (see [`RouterSecurity`]).
pub fn build_router_with(
    config: AppConfig,
    graph: GraphClient,
    storage: Storage,
    token: Option<String>,
    security: RouterSecurity,
) -> Router {
    let auth = match token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
    {
        Some(tok) => ServeAuth::Token(tok),
        None => ServeAuth::Keyless,
    };
    let has_token = auth.token().is_some();
    let guard = RequestGuardConfig::new(
        security.loopback_bind,
        &security.cors_origins,
        StatusCode::FORBIDDEN,
    );
    let hardened_cfg = HardenedServeConfig::new(guard, AuthConfig::new(auth));
    let inner = build_inner_router(
        config,
        graph,
        storage,
        has_token,
        security.mcp_allow_write,
        bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS,
    );
    harden_router(inner, &hardened_cfg)
}

/// Start the HTTP JSON API server and background sync engine until stopped.
pub async fn run(
    config: AppConfig,
    graph: GraphClient,
    storage: Storage,
    opts: ServeOptions,
) -> Result<()> {
    let shared_opts = opts.to_shared();
    // Non-keyless binds always enforce a token (explicit or generated); keyless binds are
    // loopback-only and rejected on non-loopback addresses by `bind_and_serve`.
    let inner = build_inner_router(
        config.clone(),
        graph.clone(),
        storage.clone(),
        !opts.allow_keyless,
        opts.mcp_allow_write,
        opts.mcp_max_output_chars,
    );
    let bound = bind_and_serve(inner, &shared_opts)
        .await
        .context("Failed to start teams HTTP API server")?;

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

    let sync_ctl = sync::spawn_sync_engine(config, graph, storage, event_tx);
    sync_ctl.request(SyncCommand::RefreshConversations);

    let addr = bound.local_addr();
    println!("teams HTTP API listening on http://{addr}");
    // The secret goes to stderr only, once, and only after the port is ours.
    match bound.auth() {
        ServeAuth::GeneratedToken(token) => {
            eprintln!("teams serve: no --token given; generated a bearer token for this session:");
            eprintln!("  {token}");
            eprintln!(
                "  Send it as `Authorization: Bearer <token>` on every route except /health. \
                 Pass --token <SECRET> to choose your own, or --allow-keyless to run without one."
            );
        }
        ServeAuth::Keyless => eprintln!(
            "teams serve: running WITHOUT a bearer token (--allow-keyless). Any local process \
             can read and send Teams messages through this port."
        ),
        ServeAuth::Token(_) => {}
    }

    bound.serve().await.context("HTTP server error")?;
    Ok(())
}

fn path_is_inside(child: &FsPath, parent: &FsPath) -> bool {
    let mut child_parts = child.components();
    for expected in parent.components() {
        let Some(actual) = child_parts.next() else {
            return false;
        };
        let same = if cfg!(windows) {
            actual.as_os_str().to_string_lossy().to_lowercase()
                == expected.as_os_str().to_string_lossy().to_lowercase()
        } else {
            actual == expected
        };
        if !same {
            return false;
        }
    }
    true
}

/// Resolves the directory an API download may write to.
///
/// With a bearer token the caller is equivalent to the local CLI user and `out_dir` is
/// taken as given. Keyless, `out_dir` must stay inside the configured download directory
/// (relative values are joined onto it) unless `TEAMS_SERVE_ALLOW_ANY_OUT_DIR=1` is set.
pub(super) fn resolve_api_out_dir(
    download_dir: &FsPath,
    raw: Option<&str>,
    has_token: bool,
    allow_any_env: Option<&str>,
) -> Result<PathBuf, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(download_dir.to_path_buf());
    };
    let requested = PathBuf::from(raw);
    if has_token || allow_any_env.map(str::trim) == Some("1") {
        return Ok(requested);
    }

    let refuse =
        || ApiError::bad_request("out_dir must be inside the configured download directory");
    let mut has_root = false;
    let mut disk_prefix = false;
    for component in requested.components() {
        match component {
            Component::ParentDir => return Err(refuse()),
            Component::RootDir => has_root = true,
            // UNC, verbatim (`\\?\`) and device paths are refused without touching the
            // filesystem; only a plain drive letter can be compared against the download dir.
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(_) => disk_prefix = true,
                _ => return Err(refuse()),
            },
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    let candidate = if requested.is_absolute() {
        requested
    } else if has_root || disk_prefix {
        // Windows drive-relative (`C:foo`) or root-relative (`\foo`) paths depend on the
        // process's current drive/directory, not on the download directory.
        return Err(refuse());
    } else {
        download_dir.join(requested)
    };

    let canonical_root = canonicalize_existing_ancestor(download_dir);
    let canonical_candidate = canonicalize_existing_ancestor(&candidate);
    if path_is_inside(&canonical_candidate, &canonical_root) {
        Ok(candidate)
    } else {
        Err(refuse())
    }
}

pub(super) async fn with_storage<T, F>(storage: &Storage, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Storage) -> Result<T> + Send + 'static,
{
    let storage = storage.clone();
    tokio::task::spawn_blocking(move || f(&storage))
        .await
        .map_err(|err| anyhow::anyhow!("storage task panicked: {err}"))?
}

pub(super) fn anyhow_api_error(err: anyhow::Error) -> ApiError {
    let msg = format!("{err:#}");
    let code = cli::format::errors::error_code_for_message(&msg);
    let status = match code {
        "not_authenticated" | "token_expired" | "unauthorized" => StatusCode::UNAUTHORIZED,
        "permission_denied" => StatusCode::FORBIDDEN,
        "target_not_found" | "not_found" => StatusCode::NOT_FOUND,
        "conflict" if crate::graph::extract_graph_http_status(&msg) == Some(412) => {
            StatusCode::PRECONDITION_FAILED
        }
        "conflict" => StatusCode::CONFLICT,
        _ => return ApiError::internal(msg),
    };
    ApiError::new(status, code, msg)
}

pub(super) async fn map_graph_error(graph: &GraphClient, err: anyhow::Error) -> ApiError {
    if cli::is_forbidden_error(&err) {
        return anyhow_api_error(cli::wrap_graph_permission_error(graph, err).await);
    }
    anyhow_api_error(err)
}

pub(super) async fn map_target_error(graph: &GraphClient, err: anyhow::Error) -> ApiError {
    let msg = format!("{err:#}");
    let lower = msg.to_ascii_lowercase();
    if lower.contains("target conversation/channel name is empty") {
        ApiError::bad_request(msg)
    } else if lower.contains("ambiguous target") || lower.starts_with("multiple ") {
        ApiError::not_found(msg)
    } else {
        map_graph_error(graph, err).await
    }
}

pub(super) async fn map_download_error(graph: &GraphClient, err: anyhow::Error) -> ApiError {
    let msg = format!("{err:#}");
    let lower = msg.to_ascii_lowercase();
    if lower.contains("message not found") {
        ApiError::not_found(msg)
    } else if lower.contains("has no attachments") || lower.contains("is out of range") {
        ApiError::bad_request(msg)
    } else {
        map_graph_error(graph, err).await
    }
}

pub(super) async fn resolve_target_for_api(
    state: &AppState,
    key: &str,
    offline: bool,
) -> Result<ConversationSummary, ApiError> {
    if offline {
        let key_owned = key.to_string();
        return with_storage(&state.storage, move |s| {
            let cached = s.list_conversations()?;
            resolver::resolve_from_slice(&cached, &key_owned)
        })
        .await
        .map_err(|err| {
            let msg = format!("{err:#}");
            let lower = msg.to_ascii_lowercase();
            if lower.contains("target conversation/channel name is empty") {
                ApiError::bad_request(msg)
            } else if lower.contains("conversation/channel not found")
                || lower.contains("ambiguous target")
                || lower.starts_with("multiple ")
            {
                ApiError::not_found(msg)
            } else {
                ApiError::internal(msg)
            }
        });
    }

    match cli::resolve_target(&state.storage, &state.graph, key, false).await {
        Ok(conv) => Ok(conv),
        Err(err) => Err(map_target_error(&state.graph, err).await),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        user_id: state.graph.my_user_id().map(ToString::to_string),
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// Minimal OpenAPI 3.0 description of every route exposed by `build_router`.
pub fn openapi_document() -> Value {
    let ops: &[(&str, &str, &str)] = &[
        ("/health", "get", "Health check (public)"),
        (
            "/conversations",
            "get",
            "List chats & channels (supports ?limit=100&refresh=true)",
        ),
        ("/chats", "post", "Create a chat"),
        ("/teams", "get", "List joined teams"),
        (
            "/conversations/{key}/messages",
            "get post",
            "Read (supports ?limit=&before=&fetch_older=&offline=) / send messages",
        ),
        (
            "/conversations/{key}/threads/{root_id}",
            "get",
            "Read a channel thread",
        ),
        (
            "/conversations/{key}/messages/{msg_id}/replies",
            "post",
            "Reply to a message",
        ),
        ("/conversations/{key}/files", "post", "Send a file"),
        (
            "/conversations/{key}/messages/{msg_id}/attachments/download",
            "post",
            "Download attachment",
        ),
        (
            "/conversations/{key}/messages/{msg_id}/reactions",
            "post",
            "React to a message",
        ),
        (
            "/conversations/{key}/messages/{msg_id}",
            "patch delete",
            "Edit / delete a message",
        ),
        (
            "/conversations/{key}/read",
            "post",
            "Mark conversation read",
        ),
        ("/conversations/{key}/members", "get", "List members"),
        ("/search", "get", "Search Teams messages"),
        ("/presence", "get post", "Get / set presence"),
        ("/openapi.json", "get", "This OpenAPI document"),
    ];

    let mut paths = serde_json::Map::new();
    for (path, methods, summary) in ops {
        let mut item = serde_json::Map::new();
        for m in methods.split_whitespace() {
            item.insert(
                m.to_string(),
                json!({
                    "summary": summary,
                    "responses": { "200": { "description": "JSON response" } },
                }),
            );
        }
        paths.insert((*path).to_string(), Value::Object(item));
    }

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "teams-cli local HTTP API (Microsoft Teams)",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Every route except GET /health requires `Authorization: Bearer <token>` (the --token value, or the token `teams serve` generates and prints to stderr) unless the server was started with --allow-keyless. Requests with a non-loopback Host (loopback binds) or an Origin that is not an exact --cors-origin value get 403. Raw JSON bodies on attachment download and message delete need Content-Type: application/json (415 otherwise). Keyless, download out_dir must stay inside the configured download directory (400 otherwise).",
        },
        "components": {
            "securitySchemes": {
                "bearerAuth": { "type": "http", "scheme": "bearer" }
            }
        },
        "security": [ { "bearerAuth": [] } ],
        "paths": Value::Object(paths),
    })
}

async fn openapi_spec() -> Json<Value> {
    Json(openapi_document())
}
