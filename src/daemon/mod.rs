//! Optional ultra-lightweight single-instance background sync daemon (`teams daemon`)
//! backed by `bitefoundry_runtime::daemon`.

use std::path::Path;

use anyhow::{bail, Result};
use bitefoundry_runtime::daemon::{
    ensure_daemon_started_with_exit_handler, is_daemon_alive_fast_at as rt_is_daemon_alive_fast_at,
    nudge_daemon_at as rt_nudge_daemon_at, query_daemon_status_at as rt_query_daemon_status_at,
    stop_daemon_at as rt_stop_daemon_at, stop_daemon_if_incompatible_scope_at,
    try_connect_tui_at as rt_try_connect_tui_at, DaemonBackend, DaemonBindOutcome, DaemonHost,
    DaemonHostConfig, DaemonPaths, DaemonStartConfig, DaemonStatus as RuntimeDaemonStatus,
    IpcTransportConfig, ScopeMatchPolicy, SyncStatusSnapshot, TuiConnectOptions,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{
    auth::AuthManager,
    config::AppConfig,
    graph::GraphClient,
    models::{CoreEvent, POLL_RETRY_SUMMARY},
    storage::Storage,
    sync::{self, FocusTarget, SyncCommand, SyncController},
};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub transport: Option<String>,
    pub endpoint: Option<String>,
    pub user_id: Option<String>,
    pub uptime_secs: Option<u64>,
    pub attached_clients: usize,
    pub sync_busy: bool,
    pub sync_summary: String,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
}

impl From<RuntimeDaemonStatus> for DaemonStatus {
    fn from(s: RuntimeDaemonStatus) -> Self {
        Self {
            running: s.running,
            pid: s.pid,
            version: s.version,
            transport: s.transport,
            endpoint: s.endpoint,
            user_id: s.scope,
            uptime_secs: s.uptime_secs,
            attached_clients: s.attached_clients,
            sync_busy: s.sync_busy,
            sync_summary: s.sync_summary,
            last_sync_at: s.last_sync_at,
            last_error: s.last_error,
        }
    }
}

/// Handle returned when a TUI client attaches to a live background sync daemon.
pub struct TuiDaemonConnection {
    pub sync_ctrl: SyncController,
    pub events_rx: mpsc::UnboundedReceiver<CoreEvent>,
    pub status: DaemonStatus,
}

fn daemon_paths(dir: &Path) -> DaemonPaths {
    DaemonPaths::prefixed(dir, "")
}

fn current_daemon_paths() -> DaemonPaths {
    daemon_paths(&crate::config::config_dir())
}

fn ipc_transport_config() -> IpcTransportConfig {
    IpcTransportConfig::new("teams-cli", "daemon.sock").with_windows_named_pipe(false)
}

struct TeamsDaemonBackend {
    storage: Storage,
    sync_ctrl: SyncController,
}

impl DaemonBackend<SyncCommand, FocusTarget, CoreEvent> for TeamsDaemonBackend {
    fn on_command(&self, cmd: SyncCommand) -> std::result::Result<(), String> {
        if !matches!(cmd, SyncCommand::Shutdown) {
            self.sync_ctrl.request(cmd);
        }
        Ok(())
    }

    fn on_focus(&self, _client_id: Option<u64>, focus: FocusTarget) {
        self.sync_ctrl.set_focus(focus.target, focus.thread_root_id);
    }

    fn apply_event_to_status(&self, ev: &CoreEvent, status: &mut SyncStatusSnapshot) {
        match ev {
            CoreEvent::SyncStateChanged { busy, summary } => {
                status.sync_busy = *busy;
                status.sync_summary = summary.clone();
            }
            CoreEvent::ConversationsUpdated(_) | CoreEvent::MessagesUpdated { .. } => {
                status.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
                status.last_error = None;
            }
            CoreEvent::SyncError(err) => {
                status.last_error = Some(err.clone());
            }
            _ => {}
        }
    }

    fn on_client_attached(&self, _client_id: u64, _status: &RuntimeDaemonStatus) -> Vec<CoreEvent> {
        self.sync_ctrl.notify_activity();
        Vec::new()
    }

    fn on_client_detached(&self, _client_id: u64, remaining_clients: usize) {
        if remaining_clients == 0 {
            self.sync_ctrl.set_focus(None, None);
            self.sync_ctrl.reset_window_focus();
            let storage = self.storage.clone();
            tokio::task::spawn_blocking(move || storage.shrink_memory());
        }
    }

    fn on_subscriber_lagged(&self, _skipped: u64) -> Vec<CoreEvent> {
        match self.storage.list_conversations() {
            Ok(convs) => vec![CoreEvent::ConversationsUpdated(convs)],
            Err(_) => Vec::new(),
        }
    }

    fn on_shutdown(&self) {
        self.sync_ctrl.request(SyncCommand::Shutdown);
    }
}

/// Fast (<0.5ms) local check whether a live daemon state file exists for `expected_user_id` (if known).
pub fn is_daemon_alive_fast(_cfg: &AppConfig, expected_user_id: Option<&str>) -> bool {
    is_daemon_alive_fast_at(&current_daemon_paths(), expected_user_id)
}

