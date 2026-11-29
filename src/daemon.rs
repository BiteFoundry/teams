//! Optional ultra-lightweight single-instance background sync daemon (`teams daemon`).

use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use bitefoundry_runtime::{
    constant_time_eq,
    daemon::{
        bind_ipc_listener, cleanup_owned_state_file, cleanup_stale_files, connect_ipc,
        generate_ipc_secret, ipc_json_roundtrip, is_scope_compatible, is_stale_connect_error,
        probe_endpoint_fast, read_json_or_clean, read_limited_line, spawn_detached_self,
        wait_for_file_removal, write_json_line, write_json_line_with_timeout,
        write_secret_file_atomic, AttachedClientGuard, DaemonPaths, FastProbeResult, IpcStream,
        IpcTransportConfig, StartupLockGuard, DEFAULT_IPC_CONNECT_TIMEOUT,
        DEFAULT_STARTUP_POLL_INTERVAL, DEFAULT_STARTUP_WAIT_TIMEOUT, DEFAULT_STOP_POLL_INTERVAL,
        DEFAULT_STOP_WAIT_TIMEOUT, DEFAULT_TUI_CONNECT_TIMEOUT,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::BufReader,
    sync::{broadcast, mpsc, watch},
};

use crate::{
    auth::AuthManager,
    config::AppConfig,
    graph::GraphClient,
    models::{CoreEvent, POLL_RETRY_SUMMARY},
    storage::Storage,
    sync::{self, FocusTarget, SyncCommand, SyncController},
};

const BROADCAST_CAPACITY: usize = 256;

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

/// Handle returned when a TUI client attaches to a live background sync daemon.
pub struct TuiDaemonConnection {
    pub sync_ctrl: SyncController,
    pub events_rx: mpsc::UnboundedReceiver<CoreEvent>,
    pub status: DaemonStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct DaemonRuntimeInfo {
    pid: u32,
    version: String,
    transport: String,
    endpoint: String,
    secret: String,
    user_id: Option<String>,
    started_at_unix: u64,
    started_at: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientFrame {
    secret: String,
    op: ClientOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientOp {
    Status,
    Nudge {
        cmd: Option<SyncCommand>,
        focus: Option<FocusTarget>,
    },
    Shutdown,
    Subscribe,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientStreamCmd {
    Command(SyncCommand),
    SetFocus(FocusTarget),
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum ServerFrame {
    Status(DaemonStatus),
    Ack { ok: bool, error: Option<String> },
    Subscribed(DaemonStatus),
    Event(CoreEvent),
    Pong,
    Error { message: String },
}

#[derive(Debug, Default)]
struct SharedSyncStatus {
    sync_busy: bool,
    sync_summary: String,
    last_sync_at: Option<String>,
    last_error: Option<String>,
}

struct DaemonSharedState {
    pid: u32,
    version: String,
    transport: String,
    endpoint: String,
    user_id: Option<String>,
    secret: String,
    started_instant: Instant,
    attached_clients: Arc<AtomicUsize>,
    sync_status: Mutex<SharedSyncStatus>,
}

impl DaemonSharedState {
    fn new(info: &DaemonRuntimeInfo, started_instant: Instant) -> Self {
        Self {
            pid: info.pid,
            version: info.version.clone(),
            transport: info.transport.clone(),
            endpoint: info.endpoint.clone(),
            user_id: info.user_id.clone(),
            secret: info.secret.clone(),
            started_instant,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            sync_status: Mutex::new(SharedSyncStatus::default()),
        }
    }

    fn snapshot_status(&self) -> DaemonStatus {
        let guard = self
            .sync_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        DaemonStatus {
            running: true,
            pid: Some(self.pid),
            version: Some(self.version.clone()),
            transport: Some(self.transport.clone()),
            endpoint: Some(self.endpoint.clone()),
            user_id: self.user_id.clone(),
            uptime_secs: Some(self.started_instant.elapsed().as_secs()),
            attached_clients: self.attached_clients.load(Ordering::SeqCst),
            sync_busy: guard.sync_busy,
            sync_summary: guard.sync_summary.clone(),
            last_sync_at: guard.last_sync_at.clone(),
            last_error: guard.last_error.clone(),
        }
    }

    fn apply_event(&self, ev: &CoreEvent) {
        let mut guard = self
            .sync_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match ev {
            CoreEvent::SyncStateChanged { busy, summary } => {
                guard.sync_busy = *busy;
                guard.sync_summary = summary.clone();
            }
            CoreEvent::ConversationsUpdated(_) | CoreEvent::MessagesUpdated { .. } => {
                guard.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
                guard.last_error = None;
            }
            CoreEvent::SyncError(err) => {
                guard.last_error = Some(err.clone());
            }
            _ => {}
        }
    }
}

fn cleanup_stale_runtime(paths: &DaemonPaths, info: Option<&DaemonRuntimeInfo>) {
    cleanup_stale_files(
        paths,
        info.map(|i| i.transport.as_str()),
        info.map(|i| i.endpoint.as_str()),
    );
}

async fn ipc_roundtrip(
    paths: &DaemonPaths,
    op: ClientOp,
    timeout: Duration,
) -> Result<Option<ServerFrame>> {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(None);
    };
    let req = ClientFrame {
        secret: info.secret.clone(),
        op,
    };
    let ipc_cfg = ipc_transport_config();
    match ipc_json_roundtrip::<ClientFrame, ServerFrame>(
        &ipc_cfg,
        &info.transport,
        &info.endpoint,
        &req,
        timeout,
    )
    .await
    {
        Ok(ServerFrame::Error { .. }) => Ok(None),
        Ok(frame) => Ok(Some(frame)),
        Err(err) => {
            if is_stale_connect_error(&err) {
                cleanup_stale_runtime(paths, Some(&info));
            }
            Ok(None)
        }
    }
}

/// Fast (<0.5ms) local check whether a live daemon state file exists for `expected_user_id` (if known).
pub fn is_daemon_alive_fast(_cfg: &AppConfig, expected_user_id: Option<&str>) -> bool {
    is_daemon_alive_fast_at(&current_daemon_paths(), expected_user_id)
}

fn is_daemon_alive_fast_at(paths: &DaemonPaths, expected_user_id: Option<&str>) -> bool {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return false;
    };
    if info.version != env!("CARGO_PKG_VERSION") {
        return false;
    }
    if !is_scope_compatible(expected_user_id, info.user_id.as_deref()) {
        return false;
    }

    match probe_endpoint_fast(&ipc_transport_config(), &info.transport, &info.endpoint) {
        FastProbeResult::Alive => true,
        FastProbeResult::Stale => {
            cleanup_stale_runtime(paths, Some(&info));
            false
        }
        FastProbeResult::BusyOrTransient => false,
    }
}

/// Queries live daemon status over IPC (cleaning up stale state files if unreachable).
pub async fn query_daemon_status(_cfg: &AppConfig) -> Result<DaemonStatus> {
    query_daemon_status_at(&current_daemon_paths()).await
}

async fn query_daemon_status_at(paths: &DaemonPaths) -> Result<DaemonStatus> {
    match ipc_roundtrip(paths, ClientOp::Status, DEFAULT_IPC_CONNECT_TIMEOUT).await? {
        Some(ServerFrame::Status(status)) => Ok(status),
        _ => Ok(DaemonStatus::default()),
    }
}

/// Ensures the background daemon process is running, spawning `<current_exe> daemon run` detached if needed.
/// A daemon of another version, or one signed in as an account other than `expected_user_id`
/// (when both are known), is stopped and replaced.
pub async fn ensure_daemon_started(
    cfg: &AppConfig,
    expected_user_id: Option<&str>,
) -> Result<DaemonStatus> {
    ensure_daemon_started_at(cfg, &current_daemon_paths(), expected_user_id).await
}

/// Whether a running daemon can serve this process: same version, and the same account when
/// both sides know theirs.
fn running_daemon_is_reusable(status: &DaemonStatus, expected_user_id: Option<&str>) -> bool {
    status.running
        && status.version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
        && is_scope_compatible(expected_user_id, status.user_id.as_deref())
}

async fn ensure_daemon_started_at(
    cfg: &AppConfig,
    paths: &DaemonPaths,
    expected_user_id: Option<&str>,
) -> Result<DaemonStatus> {
    let status = query_daemon_status_at(paths).await?;
    if status.running {
        if running_daemon_is_reusable(&status, expected_user_id) {
            return Ok(status);
        }
        let _ = stop_daemon_at(paths).await?;
    }

    let mut child = spawn_detached_self(["daemon", "run"])?;
    let deadline = Instant::now() + DEFAULT_STARTUP_WAIT_TIMEOUT;
    while Instant::now() < deadline {
        let status = query_daemon_status_at(paths).await?;
        if status.running {
            return Ok(status);
        }
        if let Ok(Some(exit)) = child.try_wait() {
            if !exit.success() {
                if let Ok(auth) = AuthManager::new(cfg.clone()) {
                    if auth.current_tokens().await.is_none() {
                        bail!("Not logged in. Run 'teams login' first.");
                    }
                }
                bail!("Background daemon exited unexpectedly (exit: {exit})");
            }
        }
        tokio::time::sleep(DEFAULT_STARTUP_POLL_INTERVAL).await;
    }

    let final_status = query_daemon_status_at(paths).await?;
    if final_status.running {
        return Ok(final_status);
    }
    bail!("Background daemon startup timed out (3s)")
}

/// Gracefully stops the running background daemon over IPC, if running.
pub async fn stop_daemon(_cfg: &AppConfig) -> Result<bool> {
    stop_daemon_at(&current_daemon_paths()).await
}

/// Stops the running daemon when it is signed in as an account other than `user_id`, e.g.
/// after `teams login` switched accounts. A daemon whose account is unknown is left alone.
pub async fn stop_daemon_if_other_user(_cfg: &AppConfig, user_id: &str) -> Result<bool> {
    stop_daemon_if_other_user_at(&current_daemon_paths(), user_id).await
}

async fn stop_daemon_if_other_user_at(paths: &DaemonPaths, user_id: &str) -> Result<bool> {
    let status = query_daemon_status_at(paths).await?;
    if !status.running || is_scope_compatible(Some(user_id), status.user_id.as_deref()) {
        return Ok(false);
    }
    stop_daemon_at(paths).await
}

async fn stop_daemon_at(paths: &DaemonPaths) -> Result<bool> {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(false);
    };

    let ack = ipc_roundtrip(paths, ClientOp::Shutdown, DEFAULT_IPC_CONNECT_TIMEOUT).await?;
    let was_running = matches!(ack, Some(ServerFrame::Ack { ok: true, .. }));
    if !was_running {
        cleanup_stale_runtime(paths, Some(&info));
        return Ok(false);
    }

    let _ = wait_for_file_removal(
        &paths.state_file,
        DEFAULT_STOP_WAIT_TIMEOUT,
        DEFAULT_STOP_POLL_INTERVAL,
    )
    .await;
    cleanup_stale_runtime(paths, Some(&info));
    Ok(true)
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
    match ipc_roundtrip(
        paths,
        ClientOp::Nudge { cmd, focus },
        DEFAULT_IPC_CONNECT_TIMEOUT,
    )
    .await?
    {
        Some(ServerFrame::Ack { ok, .. }) => Ok(ok),
        _ => Ok(false),
    }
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
    let info = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file)?;
    if info.version != env!("CARGO_PKG_VERSION") {
        return None;
    }
    if !is_scope_compatible(expected_user_id, info.user_id.as_deref()) {
        return None;
    }

    let ipc_cfg = ipc_transport_config();
    let stream = match connect_ipc(
        &ipc_cfg,
        &info.transport,
        &info.endpoint,
        DEFAULT_TUI_CONNECT_TIMEOUT,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            if is_stale_connect_error(&err) {
                cleanup_stale_runtime(paths, Some(&info));
            }
            return None;
        }
    };

    let (read_half, mut write_half) = tokio::io::split(stream);
    let subscribe_frame = ClientFrame {
        secret: info.secret,
        op: ClientOp::Subscribe,
    };
    if write_json_line_with_timeout(
        &mut write_half,
        &subscribe_frame,
        DEFAULT_TUI_CONNECT_TIMEOUT,
    )
    .await
    .is_err()
    {
        return None;
    }

    let mut reader = BufReader::new(read_half);
    let initial_status =
        match tokio::time::timeout(DEFAULT_TUI_CONNECT_TIMEOUT, read_limited_line(&mut reader))
            .await
        {
            Ok(Ok(Some(raw))) => match serde_json::from_str::<ServerFrame>(&raw) {
                Ok(ServerFrame::Subscribed(status)) => status,
                _ => return None,
            },
            _ => return None,
        };

    let (focus_tx, mut focus_rx) = watch::channel(FocusTarget::default());
    let (nudge_tx, mut nudge_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let (events_tx, events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl = SyncController::from_channels(focus_tx, nudge_tx, false);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = events_tx.closed() => break,
                changed = focus_rx.changed() => {
                    match changed {
                        Ok(()) => {
                            let focus = focus_rx.borrow_and_update().clone();
                            if write_json_line(&mut write_half, &ClientStreamCmd::SetFocus(focus))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                maybe_cmd = nudge_rx.recv() => {
                    match maybe_cmd {
                        // Never kill the shared background daemon when a single TUI client closes.
                        Some(SyncCommand::Shutdown) => continue,
                        Some(cmd) => {
                            if write_json_line(&mut write_half, &ClientStreamCmd::Command(cmd))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                line = read_limited_line(&mut reader) => {
                    match line {
                        Ok(Some(raw)) => {
                            match serde_json::from_str::<ServerFrame>(&raw) {
                                Ok(ServerFrame::Event(ev)) => {
                                    if events_tx.send(ev).is_err() {
                                        break;
                                    }
                                }
                                Ok(ServerFrame::Pong) => {}
                                Ok(ServerFrame::Error { .. }) | Err(_) => break,
                                Ok(_) => {}
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
    });

    Some(TuiDaemonConnection {
        sync_ctrl,
        events_rx,
        status: initial_status,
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
    mut engine_event_rx: mpsc::UnboundedReceiver<CoreEvent>,
    enable_signals: bool,
) -> Result<()> {
    let lock_guard = StartupLockGuard::acquire(&paths.lock_file).await?;
    if query_daemon_status_at(&paths).await?.running {
        sync_ctrl.request(SyncCommand::Shutdown);
        return Ok(());
    }

    let mut bound = bind_ipc_listener(&ipc_transport_config(), &paths.dir).await?;
    let now = chrono::Utc::now();
    let info = DaemonRuntimeInfo {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        transport: bound.transport,
        endpoint: bound.endpoint,
        secret: generate_ipc_secret(),
        user_id,
        started_at_unix: now.timestamp().max(0) as u64,
        started_at: now.to_rfc3339(),
    };
    let serialized = serde_json::to_vec_pretty(&info)?;
    if let Err(err) = write_secret_file_atomic(&paths.state_file, &serialized) {
        cleanup_owned_state_file::<DaemonRuntimeInfo, _>(
            &paths,
            &info.secret,
            |i| &i.secret,
            bound.unix_socket_path.as_deref(),
        );
        sync_ctrl.request(SyncCommand::Shutdown);
        return Err(err);
    }
    drop(lock_guard);

    let shared = Arc::new(DaemonSharedState::new(&info, Instant::now()));
    let (broadcast_tx, _) = broadcast::channel::<CoreEvent>(BROADCAST_CAPACITY);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let fanout_shared = Arc::clone(&shared);
    let fanout_tx = broadcast_tx.clone();
    let mut fanout_shutdown = shutdown_rx.clone();
    let fanout_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = fanout_shutdown.changed() => {
                    if *fanout_shutdown.borrow() {
                        break;
                    }
                }
                maybe_ev = engine_event_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => {
                            fanout_shared.apply_event(&ev);
                            let _ = fanout_tx.send(ev);
                        }
                        None => break,
                    }
                }
            }
        }
    });

    let mut ctrl_c_fut = if enable_signals {
        Some(Box::pin(tokio::signal::ctrl_c()))
    } else {
        None
    };

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = async {
                if let Some(fut) = ctrl_c_fut.as_mut() {
                    let _ = fut.await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if ctrl_c_fut.is_some() => {
                let _ = shutdown_tx.send(true);
                break;
            }
            accept_res = bound.listener.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let conn_shared = Arc::clone(&shared);
                        let conn_storage = storage.clone();
                        let conn_ctrl = sync_ctrl.clone();
                        let conn_broadcast = broadcast_tx.clone();
                        let conn_shutdown_tx = shutdown_tx.clone();
                        let conn_shutdown_rx = shutdown_rx.clone();
                        tokio::spawn(async move {
                            let _ = handle_client_connection(
                                stream,
                                conn_shared,
                                conn_storage,
                                conn_ctrl,
                                conn_broadcast,
                                conn_shutdown_tx,
                                conn_shutdown_rx,
                            )
                            .await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        }
    }

    cleanup_owned_state_file::<DaemonRuntimeInfo, _>(
        &paths,
        &info.secret,
        |i| &i.secret,
        bound.unix_socket_path.as_deref(),
    );
    sync_ctrl.request(SyncCommand::Shutdown);
    fanout_handle.abort();
    Ok(())
}

async fn handle_client_connection(
    stream: IpcStream,
    shared: Arc<DaemonSharedState>,
    storage: Storage,
    sync_ctrl: SyncController,
    broadcast_tx: broadcast::Sender<CoreEvent>,
    shutdown_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let Some(first_line) = read_limited_line(&mut reader).await? else {
        return Ok(());
    };
    let Ok(frame) = serde_json::from_str::<ClientFrame>(&first_line) else {
        let _ = write_json_line(
            &mut write_half,
            &ServerFrame::Error {
                message: "invalid_frame".into(),
            },
        )
        .await;
        return Ok(());
    };

    if !constant_time_eq(frame.secret.as_bytes(), shared.secret.as_bytes()) {
        let _ = write_json_line(
            &mut write_half,
            &ServerFrame::Error {
                message: "unauthorized".into(),
            },
        )
        .await;
        return Ok(());
    }

    match frame.op {
        ClientOp::Status => {
            let status = shared.snapshot_status();
            write_json_line(&mut write_half, &ServerFrame::Status(status)).await?;
        }
        ClientOp::Nudge { cmd, focus } => {
            if let Some(f) = focus {
                sync_ctrl.set_focus(f.target, f.thread_root_id);
            }
            if let Some(c) = cmd {
                if !matches!(c, SyncCommand::Shutdown) {
                    sync_ctrl.request(c);
                }
            }
            write_json_line(
                &mut write_half,
                &ServerFrame::Ack {
                    ok: true,
                    error: None,
                },
            )
            .await?;
        }
        ClientOp::Shutdown => {
            let _ = shutdown_tx.send(true);
            write_json_line(
                &mut write_half,
                &ServerFrame::Ack {
                    ok: true,
                    error: None,
                },
            )
            .await?;
        }
        ClientOp::Subscribe => {
            let reset_ctrl = sync_ctrl.clone();
            let _guard =
                AttachedClientGuard::acquire_with_callback(&shared.attached_clients, move || {
                    reset_ctrl.set_focus(None, None);
                    reset_ctrl.reset_window_focus();
                });
            sync_ctrl.notify_activity();
            let mut broadcast_rx = broadcast_tx.subscribe();
            let status = shared.snapshot_status();
            write_json_line(&mut write_half, &ServerFrame::Subscribed(status)).await?;

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    line = read_limited_line(&mut reader) => {
                        match line {
                            Ok(Some(raw)) => {
                                match serde_json::from_str::<ClientStreamCmd>(&raw) {
                                    Ok(ClientStreamCmd::Command(cmd)) => {
                                        if !matches!(cmd, SyncCommand::Shutdown) {
                                            sync_ctrl.request(cmd);
                                        }
                                    }
                                    Ok(ClientStreamCmd::SetFocus(focus)) => {
                                        sync_ctrl.set_focus(focus.target, focus.thread_root_id);
                                    }
                                    Ok(ClientStreamCmd::Ping) => {
                                        if write_json_line(&mut write_half, &ServerFrame::Pong).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                    ev_res = broadcast_rx.recv() => {
                        match ev_res {
                            Ok(ev) => {
                                if write_json_line(&mut write_half, &ServerFrame::Event(ev)).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let st = storage.clone();
                                if let Ok(Ok(convs)) = tokio::task::spawn_blocking(move || st.list_conversations()).await {
                                    let ev = CoreEvent::ConversationsUpdated(convs);
                                    if write_json_line(&mut write_half, &ServerFrame::Event(ev)).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ConversationKind, ConversationSummary, ConversationTarget};
    use bitefoundry_runtime::daemon::{
        fast_probe_error_proves_stale, DEFAULT_FAST_TCP_PROBE_TIMEOUT, DEFAULT_MAX_IPC_FRAME_BYTES,
    };
    use std::io;
    use tokio::{io::AsyncBufReadExt, net::TcpListener};

    struct TestDaemonHarness {
        _dir: tempfile::TempDir,
        paths: DaemonPaths,
        focus_rx: watch::Receiver<FocusTarget>,
        nudge_rx: mpsc::UnboundedReceiver<SyncCommand>,
        engine_event_tx: mpsc::UnboundedSender<CoreEvent>,
        handle: Option<tokio::task::JoinHandle<Result<()>>>,
    }

    impl TestDaemonHarness {
        async fn start(user_id: Option<&str>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = daemon_paths(dir.path());
            let (focus_tx, focus_rx) = watch::channel(FocusTarget::default());
            let (nudge_tx, nudge_rx) = mpsc::unbounded_channel::<SyncCommand>();
            let (engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
            let sync_ctrl = SyncController::from_channels(focus_tx, nudge_tx, true);

            let task_paths = paths.clone();
            let uid = user_id.map(str::to_string);
            let storage = Storage::open_in_memory().unwrap();
            let handle = tokio::spawn(async move {
                run_daemon_with_engine(task_paths, uid, storage, sync_ctrl, engine_event_rx, false)
                    .await
            });

            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if paths.state_file.exists() && is_daemon_alive_fast_at(&paths, user_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }

            Self {
                _dir: dir,
                paths,
                focus_rx,
                nudge_rx,
                engine_event_tx,
                handle: Some(handle),
            }
        }

        async fn wait_exit(&mut self) -> Result<()> {
            if let Some(handle) = self.handle.take() {
                handle.await??;
            }
            Ok(())
        }
    }

    impl Drop for TestDaemonHarness {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                handle.abort();
            }
        }
    }

    #[tokio::test]
    async fn daemon_lifecycle_status_and_graceful_shutdown() {
        let mut harness = TestDaemonHarness::start(Some("user-1")).await;

        assert!(is_daemon_alive_fast_at(&harness.paths, Some("user-1")));
        assert!(is_daemon_alive_fast_at(&harness.paths, None));
        assert!(!is_daemon_alive_fast_at(&harness.paths, Some("other-user")));

        let status = query_daemon_status_at(&harness.paths).await.unwrap();
        assert!(status.running);
        assert_eq!(status.pid, Some(std::process::id()));
        assert_eq!(status.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(status.user_id.as_deref(), Some("user-1"));
        assert_eq!(status.attached_clients, 0);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&harness.paths.state_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let stopped = stop_daemon_at(&harness.paths).await.unwrap();
        assert!(stopped);
        harness.wait_exit().await.unwrap();

        assert!(!harness.paths.state_file.exists());
        assert!(!is_daemon_alive_fast_at(&harness.paths, Some("user-1")));
        let after = query_daemon_status_at(&harness.paths).await.unwrap();
        assert!(!after.running);
    }

    #[tokio::test]
    async fn daemon_rejects_wrong_secret_token() {
        let mut harness = TestDaemonHarness::start(Some("user-sec")).await;
        let info = read_json_or_clean::<DaemonRuntimeInfo>(&harness.paths.state_file).unwrap();
        assert_eq!(info.secret.len(), 64);

        let stream = connect_ipc(
            &ipc_transport_config(),
            &info.transport,
            &info.endpoint,
            Duration::from_millis(500),
        )
        .await
        .unwrap();
        let (read_half, mut write_half) = tokio::io::split(stream);
        let bad_frame = ClientFrame {
            secret: "0".repeat(64),
            op: ClientOp::Status,
        };
        write_json_line(&mut write_half, &bad_frame).await.unwrap();

        let mut lines = BufReader::new(read_half).lines();
        let resp_line = lines.next_line().await.unwrap().unwrap();
        let resp: ServerFrame = serde_json::from_str(&resp_line).unwrap();
        assert!(matches!(resp, ServerFrame::Error { ref message } if message == "unauthorized"));

        let status = query_daemon_status_at(&harness.paths).await.unwrap();
        assert!(status.running);

        assert!(stop_daemon_at(&harness.paths).await.unwrap());
        harness.wait_exit().await.unwrap();
    }

    #[tokio::test]
    async fn tui_attach_broadcast_and_disconnect_keeps_daemon_alive() {
        let mut harness = TestDaemonHarness::start(Some("user-tui")).await;
        let cfg = AppConfig::default();

        let mut conn = try_connect_tui_at(&cfg, &harness.paths, Some("user-tui"))
            .await
            .expect("should attach to running daemon");
        assert!(conn.status.running);
        assert_eq!(conn.status.attached_clients, 1);

        let first_cmd = tokio::time::timeout(Duration::from_secs(1), harness.nudge_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first_cmd, SyncCommand::NotifyUserActivity));

        let live_status = query_daemon_status_at(&harness.paths).await.unwrap();
        assert_eq!(live_status.attached_clients, 1);

        conn.sync_ctrl.request(SyncCommand::RefreshConversations);
        let forwarded_cmd = tokio::time::timeout(Duration::from_secs(1), harness.nudge_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(forwarded_cmd, SyncCommand::RefreshConversations));

        conn.sync_ctrl.set_focus(
            Some(ConversationTarget::Chat {
                chat_id: "chat-42".to_string(),
            }),
            Some("root-1".to_string()),
        );
        tokio::time::timeout(Duration::from_secs(1), harness.focus_rx.changed())
            .await
            .unwrap()
            .unwrap();
        let focus = harness.focus_rx.borrow().clone();
        assert_eq!(
            focus.target,
            Some(ConversationTarget::Chat {
                chat_id: "chat-42".to_string()
            })
        );
        assert_eq!(focus.thread_root_id.as_deref(), Some("root-1"));

        harness
            .engine_event_tx
            .send(CoreEvent::SyncStateChanged {
                busy: true,
                summary: "Syncing".to_string(),
            })
            .unwrap();
        harness
            .engine_event_tx
            .send(CoreEvent::ConversationsUpdated(vec![ConversationSummary {
                conv_key: "chat:chat-42".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "chat-42".to_string(),
                },
                kind: ConversationKind::OneOnOne,
                team_id: None,
                team_name: None,
                title: "Test Chat".to_string(),
                topic: None,
                unread_count: 1,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: None,
                last_msg_preview: Some("hello".to_string()),
                last_updated_at: None,
                pinned: false,
                peer_user_id: None,
                web_url: None,
            }]))
            .unwrap();

        let ev1 = tokio::time::timeout(Duration::from_secs(1), conn.events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ev1,
            CoreEvent::SyncStateChanged { busy: true, .. }
        ));

        let ev2 = tokio::time::timeout(Duration::from_secs(1), conn.events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev2, CoreEvent::ConversationsUpdated(ref items) if items.len() == 1));

        let updated_status = query_daemon_status_at(&harness.paths).await.unwrap();
        assert!(updated_status.sync_busy);
        assert_eq!(updated_status.sync_summary, "Syncing");
        assert!(updated_status.last_sync_at.is_some());

        conn.sync_ctrl.request(SyncCommand::Shutdown);
        drop(conn);

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut detached = false;
        while Instant::now() < deadline {
            let st = query_daemon_status_at(&harness.paths).await.unwrap();
            if st.running && st.attached_clients == 0 {
                detached = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(detached, "daemon should remain running with 0 clients");
        assert!(
            harness.focus_rx.borrow().target.is_none(),
            "focus must be cleared when last TUI client detaches"
        );

        assert!(
            nudge_daemon_at(&harness.paths, Some(SyncCommand::SyncActiveNow), None)
                .await
                .unwrap()
        );
        let nudged = tokio::time::timeout(Duration::from_secs(1), harness.nudge_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(nudged, SyncCommand::SyncActiveNow));

        assert!(stop_daemon_at(&harness.paths).await.unwrap());
        harness.wait_exit().await.unwrap();
    }

    #[tokio::test]
    async fn stale_daemon_json_is_auto_cleaned_by_probe_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let paths = daemon_paths(dir.path());

        let dead_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };

        let stale = DaemonRuntimeInfo {
            pid: 999_999,
            version: env!("CARGO_PKG_VERSION").to_string(),
            transport: "tcp".to_string(),
            endpoint: format!("127.0.0.1:{dead_port}"),
            secret: "a".repeat(64),
            user_id: Some("stale-user".to_string()),
            started_at_unix: 1_700_000_000,
            started_at: "2023-11-14T22:13:20Z".to_string(),
        };
        write_secret_file_atomic(
            &paths.state_file,
            &serde_json::to_vec_pretty(&stale).unwrap(),
        )
        .unwrap();
        assert!(paths.state_file.exists());

        let refused = std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{dead_port}").parse().unwrap(),
            DEFAULT_FAST_TCP_PROBE_TIMEOUT,
        )
        .err()
        .is_some_and(|e| fast_probe_error_proves_stale(&e));
        assert!(!is_daemon_alive_fast_at(&paths, Some("stale-user")));
        assert_eq!(paths.state_file.exists(), !refused);

        write_secret_file_atomic(
            &paths.state_file,
            &serde_json::to_vec_pretty(&stale).unwrap(),
        )
        .unwrap();
        assert!(paths.state_file.exists());

        let status = query_daemon_status_at(&paths).await.unwrap();
        assert!(!status.running);
        assert!(!paths.state_file.exists());

        write_secret_file_atomic(&paths.state_file, b"{corrupt json").unwrap();
        assert!(!is_daemon_alive_fast_at(&paths, None));
        assert!(!paths.state_file.exists());
    }

    #[test]
    fn regression_teams_31_only_a_refused_fast_probe_removes_the_state_file() {
        use std::io::{Error, ErrorKind};
        assert!(fast_probe_error_proves_stale(&Error::from(
            ErrorKind::ConnectionRefused
        )));
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::WouldBlock,
            ErrorKind::Interrupted,
            ErrorKind::Other,
        ] {
            assert!(
                !fast_probe_error_proves_stale(&Error::from(kind)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn regression_teams_14_daemon_reuse_requires_same_account() {
        let status = |user: Option<&str>| DaemonStatus {
            running: true,
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            user_id: user.map(str::to_string),
            ..DaemonStatus::default()
        };
        assert!(running_daemon_is_reusable(
            &status(Some("user-1")),
            Some("user-1")
        ));
        assert!(!running_daemon_is_reusable(
            &status(Some("user-1")),
            Some("user-2")
        ));
        assert!(running_daemon_is_reusable(&status(Some("user-1")), None));
        assert!(running_daemon_is_reusable(&status(None), Some("user-2")));
        let mut old = status(Some("user-1"));
        old.version = Some("0.0.1".to_string());
        assert!(!running_daemon_is_reusable(&old, Some("user-1")));
        assert!(!running_daemon_is_reusable(&DaemonStatus::default(), None));
    }

    #[tokio::test]
    async fn regression_teams_14_login_as_other_account_stops_daemon() {
        let mut harness = TestDaemonHarness::start(Some("user-1")).await;

        assert!(!stop_daemon_if_other_user_at(&harness.paths, "user-1")
            .await
            .unwrap());
        assert!(
            query_daemon_status_at(&harness.paths)
                .await
                .unwrap()
                .running
        );

        assert!(stop_daemon_if_other_user_at(&harness.paths, "user-2")
            .await
            .unwrap());
        harness.wait_exit().await.unwrap();
        assert!(!harness.paths.state_file.exists());
        assert!(
            !query_daemon_status_at(&harness.paths)
                .await
                .unwrap()
                .running
        );

        assert!(!stop_daemon_if_other_user_at(&harness.paths, "user-2")
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn single_instance_guard_exits_cleanly_when_already_running() {
        let mut harness = TestDaemonHarness::start(Some("user-dup")).await;

        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (nudge_tx, _nudge_rx) = mpsc::unbounded_channel();
        let (_ev_tx, ev_rx) = mpsc::unbounded_channel();
        let dup_ctrl = SyncController::from_channels(focus_tx, nudge_tx, true);

        let dup_res = run_daemon_with_engine(
            harness.paths.clone(),
            Some("user-dup".into()),
            Storage::open_in_memory().unwrap(),
            dup_ctrl,
            ev_rx,
            false,
        )
        .await;
        assert!(dup_res.is_ok());

        assert!(
            query_daemon_status_at(&harness.paths)
                .await
                .unwrap()
                .running
        );

        assert!(stop_daemon_at(&harness.paths).await.unwrap());
        harness.wait_exit().await.unwrap();
    }

    #[tokio::test]
    async fn ipc_roundtrip_preserves_state_file_on_read_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let paths = daemon_paths(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap().to_string();

        let stall_server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
                drop(stream);
            }
        });

        let info = DaemonRuntimeInfo {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            transport: "tcp".to_string(),
            endpoint,
            secret: "b".repeat(64),
            user_id: Some("slow-user".to_string()),
            started_at_unix: 1_700_000_000,
            started_at: "2023-11-14T22:13:20Z".to_string(),
        };
        write_secret_file_atomic(
            &paths.state_file,
            &serde_json::to_vec_pretty(&info).unwrap(),
        )
        .unwrap();

        let resp = ipc_roundtrip(&paths, ClientOp::Status, Duration::from_millis(80))
            .await
            .unwrap();
        assert!(resp.is_none());
        assert!(
            paths.state_file.exists(),
            "read timeout must NOT delete live daemon.json"
        );

        stall_server.abort();
    }

    #[tokio::test]
    async fn read_limited_line_rejects_oversized_frame() {
        let oversized = vec![b'x'; DEFAULT_MAX_IPC_FRAME_BYTES + 16];
        let mut reader = BufReader::new(std::io::Cursor::new(oversized));
        let err = read_limited_line(&mut reader).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let valid = b"{\"ok\":true}\n{\"ok\":false}\n";
        let mut valid_reader = BufReader::new(std::io::Cursor::new(valid));
        assert_eq!(
            read_limited_line(&mut valid_reader)
                .await
                .unwrap()
                .as_deref(),
            Some("{\"ok\":true}")
        );
        assert_eq!(
            read_limited_line(&mut valid_reader)
                .await
                .unwrap()
                .as_deref(),
            Some("{\"ok\":false}")
        );
        assert_eq!(read_limited_line(&mut valid_reader).await.unwrap(), None);
    }

    #[test]
    fn core_event_messages_updated_ipc_serde_compat() {
        let legacy_json = r#"{"type":"event","data":{"MessagesUpdated":{"conv_key":"chat:c1","parent_msg_id":null,"messages":[],"notify_candidate":null}}}"#;
        let legacy_frame: ServerFrame = serde_json::from_str(legacy_json).unwrap();
        match legacy_frame {
            ServerFrame::Event(CoreEvent::MessagesUpdated {
                conv_key,
                parent_msg_id,
                messages,
                notify_candidate,
                changed_msg_ids,
            }) => {
                assert_eq!(conv_key, "chat:c1");
                assert!(parent_msg_id.is_none());
                assert!(messages.is_empty());
                assert!(notify_candidate.is_none());
                assert_eq!(changed_msg_ids, None);
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        let snapshot_frame = ServerFrame::Event(CoreEvent::MessagesUpdated {
            conv_key: "chat:c1".to_string(),
            parent_msg_id: None,
            messages: Vec::new(),
            notify_candidate: None,
            changed_msg_ids: None,
        });
        let snapshot_json = serde_json::to_string(&snapshot_frame).unwrap();
        assert!(!snapshot_json.contains("changed_msg_ids"));

        let inc_frame = ServerFrame::Event(CoreEvent::MessagesUpdated {
            conv_key: "chat:c1".to_string(),
            parent_msg_id: None,
            messages: Vec::new(),
            notify_candidate: None,
            changed_msg_ids: Some(vec!["m42".to_string()]),
        });
        let inc_json = serde_json::to_string(&inc_frame).unwrap();
        assert!(inc_json.contains("\"changed_msg_ids\":[\"m42\"]"));
        let decoded: ServerFrame = serde_json::from_str(&inc_json).unwrap();
        match decoded {
            ServerFrame::Event(CoreEvent::MessagesUpdated {
                changed_msg_ids, ..
            }) => {
                assert_eq!(changed_msg_ids, Some(vec!["m42".to_string()]));
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}
