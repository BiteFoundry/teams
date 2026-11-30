use super::*;
use std::io;
use std::time::{Duration, Instant};

use crate::models::{ConversationKind, ConversationSummary, ConversationTarget};
use bitefoundry_runtime::daemon::{
    connect_ipc, fast_probe_error_proves_stale, ipc_roundtrip, read_json_or_clean,
    read_limited_line, write_json_line, write_secret_file_atomic, AuthenticatedRequest,
    DaemonRequest, DaemonResponse, DaemonRuntimeInfo, DEFAULT_FAST_TCP_PROBE_TIMEOUT,
    DEFAULT_MAX_IPC_FRAME_BYTES,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    sync::watch,
};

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
    let bad_frame = AuthenticatedRequest::<SyncCommand, FocusTarget> {
        secret: "0".repeat(64),
        request: DaemonRequest::Status,
    };
    write_json_line(&mut write_half, &bad_frame).await.unwrap();

    let mut lines = BufReader::new(read_half).lines();
    let resp_line = lines.next_line().await.unwrap().unwrap();
    let resp: DaemonResponse<CoreEvent> = serde_json::from_str(&resp_line).unwrap();
    assert!(matches!(resp, DaemonResponse::Error { ref message } if message == "unauthorized"));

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
        scope: Some("stale-user".to_string()),
        started_at_unix: 1_700_000_000,
        started_at: "2023-11-14T22:13:20Z".to_string(),
        extra: serde_json::Value::Null,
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
        scope: Some("slow-user".to_string()),
        started_at_unix: 1_700_000_000,
        started_at: "2023-11-14T22:13:20Z".to_string(),
        extra: serde_json::Value::Null,
    };
    write_secret_file_atomic(
        &paths.state_file,
        &serde_json::to_vec_pretty(&info).unwrap(),
    )
    .unwrap();

    let resp = ipc_roundtrip::<(), (), ()>(
        &paths,
        &ipc_transport_config(),
        DaemonRequest::Status,
        Duration::from_millis(80),
    )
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
    let legacy_frame: DaemonResponse<CoreEvent> = serde_json::from_str(legacy_json).unwrap();
    match legacy_frame {
        DaemonResponse::Event(CoreEvent::MessagesUpdated {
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

    let snapshot_frame = DaemonResponse::Event(CoreEvent::MessagesUpdated {
        conv_key: "chat:c1".to_string(),
        parent_msg_id: None,
        messages: Vec::new(),
        notify_candidate: None,
        changed_msg_ids: None,
    });
    let snapshot_json = serde_json::to_string(&snapshot_frame).unwrap();
    assert!(!snapshot_json.contains("changed_msg_ids"));

    let inc_frame = DaemonResponse::Event(CoreEvent::MessagesUpdated {
        conv_key: "chat:c1".to_string(),
        parent_msg_id: None,
        messages: Vec::new(),
        notify_candidate: None,
        changed_msg_ids: Some(vec!["m42".to_string()]),
    });
    let inc_json = serde_json::to_string(&inc_frame).unwrap();
    assert!(inc_json.contains("\"changed_msg_ids\":[\"m42\"]"));
    let decoded: DaemonResponse<CoreEvent> = serde_json::from_str(&inc_json).unwrap();
    match decoded {
        DaemonResponse::Event(CoreEvent::MessagesUpdated {
            changed_msg_ids, ..
        }) => {
            assert_eq!(changed_msg_ids, Some(vec!["m42".to_string()]));
        }
        other => panic!("unexpected frame: {other:?}"),
    }
}