fn is_daemon_alive_fast_at(paths: &DaemonPaths, expected_user_id: Option<&str>) -> bool {
    rt_is_daemon_alive_fast_at(
        paths,
        &ipc_transport_config(),
        Some(env!("CARGO_PKG_VERSION")),
        expected_user_id,
        ScopeMatchPolicy::Permissive,
    )
}

/// Queries live daemon status over IPC (cleaning up stale state files if unreachable).
pub async fn query_daemon_status(_cfg: &AppConfig) -> Result<DaemonStatus> {
    query_daemon_status_at(&current_daemon_paths()).await
}

async fn query_daemon_status_at(paths: &DaemonPaths) -> Result<DaemonStatus> {
    Ok(DaemonStatus::from(
        rt_query_daemon_status_at(paths, &ipc_transport_config()).await?,
    ))
}

/// Ensures the background daemon process is running, spawning `<current_exe> daemon run` detached if needed.
/// A daemon of another version, or one signed in as an account other than `expected_user_id`
/// (when both are known), is stopped and replaced.
pub async fn ensure_daemon_started(
    cfg: &AppConfig,
    expected_user_id: Option<&str>,
) -> Result<DaemonStatus> {
    ensure_daemon_started_at(cfg, &current_daemon_paths(), expected_user_id, false).await
}

/// [`ensure_daemon_started`] for a daemon started on the user's behalf by the TUI or a CLI
/// command; it exits after 20 minutes without attached clients.
pub async fn ensure_daemon_auto_started(
    cfg: &AppConfig,
    expected_user_id: Option<&str>,
) -> Result<DaemonStatus> {
    ensure_daemon_started_at(cfg, &current_daemon_paths(), expected_user_id, true).await
}

#[cfg(test)]
fn running_daemon_is_reusable(status: &DaemonStatus, expected_user_id: Option<&str>) -> bool {
    status.running
        && status.version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
        && ScopeMatchPolicy::Permissive.matches(expected_user_id, status.user_id.as_deref())
}

async fn ensure_daemon_started_at(
    cfg: &AppConfig,
    paths: &DaemonPaths,
    expected_user_id: Option<&str>,
    auto: bool,
) -> Result<DaemonStatus> {
    let mut start_cfg = DaemonStartConfig::new()
        .with_expected_version(env!("CARGO_PKG_VERSION"))
        .with_expected_scope(expected_user_id.map(str::to_string))
        .with_scope_policy(ScopeMatchPolicy::Permissive);
    if auto {
        start_cfg = start_cfg.auto_spawned();
    }
    let cfg_clone = cfg.clone();
    let status = ensure_daemon_started_with_exit_handler(
        paths,
        &ipc_transport_config(),
        &start_cfg,
        move |_exit| async move {
            if let Ok(auth) = AuthManager::new(cfg_clone) {
                if auth.current_tokens().await.is_none() {
                    return Some("Not logged in. Run 'teams login' first.".to_string());
                }
            }
            None
        },
    )
    .await?;
    Ok(DaemonStatus::from(status))
}

/// Gracefully stops the running background daemon over IPC, if running.
pub async fn stop_daemon(_cfg: &AppConfig) -> Result<bool> {
    stop_daemon_at(&current_daemon_paths()).await
}

async fn stop_daemon_at(paths: &DaemonPaths) -> Result<bool> {
    rt_stop_daemon_at(paths, &ipc_transport_config()).await
}

/// Stops the running daemon when it is signed in as an account other than `user_id`, e.g.
/// after `teams login` switched accounts. A daemon whose account is unknown is left alone.
pub async fn stop_daemon_if_other_user(_cfg: &AppConfig, user_id: &str) -> Result<bool> {
    stop_daemon_if_other_user_at(&current_daemon_paths(), user_id).await
}

async fn stop_daemon_if_other_user_at(paths: &DaemonPaths, user_id: &str) -> Result<bool> {
    stop_daemon_if_incompatible_scope_at(
        paths,
        &ipc_transport_config(),
        user_id,
        ScopeMatchPolicy::Permissive,
    )
    .await
}

/// Sends a single fire-and-forget `SyncCommand` (or optional focus update) to the running daemon.
pub async fn nudge_daemon(
    _cfg: &AppConfig,
    cmd: Option<SyncCommand>,
    focus: Option<FocusTarget>,
) -> Result<bool> {
    nudge_daemon_at(&current_daemon_paths(), cmd, focus).await
}

async fn nudge_daemon_at(
    paths: &DaemonPaths,
    cmd: Option<SyncCommand>,
    focus: Option<FocusTarget>,
) -> Result<bool> {
    rt_nudge_daemon_at(paths, &ipc_transport_config(), cmd, focus).await
}

/// Attempts to attach a TUI session to a running daemon, returning a forwarding `SyncController` and live `CoreEvent` stream.
pub async fn try_connect_tui(
    cfg: &AppConfig,
    expected_user_id: Option<&str>,
) -> Option<TuiDaemonConnection> {
    try_connect_tui_at(cfg, &current_daemon_paths(), expected_user_id).await
}

async fn try_connect_tui_at(
    _cfg: &AppConfig,
    paths: &DaemonPaths,
    expected_user_id: Option<&str>,
) -> Option<TuiDaemonConnection> {
    let opts = TuiConnectOptions::new()
        .with_version(env!("CARGO_PKG_VERSION"))
        .with_scope(expected_user_id)
        .with_scope_policy(ScopeMatchPolicy::Permissive);
    let client = rt_try_connect_tui_at::<SyncCommand, FocusTarget, CoreEvent>(
        paths,
        &ipc_transport_config(),
        &opts,
    )
    .await?;
    let channels = client.into_channels(FocusTarget::default(), |cmd| {
        !matches!(cmd, SyncCommand::Shutdown)
    });
    let sync_ctrl = SyncController::from_channels(channels.focus_tx, channels.cmd_tx, false);
    Some(TuiDaemonConnection {
        sync_ctrl,
        events_rx: channels.events_rx,
        status: DaemonStatus::from(channels.status),
    })
}

/// Runs the background sync daemon in the foreground until a `Shutdown` RPC or Ctrl+C arrives.
pub async fn run_daemon_foreground(cfg: AppConfig) -> Result<()> {
    let auth = AuthManager::new(cfg.clone())?;
    let Some(tokens) = auth.current_tokens().await else {
        bail!("Not logged in. Run 'teams login' first.");
    };
    let user_id = tokens.user_id.clone();
    let storage = Storage::open(&crate::config::db_path(user_id.as_deref()))?;
    let mut graph = GraphClient::new(cfg.clone(), auth)?;
    if let Some(ref uid) = user_id {
        graph = graph.with_my_user_id(uid.clone());
    }

    let paths = current_daemon_paths();
    run_daemon_inner(cfg, paths, graph, storage, user_id, true, true).await
}

async fn run_daemon_inner(
    cfg: AppConfig,
    paths: DaemonPaths,
    graph: GraphClient,
    storage: Storage,
    user_id: Option<String>,
    run_bootstrap: bool,
    enable_signals: bool,
) -> Result<()> {
    let (engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl =
        sync::spawn_sync_engine(cfg, graph.clone(), storage.clone(), engine_event_tx.clone());

    if run_bootstrap {
        let boot_graph = graph;
        let boot_storage = storage.clone();
        let boot_tx = engine_event_tx.clone();
        tokio::spawn(async move {
            run_initial_bootstrap(boot_graph, boot_storage, boot_tx).await;
        });
    }

    run_daemon_with_engine(
        paths,
        user_id,
        storage,
        sync_ctrl,
        engine_event_rx,
        enable_signals,
    )
    .await
}

async fn run_initial_bootstrap(
    graph: GraphClient,
    storage: Storage,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
) {
    let _ = event_tx.send(CoreEvent::SyncStateChanged {
        busy: true,
        summary: "Initial sync...".to_string(),
    });

    match sync::bootstrap_conversations(&graph, &storage).await {
        Ok(()) => {
            let st_convs = storage.clone();
            if let Ok(Ok(convs)) =
                tokio::task::spawn_blocking(move || st_convs.list_conversations()).await
            {
                let _ = event_tx.send(CoreEvent::ConversationsUpdated(convs));
            }
            let st_teams = storage.clone();
            if let Ok(Ok(teams)) = tokio::task::spawn_blocking(move || st_teams.list_teams()).await
            {
                let _ = event_tx.send(CoreEvent::TeamsUpdated(teams));
            }
            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                busy: false,
                summary: "Idle".to_string(),
            });
        }
        Err(_) => {
            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                busy: false,
                summary: POLL_RETRY_SUMMARY.to_string(),
            });
        }
    }
}

async fn run_daemon_with_engine(
    paths: DaemonPaths,
    user_id: Option<String>,
    storage: Storage,
    sync_ctrl: SyncController,
    engine_event_rx: mpsc::UnboundedReceiver<CoreEvent>,
    enable_signals: bool,
) -> Result<()> {
    let host_cfg = DaemonHostConfig::new(paths, ipc_transport_config(), env!("CARGO_PKG_VERSION"))
        .with_scope(user_id)
        .with_signals(enable_signals)
        .with_idle_shutdown_after(bitefoundry_runtime::daemon::auto_spawn_idle_shutdown());
    let backend = TeamsDaemonBackend {
        storage,
        sync_ctrl: sync_ctrl.clone(),
    };
    match DaemonHost::<SyncCommand, FocusTarget, CoreEvent, TeamsDaemonBackend>::try_bind(
        host_cfg, backend,
    )
    .await?
    {
        DaemonBindOutcome::AlreadyRunning(_) => {
            sync_ctrl.request(SyncCommand::Shutdown);
            Ok(())
        }
        DaemonBindOutcome::Bound(host) => host.serve_with_events(engine_event_rx).await,
    }
}
