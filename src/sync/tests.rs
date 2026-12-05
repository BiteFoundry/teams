use super::*;
use crate::auth::{AuthManager, StoredTokens};
use crate::config::AppConfig;
use crate::models::{
    ConversationKind, ConversationSummary, CoreEvent, TeamSummary, POLL_RETRY_SUMMARY,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

fn chat_summary(id: &str, last_msg_id: Option<&str>, updated: Option<&str>) -> ConversationSummary {
    let target = ConversationTarget::Chat {
        chat_id: id.to_string(),
    };
    ConversationSummary {
        conv_key: target.conv_key(),
        target,
        kind: ConversationKind::OneOnOne,
        team_id: None,
        team_name: None,
        title: format!("Chat {id}"),
        topic: None,
        unread_count: 0,
        last_read_at: None,
        last_msg_id: last_msg_id.map(str::to_string),
        last_msg_author: None,
        last_msg_preview: None,
        last_updated_at: updated.map(str::to_string),
        pinned: false,
        peer_user_id: None,
        web_url: None,
    }
}

fn sample_msg(conv_key: &str, msg_id: &str, created_at: &str) -> MessageItem {
    MessageItem {
        msg_key: MessageItem::make_msg_key(conv_key, msg_id),
        conv_key: conv_key.to_string(),
        msg_id: msg_id.to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: Some("u2".to_string()),
        author_name: "Alice".to_string(),
        is_me: false,
        created_at: created_at.to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: "<p>message</p>".to_string(),
        body_plain: "message".to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    }
}

#[test]
fn test_collect_dirty_chat_ids_and_notification_candidate() {
    let fresh = vec![
        chat_summary("c1", Some("m2"), Some("2026-11-15T10:05:00Z")),
        chat_summary("c2", Some("m1"), Some("2026-11-15T09:00:00Z")),
        chat_summary("c3", Some("m9"), Some("2026-11-15T11:00:00Z")),
    ];
    let mut cached = HashMap::new();
    cached.insert(
        "chat:c1".to_string(),
        chat_summary("c1", Some("m1"), Some("2026-11-15T10:00:00Z")),
    );
    cached.insert(
        "chat:c2".to_string(),
        chat_summary("c2", Some("m1"), Some("2026-11-15T09:00:00Z")),
    );

    let dirty = collect_dirty_chat_ids(&fresh, &cached);
    assert_eq!(dirty, vec!["c1".to_string(), "c3".to_string()]);

    let mut msg_other = sample_msg("chat:c1", "m2", "2026-11-15T10:05:00Z");
    msg_other.body_plain = "New\nmessage".to_string();
    let cand = build_notification_candidate("chat:c1", "Alice", &[msg_other.clone()]).unwrap();
    assert_eq!(cand.sender, "Alice");
    assert_eq!(cand.preview, "New message");

    let mut msg_me = msg_other;
    msg_me.is_me = true;
    assert!(build_notification_candidate("chat:c1", "Alice", &[msg_me]).is_none());
}

#[tokio::test]
async fn test_spawn_sync_engine_controller_and_shutdown() {
    let config = AppConfig::default();
    let auth = AuthManager::new(config.clone()).unwrap();
    let graph = GraphClient::new(config.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_sync_engine(config, graph, storage, event_tx);
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c1".to_string(),
        }),
        None,
    );
    ctrl.request(SyncCommand::Shutdown);
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn test_spawn_sync_engine_two_lane_routing_and_drop_shutdown() {
    let config = AppConfig::default();
    let auth = AuthManager::new(config.clone()).unwrap();
    let graph = GraphClient::new(config.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_sync_engine(config, graph, storage, event_tx);

    // Coalesce rapid focus switches and verify both lanes process commands without deadlocking
    ctrl.request(SyncCommand::RefreshConversations);
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c-first".to_string(),
        }),
        None,
    );
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c-latest".to_string(),
        }),
        None,
    );
    ctrl.request(SyncCommand::SyncActiveNow);

    // Wait briefly for Background Poll Lane to emit SyncStateChanged and Fast Lane to process
    let mut saw_conv_refresh_state = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), event_rx.recv()).await {
            Ok(Some(CoreEvent::SyncStateChanged { summary, .. }))
                if summary.contains("conversations") =>
            {
                saw_conv_refresh_state = true;
                break;
            }
            Ok(Some(_)) => continue,
            _ => break,
        }
    }
    assert!(saw_conv_refresh_state);

    // Dropping controller closes nudge_tx + focus_tx and shuts down both lanes cleanly
    drop(ctrl);
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while event_rx.recv().await.is_some() {}
    })
    .await;
    assert!(
        closed.is_ok(),
        "both sync lanes should terminate when controller is dropped"
    );
}

#[test]
fn test_idle_backoff_multiplier_and_immediate_activity_reset() {
    assert_eq!(idle_multiplier(Duration::from_secs(0)), 1);
    assert_eq!(idle_multiplier(Duration::from_secs(119)), 1);
    assert_eq!(idle_multiplier(Duration::from_secs(120)), 4);
    assert_eq!(idle_multiplier(Duration::from_secs(599)), 4);
    assert_eq!(idle_multiplier(Duration::from_secs(600)), 10);
    assert_eq!(idle_multiplier(Duration::from_secs(1_800)), 10);

    let epoch = Instant::now();
    let state = SyncSharedState::with_epoch(epoch);
    let mut tracker = PeriodicBackoffTracker::default();

    // Active (< 120s): every tick runs (1x)
    let (idle, seq) = state.idle_snapshot(epoch + Duration::from_secs(30));
    assert!(tracker.on_tick(idle, seq));
    assert!(tracker.on_tick(idle, seq));

    // Idle (120s .. 600s): 4x — skips 3 out of 4 ticks
    let (idle_4x, seq_4x) = state.idle_snapshot(epoch + Duration::from_secs(150));
    let results_4x: Vec<bool> = (0..8).map(|_| tracker.on_tick(idle_4x, seq_4x)).collect();
    assert_eq!(
        results_4x,
        vec![false, false, false, true, false, false, false, true]
    );

    // Deep idle (>= 600s): 10x — skips 9 out of 10 ticks
    let mut deep_tracker = PeriodicBackoffTracker::default();
    let (idle_10x, seq_10x) = state.idle_snapshot(epoch + Duration::from_secs(600));
    let results_10x: Vec<bool> = (0..20)
        .map(|_| deep_tracker.on_tick(idle_10x, seq_10x))
        .collect();
    let expected_10x: Vec<bool> = (1..=20).map(|i| i % 10 == 0).collect();
    assert_eq!(results_10x, expected_10x);

    // User activity arrives at 610s -> immediate reset to 1x active!
    state.record_activity(epoch + Duration::from_secs(610));
    let (idle_after, seq_after) = state.idle_snapshot(epoch + Duration::from_secs(611));
    assert_eq!(idle_multiplier(idle_after), 1);
    assert!(deep_tracker.on_tick(idle_after, seq_after));
    assert!(tracker.on_tick(idle_after, seq_after));
}

#[tokio::test]
async fn test_sync_controller_activity_and_shutdown_cleanly() {
    let config = AppConfig::default();
    let auth = AuthManager::new(config.clone()).unwrap();
    let graph = GraphClient::new(config.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_sync_engine(config, graph, storage, event_tx);
    ctrl.notify_activity();
    ctrl.request(SyncCommand::Shutdown);

    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while event_rx.recv().await.is_some() {}
    })
    .await;
    assert!(closed.is_ok());
}

#[test]
fn test_maybe_shrink_on_idle_transition_state_machine() {
    let storage = Storage::open_in_memory().unwrap();
    let mut was_idle = false;

    // Active duration stays false
    maybe_shrink_on_idle(
        Duration::from_secs(IDLE_THRESHOLD_SECS - 1),
        &mut was_idle,
        &storage,
    );
    assert!(!was_idle);

    // Crossing threshold sets was_idle = true and runs shrink_memory
    maybe_shrink_on_idle(
        Duration::from_secs(IDLE_THRESHOLD_SECS),
        &mut was_idle,
        &storage,
    );
    assert!(was_idle);

    // Staying idle keeps was_idle = true
    maybe_shrink_on_idle(
        Duration::from_secs(DEEP_IDLE_THRESHOLD_SECS),
        &mut was_idle,
        &storage,
    );
    assert!(was_idle);

    // Returning to active resets was_idle = false
    maybe_shrink_on_idle(Duration::from_secs(5), &mut was_idle, &storage);
    assert!(!was_idle);
}

#[test]
fn test_initial_history_and_chats_list_cursor_preservation() {
    let storage = Storage::open_in_memory().unwrap();
    let conv_key = "chat:c1";
    let msgs = vec![
        sample_msg(conv_key, "m1", "2026-11-15T09:00:00Z"),
        sample_msg(conv_key, "m2", "2026-11-15T10:00:00Z"),
    ];

    // 1) Initial save with nextLink records delta_link + oldest_msg_ts
    let next_url = "https://graph.microsoft.com/v1.0/chats/c1/messages?$skiptoken=page2";
    save_initial_history_cursor_if_absent(&storage, conv_key, &msgs, Some(next_url.to_string()))
        .unwrap();
    let saved = storage
        .get_sync_cursor(&SyncCursor::history_scope(conv_key))
        .unwrap()
        .unwrap();
    assert_eq!(saved.delta_link.as_deref(), Some(next_url));
    assert_eq!(saved.oldest_msg_ts.as_deref(), Some("2026-11-15T09:00:00Z"));
    assert!(!saved.is_history_eof());

    // 2) Subsequent sync must NOT overwrite an existing deeper history cursor
    let deeper_cursor = SyncCursor {
        scope_key: SyncCursor::history_scope(conv_key),
        delta_link: Some(
            "https://graph.microsoft.com/v1.0/chats/c1/messages?$skiptoken=page3".to_string(),
        ),
        oldest_msg_ts: Some("2026-11-10T00:00:00Z".to_string()),
        synced_at: "2026-11-15T10:05:00Z".to_string(),
    };
    storage.save_sync_cursor(&deeper_cursor).unwrap();
    save_initial_history_cursor_if_absent(&storage, conv_key, &msgs, None).unwrap();
    let preserved = storage
        .get_sync_cursor(&SyncCursor::history_scope(conv_key))
        .unwrap()
        .unwrap();
    assert_eq!(preserved.delta_link, deeper_cursor.delta_link);
    assert_eq!(preserved.oldest_msg_ts, deeper_cursor.oldest_msg_ts);

    // 3) Conversation with no nextLink records HISTORY_EOF immediately
    let eof_key = "chat:c-eof";
    save_initial_history_cursor_if_absent(&storage, eof_key, &msgs, None).unwrap();
    let eof_cursor = storage
        .get_sync_cursor(&SyncCursor::history_scope(eof_key))
        .unwrap()
        .unwrap();
    assert!(eof_cursor.is_history_eof());
    assert_eq!(
        eof_cursor.oldest_msg_ts.as_deref(),
        Some(SyncCursor::HISTORY_EOF)
    );

    // 4) CHATS_LIST_SCOPE saves initial next_link and does not overwrite existing cursor
    let chats_next = "https://graph.microsoft.com/v1.0/me/chats?$skiptoken=chats2";
    save_initial_chats_list_cursor(&storage, Some(chats_next.to_string())).unwrap();
    let chats_cursor = storage
        .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)
        .unwrap()
        .unwrap();
    assert_eq!(chats_cursor.delta_link.as_deref(), Some(chats_next));
    assert!(!chats_cursor.is_history_eof());

    save_initial_chats_list_cursor(&storage, None).unwrap();
    let chats_preserved = storage
        .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)
        .unwrap()
        .unwrap();
    assert_eq!(chats_preserved.delta_link.as_deref(), Some(chats_next));
}

#[tokio::test]
async fn test_sync_active_focus_and_channel_history_record_history_cursor() {
    use axum::{routing::get, Json, Router};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1.0");

    let app = Router::new()
        .route(
            "/v1.0/chats/c1/messages",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{
                        "id": "m1",
                        "createdDateTime": "2026-11-16T09:00:00Z",
                        "messageType": "message",
                        "importance": "normal",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "text", "content": "Hello" }
                    }]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{
                        "id": "cm1",
                        "createdDateTime": "2026-11-16T09:05:00Z",
                        "messageType": "message",
                        "importance": "normal",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "text", "content": "Channel post" }
                    }]
                }))
            }),
        );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: base_url,
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "test-tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();

    let focus = FocusTarget {
        target: Some(ConversationTarget::Chat {
            chat_id: "c1".to_string(),
        }),
        thread_root_id: None,
    };
    sync_active_focus(&focus, &graph, &storage, &event_tx)
        .await
        .unwrap();
    assert!(storage
        .get_sync_cursor(&SyncCursor::history_scope("chat:c1"))
        .unwrap()
        .is_some());

    sync_channel_history("t1", "ch1", &graph, &storage, &event_tx)
        .await
        .unwrap();
    assert!(storage
        .get_sync_cursor(&SyncCursor::history_scope("chan:t1:ch1"))
        .unwrap()
        .is_some());

    server.abort();
}

#[test]
fn test_classify_sync_error_and_expired_delta() {
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/me/presence): 403 Forbidden [Authorization_RequestDenied]"
        )),
        SyncErrorKind::Forbidden403
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!("AclCheckFailed on channel")),
        SyncErrorKind::Forbidden403
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!("Insufficient privileges")),
        SyncErrorKind::Forbidden403
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/me/chats): 401 Unauthorized"
        )),
        SyncErrorKind::Unauthorized401
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Token expired (exp: 123, auth_mode=env_token)"
        )),
        SyncErrorKind::Unauthorized401
    );
    // URL containing "403" must not misclassify a 500 response as 403 Forbidden.
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/chats/19:403abc/messages): 500 Internal Server Error"
        )),
        SyncErrorKind::Transient
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!("request timed out")),
        SyncErrorKind::Transient
    );
    // A "403"/"401" in the error body or a message id does not reclassify another status.
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/chats/c1/messages/1700000403123): 500 Internal Server Error [generalException] request 403401 failed"
        )),
        SyncErrorKind::Transient
    );
    // Context added in front of the Graph error keeps the status parseable.
    assert_eq!(
        classify_sync_error(
            &anyhow::anyhow!(
                "Graph API error (GET https://graph.microsoft.com/v1.0/me/chats): 403 Forbidden"
            )
            .context("refresh failed")
        ),
        SyncErrorKind::Forbidden403
    );

    // 404 is its own class, decided by the response status only.
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/teams/t1/channels/c1/messages/delta): 404 Not Found [NotFound] channel was deleted"
        )),
        SyncErrorKind::NotFound404
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!(
            "Graph API error (GET https://graph.microsoft.com/v1.0/chats/19:404abc/messages/1700000404123): 500 Internal Server Error [generalException] request 404 failed"
        )),
        SyncErrorKind::Transient
    );
    assert_eq!(
        classify_sync_error(&anyhow::anyhow!("Failed to parse message 404 of the page")),
        SyncErrorKind::Transient
    );

    assert!(is_expired_delta_error(&anyhow::anyhow!(
        "Graph API error (GET https://graph.microsoft.com/v1.0/teams/t1/channels/c1/messages/delta): 410 Gone [resyncRequired]"
    )));
    assert!(is_expired_delta_error(&anyhow::anyhow!(
        "400 Bad Request [syncStateNotFound]"
    )));
    assert!(!is_expired_delta_error(&anyhow::anyhow!("403 Forbidden")));
    assert!(!is_expired_delta_error(&anyhow::anyhow!(
        "401 Unauthorized"
    )));
    assert!(!is_expired_delta_error(&anyhow::anyhow!(
        "429 Too Many Requests"
    )));
}

#[test]
fn test_error_backoff_state_exponential_jitter_and_recovery() {
    assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 1, 1.0), 2_000);
    assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 6, 1.0), 64_000);
    assert_eq!(
        ErrorBackoffState::compute_backoff_ms(10_000, 10, 1.0),
        300_000
    );
    let jittered = ErrorBackoffState::compute_backoff_ms(1_000, 1, 0.8);
    assert_eq!(jittered, 1_600);

    let mut backoff = ErrorBackoffState::new(1_000);
    let t0 = Instant::now();
    assert!(!backoff.is_degraded());
    assert!(backoff.record_transient_failure(t0));
    assert!(backoff.is_degraded());
    assert!(backoff.is_backed_off(t0));
    // Subsequent failure stays degraded without re-emitting transition.
    assert!(!backoff.record_transient_failure(t0 + Duration::from_secs(5)));
    assert!(backoff.record_success());
    assert!(!backoff.is_degraded());
    assert!(!backoff.is_backed_off(t0));
}

#[tokio::test]
async fn test_channel_delta_fallback_respects_error_kind_and_preserves_cursor() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    let delta_mode = Arc::new(AtomicUsize::new(0)); // 0=403, 1=429, 2=410, 3=ok_no_link
    let fallback_hits = Arc::new(AtomicUsize::new(0));

    let dm = Arc::clone(&delta_mode);
    let fh = Arc::clone(&fallback_hits);

    let app = Router::new()
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/delta",
            get(move || {
                let dm = Arc::clone(&dm);
                async move {
                    match dm.load(Ordering::SeqCst) {
                        0 => (
                            StatusCode::FORBIDDEN,
                            Json(serde_json::json!({ "error": { "code": "Forbidden", "message": "Denied" } })),
                        ),
                        1 => (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(serde_json::json!({ "error": { "code": "TooManyRequests", "message": "Throttled" } })),
                        ),
                        2 => (
                            StatusCode::GONE,
                            Json(serde_json::json!({ "error": { "code": "resyncRequired", "message": "Expired" } })),
                        ),
                        _ => (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "value": [{
                                    "id": "cm-delta",
                                    "createdDateTime": "2026-11-16T09:10:00Z",
                                    "messageType": "message",
                                    "importance": "normal",
                                    "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                    "body": { "contentType": "text", "content": "Delta msg" }
                                }]
                            })),
                        ),
                    }
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages",
            get(move || {
                let fh = Arc::clone(&fh);
                async move {
                    fh.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "value": [{
                                "id": "cm-fallback",
                                "createdDateTime": "2026-11-16T09:05:00Z",
                                "messageType": "message",
                                "importance": "normal",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "text", "content": "Fallback post" }
                            }]
                        })),
                    )
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();

    let focus = FocusTarget {
        target: Some(ConversationTarget::Channel {
            team_id: "t1".to_string(),
            channel_id: "ch1".to_string(),
        }),
        thread_root_id: None,
    };

    // 403 must NOT trigger list_messages_page fallback.
    delta_mode.store(0, Ordering::SeqCst);
    let err_403 = sync_active_focus(&focus, &graph, &storage, &event_tx)
        .await
        .unwrap_err();
    assert_eq!(classify_sync_error(&err_403), SyncErrorKind::Forbidden403);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 0);

    // 410 resyncRequired MUST trigger list_messages_page fallback and clear stale delta_link.
    storage
        .save_sync_cursor(&SyncCursor {
            scope_key: "chan:t1:ch1".to_string(),
            delta_link: Some(format!(
                "http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta?state=stale"
            )),
            oldest_msg_ts: None,
            synced_at: "2026-11-16T09:00:00Z".to_string(),
        })
        .unwrap();
    delta_mode.store(2, Ordering::SeqCst);
    sync_active_focus(&focus, &graph, &storage, &event_tx)
        .await
        .unwrap();
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 1);
    assert!(storage
        .get_sync_cursor("chan:t1:ch1")
        .unwrap()
        .unwrap()
        .delta_link
        .is_none());

    // Ok with new_delta_link = None must preserve an existing delta_link.
    let keep_url = format!("http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta?state=keep");
    storage
        .save_sync_cursor(&SyncCursor {
            scope_key: "chan:t1:ch1".to_string(),
            delta_link: Some(keep_url.clone()),
            oldest_msg_ts: None,
            synced_at: "2026-11-16T09:00:00Z".to_string(),
        })
        .unwrap();
    delta_mode.store(3, Ordering::SeqCst);
    sync_active_focus(&focus, &graph, &storage, &event_tx)
        .await
        .unwrap();
    assert_eq!(
        storage
            .get_sync_cursor("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .delta_link
            .as_deref(),
        Some(keep_url.as_str())
    );

    server.abort();
}

#[tokio::test]
async fn test_quiet_background_poll_403_circuit_breaker_and_transient_retry_spinner() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    let c403_hits = Arc::new(AtomicUsize::new(0));
    let c500_hits = Arc::new(AtomicUsize::new(0));

    let h403 = Arc::clone(&c403_hits);
    let h500 = Arc::clone(&c500_hits);

    let app = Router::new()
        .route(
            "/v1.0/chats/c403/messages",
            get(move || {
                let h403 = Arc::clone(&h403);
                async move {
                    h403.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({ "error": { "code": "Forbidden", "message": "No access" } })),
                    )
                }
            }),
        )
        .route(
            "/v1.0/chats/c500/messages",
            get(move || {
                let h500 = Arc::clone(&h500);
                async move {
                    let n = h500.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::json!({ "error": { "code": "InternalServerError", "message": "Boom" } })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "value": [{
                                    "id": "m1",
                                    "createdDateTime": "2026-11-16T09:00:00Z",
                                    "messageType": "message",
                                    "importance": "normal",
                                    "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                    "body": { "contentType": "text", "content": "Recovered" }
                                }]
                            })),
                        )
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        active_poll_ms: 250,
        chat_poll_ms: 60_000,
        channel_poll_ms: 60_000,
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let ctrl = spawn_sync_engine(cfg, graph, storage, event_tx);

    // 1) Focus on 403 room: hit once, circuit-breaker skips subsequent 250ms ticks, zero SyncError/POLL_RETRY_SUMMARY.
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c403".to_string(),
        }),
        None,
    );
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(c403_hits.load(Ordering::SeqCst), 1);

    // Explicit SyncActiveNow clears restricted_convs and tries once more (still 403 -> stops again).
    ctrl.request(SyncCommand::SyncActiveNow);
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(c403_hits.load(Ordering::SeqCst), 2);

    // 2) Focus on 500 -> 200 room: emits POLL_RETRY_SUMMARY quietly, then recovers to "Synced".
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c500".to_string(),
        }),
        None,
    );
    let mut saw_retry_summary = false;
    let mut saw_recovered_synced = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(150), event_rx.recv()).await {
            Ok(Some(CoreEvent::SyncError(err))) => {
                panic!("background poll must not emit SyncError: {err}");
            }
            Ok(Some(CoreEvent::SyncStateChanged {
                busy: false,
                summary,
            })) => {
                if summary == POLL_RETRY_SUMMARY {
                    saw_retry_summary = true;
                } else if saw_retry_summary && summary == "Synced" {
                    saw_recovered_synced = true;
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(_) => {
                if saw_retry_summary && !saw_recovered_synced {
                    continue;
                }
            }
        }
    }
    assert!(
        saw_retry_summary,
        "expected POLL_RETRY_SUMMARY on transient failure"
    );
    assert!(
        saw_recovered_synced,
        "expected Synced after transient recovery"
    );

    ctrl.request(SyncCommand::Shutdown);
    server.abort();
}

#[tokio::test]
async fn test_chat_sync_producers_emit_exact_changed_msg_ids_and_notifications() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::AtomicUsize;

    let chat_stage = Arc::new(AtomicUsize::new(0));
    let stage_messages = Arc::clone(&chat_stage);
    let stage_chats = Arc::clone(&chat_stage);
    let stage_batch = Arc::clone(&chat_stage);

    let app = Router::new()
        .route(
            "/v1.0/chats/c1/messages",
            get(move || {
                let stage = Arc::clone(&stage_messages);
                async move {
                    let s = stage.load(Ordering::SeqCst);
                    let value = match s {
                        0 => vec![serde_json::json!({
                            "id": "m1",
                            "createdDateTime": "2026-11-20T01:00:00Z",
                            "messageType": "message",
                            "importance": "normal",
                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                            "body": { "contentType": "html", "content": "<p>one</p>" }
                        })],
                        1 => vec![
                            serde_json::json!({
                                "id": "m2",
                                "createdDateTime": "2026-11-20T02:00:00Z",
                                "messageType": "message",
                                "importance": "normal",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "<p>two</p>" }
                            }),
                            serde_json::json!({
                                "id": "m1",
                                "createdDateTime": "2026-11-20T01:00:00Z",
                                "messageType": "message",
                                "importance": "normal",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "<p>one</p>" }
                            }),
                        ],
                        _ => vec![
                            serde_json::json!({
                                "id": "m2",
                                "createdDateTime": "2026-11-20T02:00:00Z",
                                "lastModifiedDateTime": "2026-11-20T02:05:00Z",
                                "deletedDateTime": "2026-11-20T02:05:00Z",
                                "messageType": "message",
                                "importance": "normal",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "" }
                            }),
                            serde_json::json!({
                                "id": "m1",
                                "createdDateTime": "2026-11-20T01:00:00Z",
                                "messageType": "message",
                                "importance": "normal",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "<p>one</p>" }
                            }),
                        ],
                    };
                    Json(serde_json::json!({ "value": value }))
                }
            }),
        )
        .route(
            "/v1.0/me/chats",
            get(move || {
                let stage = Arc::clone(&stage_chats);
                async move {
                    let s = stage.load(Ordering::SeqCst);
                    let last_id = if s >= 3 { "m3" } else { "m2" };
                    let updated = if s >= 3 {
                        "2026-11-20T03:00:00Z"
                    } else {
                        "2026-11-20T02:00:00Z"
                    };
                    Json(serde_json::json!({
                        "value": [{
                            "id": "c1",
                            "chatType": "oneOnOne",
                            "topic": null,
                            "lastUpdatedDateTime": updated,
                            "members": [
                                { "userId": "u1", "displayName": "Me" },
                                { "userId": "u2", "displayName": "Alice" }
                            ],
                            "lastMessagePreview": {
                                "id": last_id,
                                "createdDateTime": updated,
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "text", "content": "three" }
                            }
                        }]
                    }))
                }
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(req): Json<serde_json::Value>| {
                let _stage = Arc::clone(&stage_batch);
                async move {
                    let req_id = req["requests"][0]["id"].as_str().unwrap_or("0");
                    Json(serde_json::json!({
                        "responses": [{
                            "id": req_id,
                            "status": 200,
                            "body": {
                                "value": [
                                    {
                                        "id": "m3",
                                        "createdDateTime": "2026-11-20T03:00:00Z",
                                        "messageType": "message",
                                        "importance": "normal",
                                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                        "body": { "contentType": "html", "content": "<p>three from batch</p>" }
                                    },
                                    {
                                        "id": "m1",
                                        "createdDateTime": "2026-11-20T01:00:00Z",
                                        "messageType": "message",
                                        "importance": "normal",
                                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                        "body": { "contentType": "html", "content": "<p>one</p>" }
                                    }
                                ]
                            }
                        }]
                    }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("u1");
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_conversations(&[chat_summary("c1", Some("m1"), Some("2026-11-20T01:00:00Z"))])
        .unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let focus = FocusTarget {
        target: Some(ConversationTarget::Chat {
            chat_id: "c1".to_string(),
        }),
        thread_root_id: None,
    };
    let mut sigs = HashMap::new();

    // 1) Initial immediate focus poll inserts m1 -> changed_msg_ids == Some(["m1"]).
    sync_active_focus_with_state(&focus, &graph, &storage, &event_tx, &mut sigs, false)
        .await
        .unwrap();
    match event_rx.try_recv().unwrap() {
        CoreEvent::MessagesUpdated {
            conv_key,
            messages,
            changed_msg_ids,
            ..
        } => {
            assert_eq!(conv_key, "chat:c1");
            assert_eq!(changed_msg_ids, Some(vec!["m1".to_string()]));
            assert_eq!(messages.len(), 1);
        }
        other => panic!("expected MessagesUpdated, got {other:?}"),
    }

    // 2) Immediate focus re-poll with 0 DB changes -> changed_msg_ids == Some([]), messages == [].
    sync_active_focus_with_state(&focus, &graph, &storage, &event_tx, &mut sigs, false)
        .await
        .unwrap();
    match event_rx.try_recv().unwrap() {
        CoreEvent::MessagesUpdated {
            messages,
            changed_msg_ids,
            ..
        } => {
            assert_eq!(changed_msg_ids, Some(Vec::new()));
            assert!(messages.is_empty());
        }
        other => panic!("expected MessagesUpdated, got {other:?}"),
    }

    // 3) Periodic poll with 1 new message (m2) -> changed_msg_ids == Some(["m2"]) only.
    chat_stage.store(1, Ordering::SeqCst);
    sync_active_focus_with_state(&focus, &graph, &storage, &event_tx, &mut sigs, true)
        .await
        .unwrap();
    match event_rx.try_recv().unwrap() {
        CoreEvent::MessagesUpdated {
            messages,
            changed_msg_ids,
            ..
        } => {
            assert_eq!(changed_msg_ids, Some(vec!["m2".to_string()]));
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].msg_id, "m2");
        }
        other => panic!("expected MessagesUpdated, got {other:?}"),
    }

    // 4) Periodic poll with soft-delete on m2 -> changed_msg_ids == Some(["m2"]).
    chat_stage.store(2, Ordering::SeqCst);
    sync_active_focus_with_state(&focus, &graph, &storage, &event_tx, &mut sigs, true)
        .await
        .unwrap();
    match event_rx.try_recv().unwrap() {
        CoreEvent::MessagesUpdated {
            messages,
            changed_msg_ids,
            ..
        } => {
            assert_eq!(changed_msg_ids, Some(vec!["m2".to_string()]));
            assert_eq!(messages.len(), 1);
            assert!(messages[0].deleted);
        }
        other => panic!("expected MessagesUpdated, got {other:?}"),
    }

    // 5) Background tier-2 batch poll for dirty chat emits changed_msg_ids == Some(["m3"])
    //    and preserves notify_candidate.
    chat_stage.store(3, Ordering::SeqCst);
    let mut chat_cache = HashMap::new();
    let mut seeded = false;
    let mut cursor_init = false;
    poll_chats_tier2_with_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
    )
    .await
    .unwrap();
    let mut saw_batch_update = false;
    while let Ok(ev) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            conv_key,
            messages,
            notify_candidate,
            changed_msg_ids,
            ..
        } = ev
        {
            assert_eq!(conv_key, "chat:c1");
            assert_eq!(changed_msg_ids, Some(vec!["m3".to_string()]));
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].msg_id, "m3");
            let cand = notify_candidate.expect("expected notification candidate");
            assert_eq!(cand.sender, "Alice");
            assert_eq!(cand.preview, "three from batch");
            saw_batch_update = true;
        }
    }
    assert!(saw_batch_update, "expected tier-2 MessagesUpdated event");

    server.abort();
}

#[tokio::test]
async fn test_rolling_batch_inactive_edit_reaction_signature_and_channel_refresh() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::AtomicUsize;

    let stage = Arc::new(AtomicUsize::new(0));
    let st_batch = Arc::clone(&stage);
    let st_active = Arc::clone(&stage);
    let st_delta = Arc::clone(&stage);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let delta_base = format!("http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta");

    let app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(|| async {
                // Keep lastMessagePreview (id, body, AND lastUpdatedDateTime) identical
                // across stages to prove rolling batch still catches edits/deletes on
                // inactive chats.
                let preview_body = "<p>bg-last-original</p>";
                Json(serde_json::json!({
                        "value": [
                            {
                                "id": "c-bg-1",
                                "chatType": "oneOnOne",
                                "lastUpdatedDateTime": "2026-11-20T03:02:00Z",
                                "members": [
                                    { "userId": "u1", "displayName": "Me" },
                                    { "userId": "u2", "displayName": "Alice" }
                                ],
                                "lastMessagePreview": {
                                    "id": "bg-2",
                                    "createdDateTime": "2026-11-20T03:02:00Z",
                                    "isDeleted": false,
                                    "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                    "body": { "contentType": "html", "content": preview_body }
                                }
                            },
                            {
                                "id": "c-bg-2",
                                "chatType": "oneOnOne",
                                "lastUpdatedDateTime": "2026-11-20T02:00:00Z",
                                "members": [
                                    { "userId": "u1", "displayName": "Me" },
                                    { "userId": "u3", "displayName": "Bob" }
                                ],
                                "lastMessagePreview": {
                                    "id": "b2-1",
                                    "createdDateTime": "2026-11-20T02:00:00Z",
                                    "isDeleted": false,
                                    "from": { "user": { "id": "u3", "displayName": "Bob" } },
                                    "body": { "contentType": "html", "content": "<p>b2-initial</p>" }
                                }
                            }
                        ]
                    }))
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(req): Json<serde_json::Value>| {
                let st = Arc::clone(&st_batch);
                async move {
                    let s = st.load(Ordering::SeqCst);
                    let mut responses = Vec::new();
                    for sub in req["requests"].as_array().cloned().unwrap_or_default() {
                        let id = sub["id"].as_str().unwrap_or("0").to_string();
                        let url = sub["url"].as_str().unwrap_or("");
                        // Channel listings are requested from `/allChannels`.
                        if url.contains("/teams/t1/channels") || url.contains("/teams/t1/allChannels") {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": {
                                    "value": [{
                                        "id": "ch1",
                                        "displayName": "General",
                                        "membershipType": "standard"
                                    }]
                                }
                            }));
                        } else if url.contains("/chats/c-bg-1/messages") {
                            let bg2_body = if s >= 1 {
                                "<p>bg-last-EDITED</p>"
                            } else {
                                "<p>bg-last-original</p>"
                            };
                            let bg1_body = if s >= 1 {
                                "<p>bg-older-EDITED</p>"
                            } else {
                                "<p>bg-older-original</p>"
                            };
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": {
                                    "value": [
                                        {
                                            "id": "bg-2",
                                            "createdDateTime": "2026-11-20T03:02:00Z",
                                            "lastModifiedDateTime": if s >= 1 { serde_json::json!("2026-11-20T03:05:00Z") } else { serde_json::Value::Null },
                                            "messageType": "message",
                                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                            "body": { "contentType": "html", "content": bg2_body }
                                        },
                                        {
                                            "id": "bg-1",
                                            "createdDateTime": "2026-11-20T03:01:00Z",
                                            "lastModifiedDateTime": if s >= 1 { serde_json::json!("2026-11-20T03:05:00Z") } else { serde_json::Value::Null },
                                            "messageType": "message",
                                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                            "body": { "contentType": "html", "content": bg1_body }
                                        }
                                    ]
                                }
                            }));
                        } else {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": {
                                    "value": [{
                                        "id": "b2-1",
                                        "createdDateTime": "2026-11-20T02:00:00Z",
                                        "messageType": "message",
                                        "from": { "user": { "id": "u3", "displayName": "Bob" } },
                                        "body": { "contentType": "html", "content": "<p>b2-initial</p>" }
                                    }]
                                }
                            }));
                        }
                    }
                    Json(serde_json::json!({ "responses": responses }))
                }
            }),
        )
        .route(
            "/v1.0/chats/c-rx/messages",
            get(move || {
                let st = Arc::clone(&st_active);
                async move {
                    let s = st.load(Ordering::SeqCst);
                    let reactions = match s {
                        0 => vec![serde_json::json!({
                            "reactionType": "like",
                            "user": { "user": { "id": "u2", "displayName": "Alice" } }
                        })],
                        _ => vec![
                            serde_json::json!({
                                "reactionType": "like",
                                "user": { "user": { "id": "u2", "displayName": "Alice" } }
                            }),
                            serde_json::json!({
                                "reactionType": "like",
                                "user": { "user": { "id": "u3", "displayName": "Bob" } }
                            }),
                        ],
                    };
                    Json(serde_json::json!({
                        "value": [{
                            "id": "rx-1",
                            "createdDateTime": "2026-11-20T04:00:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                            "body": { "contentType": "html", "content": "<p>react target</p>" },
                            "reactions": reactions
                        }]
                    }))
                }
            }),
        )
        .route(
            "/v1.0/me/joinedTeams",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "t1", "displayName": "Eng" }]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/delta",
            get(move || {
                let st = Arc::clone(&st_delta);
                let delta_base = delta_base.clone();
                async move {
                    let s = st.load(Ordering::SeqCst);
                    let value = match s {
                        0 => vec![serde_json::json!({
                            "id": "cm-1",
                            "createdDateTime": "2026-11-20T05:00:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                            "body": { "contentType": "html", "content": "<p>chan post</p>" },
                            "reactions": [{
                                "reactionType": "like",
                                "user": { "user": { "id": "u2", "displayName": "Alice" } }
                            }]
                        })],
                        1 => vec![serde_json::json!({
                            "id": "cm-1",
                            "createdDateTime": "2026-11-20T05:00:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                            "body": { "contentType": "html", "content": "<p>chan post</p>" },
                            "reactions": [
                                { "reactionType": "like", "user": { "user": { "id": "u2", "displayName": "Alice" } } },
                                { "reactionType": "like", "user": { "user": { "id": "u3", "displayName": "Bob" } } }
                            ]
                        })],
                        _ => vec![
                            serde_json::json!({
                                "id": "cm-1",
                                "@removed": { "reason": "deleted" }
                            }),
                            serde_json::json!({
                                "id": "cm-2",
                                "createdDateTime": "2026-11-20T05:10:00Z",
                                "messageType": "message",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "<p>@Me ping</p>" },
                                "mentions": [{
                                    "id": 0,
                                    "mentionText": "Me",
                                    "mentioned": { "user": { "id": "u1", "displayName": "Me" } }
                                }]
                            }),
                        ],
                    };
                    Json(serde_json::json!({
                        "value": value,
                        "@odata.deltaLink": format!("{delta_base}?s={s}")
                    }))
                }
            }),
        );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: Some("Me".to_string()),
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    // 1) Initial tier-2 poll seeds c-bg-1 & c-bg-2.
    let mut chat_cache = HashMap::new();
    let mut seeded = false;
    let mut cursor_init = false;
    let mut rolling = 0usize;
    poll_chats_tier2_with_rolling_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
        &mut rolling,
    )
    .await
    .unwrap();
    while event_rx.try_recv().is_ok() {}

    // 2) Stage 1: remote edits BOTH bg-1 and bg-2 while /me/chats stays identical.
    // Rolling batch must catch both edits, update preview, and emit notify_candidate: None!
    stage.store(1, Ordering::SeqCst);
    poll_chats_tier2_with_rolling_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
        &mut rolling,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_message("chat:c-bg-1", "bg-1")
            .unwrap()
            .unwrap()
            .body_plain,
        "bg-older-EDITED"
    );
    assert_eq!(
        storage
            .get_message("chat:c-bg-1", "bg-2")
            .unwrap()
            .unwrap()
            .body_plain,
        "bg-last-EDITED"
    );
    assert_eq!(
        storage
            .get_conversation("chat:c-bg-1")
            .unwrap()
            .unwrap()
            .last_msg_preview
            .as_deref(),
        Some("bg-last-EDITED")
    );
    let mut saw_bg_edit_event = false;
    let mut saw_conv_preview_event = false;
    while let Ok(ev) = event_rx.try_recv() {
        match ev {
            CoreEvent::MessagesUpdated {
                conv_key,
                notify_candidate,
                changed_msg_ids,
                ..
            } if conv_key == "chat:c-bg-1" => {
                assert!(
                    notify_candidate.is_none(),
                    "edits in rolling batch must not trigger notifications"
                );
                assert_eq!(
                    changed_msg_ids,
                    Some(vec!["bg-1".to_string(), "bg-2".to_string()])
                );
                saw_bg_edit_event = true;
            }
            CoreEvent::ConversationsUpdated(_) => saw_conv_preview_event = true,
            _ => {}
        }
    }
    assert!(saw_bg_edit_event);
    assert!(saw_conv_preview_event);

    // 3) Active chat reaction count 1 -> 2 must NOT collide in compute_messages_signature.
    stage.store(0, Ordering::SeqCst);
    let mut sigs = HashMap::new();
    let rx_focus = FocusTarget {
        target: Some(ConversationTarget::Chat {
            chat_id: "c-rx".to_string(),
        }),
        thread_root_id: None,
    };
    sync_active_focus_with_state(&rx_focus, &graph, &storage, &event_tx, &mut sigs, false)
        .await
        .unwrap();
    while event_rx.try_recv().is_ok() {}
    stage.store(1, Ordering::SeqCst);
    sync_active_focus_with_state(&rx_focus, &graph, &storage, &event_tx, &mut sigs, true)
        .await
        .unwrap();
    let rx_msg = storage.get_message("chat:c-rx", "rx-1").unwrap().unwrap();
    assert_eq!(rx_msg.reactions.len(), 1);
    assert_eq!(rx_msg.reactions[0].count, 2);

    // 4) Channel delta: stage 0 initial -> stage 1 reaction count 1->2 -> stage 2 @removed + @me mention via explicit RefreshConversations!
    stage.store(0, Ordering::SeqCst);
    let ch_focus = FocusTarget {
        target: Some(ConversationTarget::Channel {
            team_id: "t1".to_string(),
            channel_id: "ch1".to_string(),
        }),
        thread_root_id: None,
    };
    sync_active_focus_with_state(&ch_focus, &graph, &storage, &event_tx, &mut sigs, false)
        .await
        .unwrap();
    stage.store(1, Ordering::SeqCst);
    sync_active_focus_with_state(&ch_focus, &graph, &storage, &event_tx, &mut sigs, true)
        .await
        .unwrap();
    let cm1 = storage.get_message("chan:t1:ch1", "cm-1").unwrap().unwrap();
    assert_eq!(cm1.reactions[0].count, 2);

    // Now channel is inactive (active is chat:c-rx); explicit RefreshConversations syncs delta stage 2.
    stage.store(2, Ordering::SeqCst);
    // Reset delta_link to point at our mock server URL so refresh_channel_delta_once hits it.
    storage
        .save_sync_cursor(&SyncCursor {
            scope_key: "chan:t1:ch1".to_string(),
            delta_link: Some(format!(
                "http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta?s=1"
            )),
            oldest_msg_ts: None,
            synced_at: "2026-11-20T05:00:00Z".to_string(),
        })
        .unwrap();
    refresh_all_conversations_with_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
        &mut rolling,
        &HashSet::new(),
        None,
        Some("chat:c-rx"),
        None,
    )
    .await
    .unwrap();
    let cm1_after = storage.get_message("chan:t1:ch1", "cm-1").unwrap().unwrap();
    assert!(
        cm1_after.deleted,
        "@removed tombstone must mark cm-1 deleted"
    );
    assert_eq!(
        cm1_after.author_name, "Alice",
        "tombstone must preserve author"
    );
    let cm2 = storage.get_message("chan:t1:ch1", "cm-2").unwrap().unwrap();
    assert_eq!(cm2.mentions.len(), 1);
    let ch_conv = storage.get_conversation("chan:t1:ch1").unwrap().unwrap();
    assert_eq!(
        ch_conv.unread_count, 1,
        "inactive channel must record unread_count on new message"
    );

    server.abort();
}

#[test]
fn lane1_404_restricts_conversation_without_transient_retry_loop() {
    let focus = FocusTarget {
        target: Some(ConversationTarget::Chat {
            chat_id: "deleted-chat".to_string(),
        }),
        thread_root_id: None,
    };
    let shared = SyncSharedState::new();
    let mut restricted = HashSet::new();
    let mut err_backoff = ErrorBackoffState::new(1000);
    let (tx, mut rx) = mpsc::unbounded_channel();

    let err = anyhow::anyhow!("Graph API error (GET /chats/deleted-chat/messages): 404 Not Found");
    handle_lane1_error(
        &err,
        &focus,
        &shared,
        &mut restricted,
        &mut err_backoff,
        &tx,
    );

    assert!(restricted.contains("chat:deleted-chat"));
    assert!(!err_backoff.is_degraded());
    assert!(
        rx.try_recv().is_err(),
        "404 must not emit transient retry spinner"
    );
}

#[tokio::test]
async fn test_tier2_rotation_reaches_cached_chat_beyond_page1_even_under_20_plus_dirty_chats() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{atomic::AtomicUsize, Mutex};

    let batch_sizes = Arc::new(Mutex::new(Vec::<usize>::new()));
    let bs_clone = Arc::clone(&batch_sizes);
    let tick_num = Arc::new(AtomicUsize::new(0));
    let tn_chats = Arc::clone(&tick_num);

    // Page 1 returns 24 chats: 22 continuously dirty chats + 2 clean chats.
    // Older cached chats `c-beyond-1` and `c-beyond-2` are NOT in `/me/chats` page 1!
    let app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(move || {
                let tn = Arc::clone(&tn_chats);
                async move {
                    let t = tn.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut chats = Vec::new();
                    for i in 0..22 {
                        let msg_id = format!("d-{i}-t{t}");
                        let ts = format!("2026-11-20T09:{:02}:{:02}Z", t, i);
                        chats.push(serde_json::json!({
                            "id": format!("c-dirty-{i:02}"),
                            "chatType": "oneOnOne",
                            "lastUpdatedDateTime": ts,
                            "members": [
                                { "userId": "u1", "displayName": "Me" },
                                { "userId": format!("u-d-{i}"), "displayName": format!("Dirty {i}") }
                            ],
                            "lastMessagePreview": {
                                "id": msg_id,
                                "createdDateTime": ts,
                                "isDeleted": false,
                                "from": { "user": { "id": format!("u-d-{i}"), "displayName": format!("Dirty {i}") } },
                                "body": { "contentType": "html", "content": format!("<p>dirty {i} tick {t}</p>") }
                            }
                        }));
                    }
                    for i in 0..2 {
                        chats.push(serde_json::json!({
                            "id": format!("c-clean-{i:02}"),
                            "chatType": "oneOnOne",
                            "lastUpdatedDateTime": "2026-11-20T01:00:00Z",
                            "members": [
                                { "userId": "u1", "displayName": "Me" },
                                { "userId": format!("u-c-{i}"), "displayName": format!("Clean {i}") }
                            ],
                            "lastMessagePreview": {
                                "id": format!("cl-{i}"),
                                "createdDateTime": "2026-11-20T01:00:00Z",
                                "isDeleted": false,
                                "from": { "user": { "id": format!("u-c-{i}"), "displayName": format!("Clean {i}") } },
                                "body": { "contentType": "html", "content": "<p>clean</p>" }
                            }
                        }));
                    }
                    Json(serde_json::json!({ "value": chats }))
                }
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(req): Json<serde_json::Value>| {
                let bs = Arc::clone(&bs_clone);
                async move {
                    let reqs = req["requests"].as_array().cloned().unwrap_or_default();
                    bs.lock().unwrap().push(reqs.len());
                    let mut responses = Vec::new();
                    for sub in reqs {
                        let id = sub["id"].as_str().unwrap_or("0").to_string();
                        let url = sub["url"].as_str().unwrap_or("");
                        if url.contains("/chats/c-beyond-2/messages") {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": {
                                    "value": [{
                                        "id": "old-msg-2",
                                        "createdDateTime": "2026-11-19T12:00:00Z",
                                        "lastModifiedDateTime": "2026-11-20T10:00:00Z",
                                        "messageType": "message",
                                        "from": { "user": { "id": "u-old", "displayName": "OldPeer" } },
                                        "body": { "contentType": "html", "content": "<p>EDITED-BEYOND-PAGE-1</p>" }
                                    }]
                                }
                            }));
                        } else {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": { "value": [] }
                            }));
                        }
                    }
                    Json(serde_json::json!({ "responses": responses }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: Some("Me".to_string()),
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    // Pre-cache clean page-1 chats AND 2 older chats beyond page 1 in SQLite.
    let mut seed_convs = Vec::new();
    for i in 0..2 {
        let mut c = chat_summary(
            &format!("c-clean-{i:02}"),
            Some(&format!("cl-{i}")),
            Some("2026-11-20T01:00:00Z"),
        );
        c.title = format!("Clean {i}");
        c.last_msg_preview = Some("clean".to_string());
        seed_convs.push(c);
    }
    for i in 1..=2 {
        let mut c = chat_summary(
            &format!("c-beyond-{i}"),
            Some(&format!("old-msg-{i}")),
            Some("2026-11-19T12:00:00Z"),
        );
        c.title = format!("Beyond {i}");
        c.last_msg_preview = Some("original-beyond".to_string());
        seed_convs.push(c);
    }
    storage.upsert_conversations(&seed_convs).unwrap();
    let mut orig_msg = sample_msg("chat:c-beyond-2", "old-msg-2", "2026-11-19T12:00:00Z");
    orig_msg.body_plain = "original-beyond".to_string();
    orig_msg.body_html = "<p>original-beyond</p>".to_string();
    storage.upsert_messages(&[orig_msg]).unwrap();

    let mut chat_cache = HashMap::new();
    let mut seeded = false;
    let mut cursor_init = false;
    let mut rolling = 0usize;

    // Clean pool has 4 chats (c-clean-00, c-clean-01, c-beyond-1, c-beyond-2).
    // Under 22 continuously dirty chats, MIN_ROLLING_CHAT_SLOTS = 2 guarantees reaching
    // c-beyond-2 in 2 ticks while keeping every single $batch <= 20 sub-requests.
    for _ in 0..2 {
        poll_chats_tier2_with_rolling_cache(
            &graph,
            &storage,
            &event_tx,
            &mut chat_cache,
            &mut seeded,
            &mut cursor_init,
            &mut rolling,
        )
        .await
        .unwrap();
    }

    let recorded_sizes = batch_sizes.lock().unwrap().clone();
    assert_eq!(
        recorded_sizes.len(),
        2,
        "must emit exactly 1 $batch per tick"
    );
    assert!(
        recorded_sizes.iter().all(|&n| n <= MAX_TIER2_BATCH_SUBREQS),
        "every $batch must stay within 20-subrequest budget: {recorded_sizes:?}"
    );

    let updated_msg = storage
        .get_message("chat:c-beyond-2", "old-msg-2")
        .unwrap()
        .unwrap();
    assert_eq!(updated_msg.body_plain, "EDITED-BEYOND-PAGE-1");
    assert_eq!(
        storage
            .get_conversation("chat:c-beyond-2")
            .unwrap()
            .unwrap()
            .last_msg_preview
            .as_deref(),
        Some("EDITED-BEYOND-PAGE-1")
    );

    // Verify edit on beyond-page-1 chat emitted MessagesUpdated with notify_candidate == None.
    let mut saw_beyond_event = false;
    while let Ok(ev) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            conv_key,
            notify_candidate,
            changed_msg_ids,
            ..
        } = ev
        {
            if conv_key == "chat:c-beyond-2" {
                assert!(notify_candidate.is_none());
                assert_eq!(changed_msg_ids, Some(vec!["old-msg-2".to_string()]));
                saw_beyond_event = true;
            }
        }
    }
    assert!(
        saw_beyond_event,
        "expected MessagesUpdated for beyond-page-1 chat"
    );

    server.abort();
}

#[test]
fn test_channel_rotation_pinned_recent_priority_and_no_starvation_beyond_20() {
    use crate::models::ChannelSummary;

    let make_channels = |count: usize| -> Vec<TeamSummary> {
        let channels = (0..count)
            .map(|i| ChannelSummary {
                id: format!("ch-{i:02}"),
                team_id: "t1".to_string(),
                team_name: "Eng".to_string(),
                display_name: format!("Chan {i:02}"),
                description: None,
                membership_type: "standard".to_string(),
                web_url: None,
            })
            .collect();
        vec![TeamSummary {
            id: "t1".to_string(),
            display_name: "Eng".to_string(),
            description: None,
            channels,
        }]
    };

    let make_conv = |i: usize, pinned: bool, updated: Option<&str>| -> ConversationSummary {
        let target = ConversationTarget::Channel {
            team_id: "t1".to_string(),
            channel_id: format!("ch-{i:02}"),
        };
        ConversationSummary {
            conv_key: target.conv_key(),
            target,
            kind: ConversationKind::Channel,
            team_id: Some("t1".to_string()),
            team_name: Some("Eng".to_string()),
            title: format!("Chan {i:02}"),
            topic: None,
            unread_count: 0,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: updated.map(str::to_string),
            pinned,
            peer_user_id: None,
            web_url: None,
        }
    };

    // 1) 5 channels -> all 5 covered in 1 tick; pinned & recent start first.
    let teams5 = make_channels(5);
    let convs5 = vec![
        make_conv(3, false, Some("2026-11-20T09:00:00Z")),
        make_conv(4, true, None),
    ];
    let mut cfg_pinned = HashSet::new();
    cfg_pinned.insert("chan:t1:ch-02".to_string());
    let restricted = HashSet::new();
    let cands5 = build_channel_poll_candidates(&teams5, &convs5, &cfg_pinned, None, &restricted);
    let mut rot5 = ChannelRotationState::default();
    let tick1 = rot5.select_next_batch(&cands5, BACKGROUND_CHANNEL_BATCH_SIZE);
    assert_eq!(tick1.len(), 5);
    // Pinned channels (ch-02 via config, ch-04 via DB) come first, then recent (ch-03).
    assert_eq!(tick1[0].channel_id, "ch-02");
    assert_eq!(tick1[1].channel_id, "ch-04");
    assert_eq!(tick1[2].channel_id, "ch-03");

    // 2) 10 channels -> all 10 covered in 2 ticks even if priorities change mid-round.
    let teams10 = make_channels(10);
    let mut rot10 = ChannelRotationState::default();
    let cands10_a =
        build_channel_poll_candidates(&teams10, &[], &HashSet::new(), None, &restricted);
    let batch1 = rot10.select_next_batch(&cands10_a, BACKGROUND_CHANNEL_BATCH_SIZE);
    assert_eq!(batch1.len(), 5);
    // Reprioritize already-polled channels as pinned + recent before tick 2.
    let convs10_reshuffled: Vec<ConversationSummary> = (0..5)
        .map(|i| make_conv(i, true, Some("2026-11-20T12:00:00Z")))
        .collect();
    let cands10_b = build_channel_poll_candidates(
        &teams10,
        &convs10_reshuffled,
        &HashSet::new(),
        None,
        &restricted,
    );
    let batch2 = rot10.select_next_batch(&cands10_b, BACKGROUND_CHANNEL_BATCH_SIZE);
    assert_eq!(batch2.len(), 5);
    let seen10: HashSet<String> = batch1
        .into_iter()
        .chain(batch2)
        .map(|c| c.conv_key)
        .collect();
    assert_eq!(
        seen10.len(),
        10,
        "all 10 channels must be checked in 2 ticks without starvation"
    );

    // 3) 22 channels (1 active excluded -> 21 inactive) -> 21st channel reached by tick 5, strict 5/tick cap.
    let teams22 = make_channels(22);
    let mut rot21 = ChannelRotationState::default();
    let mut seen21: HashSet<String> = HashSet::new();
    for tick in 0..5 {
        // Even with dynamic recency churn on top channels, all 21 must rotate without starvation.
        let churn: Vec<ConversationSummary> = (0..6)
            .map(|i| make_conv(i, i < 2, Some(&format!("2026-11-20T10:{:02}:00Z", tick))))
            .collect();
        let cands = build_channel_poll_candidates(
            &teams22,
            &churn,
            &HashSet::new(),
            Some("chan:t1:ch-00"),
            &restricted,
        );
        assert_eq!(cands.len(), 21);
        assert!(!cands.iter().any(|c| c.conv_key == "chan:t1:ch-00"));
        let batch = rot21.select_next_batch(&cands, BACKGROUND_CHANNEL_BATCH_SIZE);
        assert_eq!(batch.len(), BACKGROUND_CHANNEL_BATCH_SIZE);
        let uniq: HashSet<&str> = batch.iter().map(|c| c.conv_key.as_str()).collect();
        assert_eq!(uniq.len(), BACKGROUND_CHANNEL_BATCH_SIZE);
        for c in batch {
            seen21.insert(c.conv_key);
        }
    }
    assert_eq!(
        seen21.len(),
        21,
        "all 21 inactive channels including #21 must be polled within 5 ticks"
    );
}

#[test]
fn notifying_activity_preserves_idle_until_the_lane_handles_it() {
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (nudge_tx, mut nudge_rx) = mpsc::unbounded_channel();
    let controller = SyncController::from_channels(focus_tx, nudge_tx, false);
    let (_, before) = controller.shared.idle_snapshot(Instant::now());

    controller.notify_activity();

    assert!(matches!(
        nudge_rx.try_recv(),
        Ok(SyncCommand::NotifyUserActivity)
    ));
    let (_, after) = controller.shared.idle_snapshot(Instant::now());
    assert_eq!(before, after);
}

#[test]
fn channel_delta_cannot_apply_an_older_snapshot() {
    let storage = Storage::open_in_memory().unwrap();
    let key = "chan:t1:ch1";
    let old_cursor = SyncCursor {
        scope_key: key.to_string(),
        delta_link: Some("https://example.invalid/old".to_string()),
        oldest_msg_ts: None,
        synced_at: "2026-11-20T05:00:00Z".to_string(),
    };
    storage.save_sync_cursor(&old_cursor).unwrap();
    let new_cursor = SyncCursor {
        delta_link: Some("https://example.invalid/new".to_string()),
        ..old_cursor.clone()
    };
    let mut fresh = sample_msg(key, "edited", "2026-11-20T05:00:30Z");
    fresh.body_plain = "latest edit".to_string();
    assert!(storage
        .apply_channel_delta(Some(&old_cursor), &new_cursor, &[fresh], &HashSet::new())
        .unwrap()
        .is_some());

    let stale = sample_msg(key, "edited", "2026-11-20T05:00:30Z");
    assert!(storage
        .apply_channel_delta(Some(&old_cursor), &old_cursor, &[stale], &HashSet::new())
        .unwrap()
        .is_none());
    assert_eq!(storage.get_sync_cursor(key).unwrap(), Some(new_cursor));
    assert_eq!(
        storage.list_root_messages(key, 1, None).unwrap()[0].body_plain,
        "latest edit"
    );
}

#[tokio::test]
async fn test_background_channel_delta_410_recovery_drops_stale_cursor_and_gets_fresh_link() {
    use axum::{extract::RawQuery, http::StatusCode, routing::get, Json, Router};
    use std::sync::Mutex;

    let seen_delta_queries = Arc::new(Mutex::new(Vec::<String>::new()));
    let sq = Arc::clone(&seen_delta_queries);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fresh_delta_link =
        format!("http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta?state=fresh-2");
    let fresh_for_route = fresh_delta_link.clone();

    let app = Router::new()
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/delta",
            get(move |RawQuery(q): RawQuery| {
                let sq = Arc::clone(&sq);
                let fresh_dl = fresh_for_route.clone();
                async move {
                    let q_str = q.unwrap_or_default();
                    sq.lock().unwrap().push(q_str.clone());
                    if q_str.contains("state=stale") {
                        (
                            StatusCode::GONE,
                            Json(serde_json::json!({
                                "error": { "code": "resyncRequired", "message": "Expired delta token" }
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "value": [
                                    {
                                        "id": "cm-1",
                                        "createdDateTime": "2026-11-20T05:00:00Z",
                                        "messageType": "message",
                                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                        "body": { "contentType": "html", "content": "<p>existing</p>" }
                                    },
                                    {
                                        "id": "cm-2",
                                        "createdDateTime": "2026-11-20T05:05:00Z",
                                        "messageType": "message",
                                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                        "body": { "contentType": "html", "content": "<p>after 410 fresh</p>" }
                                    }
                                ],
                                "@odata.deltaLink": fresh_dl
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{
                        "id": "cm-1",
                        "createdDateTime": "2026-11-20T05:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>existing</p>" }
                    }]
                }))
            }),
        );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: Some("Me".to_string()),
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_teams(&[TeamSummary {
            id: "t1".to_string(),
            display_name: "Eng".to_string(),
            description: None,
            channels: vec![crate::models::ChannelSummary {
                id: "ch1".to_string(),
                team_id: "t1".to_string(),
                team_name: "Eng".to_string(),
                display_name: "General".to_string(),
                description: None,
                membership_type: "standard".to_string(),
                web_url: None,
            }],
        }])
        .unwrap();
    storage
        .upsert_messages(&[sample_msg("chan:t1:ch1", "cm-1", "2026-11-20T05:00:00Z")])
        .unwrap();
    storage
        .save_sync_cursor(&SyncCursor {
            scope_key: "chan:t1:ch1".to_string(),
            delta_link: Some(format!(
                "http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta?state=stale"
            )),
            oldest_msg_ts: None,
            synced_at: "2026-11-20T05:00:00Z".to_string(),
        })
        .unwrap();

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    // First call hits 410 -> MUST drop stale delta_link to None in SQLite!
    refresh_channel_delta_once(
        &graph,
        &storage,
        &event_tx,
        "t1",
        "ch1",
        "chan:t1:ch1",
        "Eng › #General",
        true,
        None,
    )
    .await
    .unwrap();
    assert!(
        storage
            .get_sync_cursor("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .delta_link
            .is_none(),
        "410 recovery must drop stale delta_link instead of re-saving it"
    );

    // Second call starts fresh delta without stale token and saves the new deltaLink.
    let outcome2 = refresh_channel_delta_once(
        &graph,
        &storage,
        &event_tx,
        "t1",
        "ch1",
        "chan:t1:ch1",
        "Eng › #General",
        true,
        None,
    )
    .await
    .unwrap();
    assert!(outcome2.any_summary_changed);
    assert_eq!(
        storage
            .get_sync_cursor("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .delta_link
            .as_deref(),
        Some(fresh_delta_link.as_str())
    );
    // Rebuilding the cursor can find uncached history without producing unread or a toast.
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        0
    );
    while let Ok(event) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            notify_candidate, ..
        } = event
        {
            assert!(notify_candidate.is_none());
        }
    }
    let queries = seen_delta_queries.lock().unwrap().clone();
    assert_eq!(queries.len(), 2);
    assert!(queries[0].contains("state=stale"));
    assert!(!queries[1].contains("state=stale"));

    server.abort();
}

#[tokio::test]
async fn test_background_channel_delta_unread_notifications_edits_reactions_deletes_and_search() {
    use axum::{routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    let stage = Arc::new(AtomicUsize::new(0));
    let st_route = Arc::clone(&stage);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let delta_base = format!("http://{addr}/v1.0/teams/t1/channels/ch1/messages/delta");

    let app = Router::new().route(
        "/v1.0/teams/t1/channels/ch1/messages/delta",
        get(move || {
            let st = Arc::clone(&st_route);
            let base = delta_base.clone();
            async move {
                let s = st.load(Ordering::SeqCst);
                let value = match s {
                    0 => vec![serde_json::json!({
                        "id": "cm-0",
                        "createdDateTime": "2026-11-20T04:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>HISTORICAL-SEED</p>" }
                    })],
                    1 | 2 => vec![serde_json::json!({
                        "id": "cm-1",
                        "createdDateTime": "2026-11-20T05:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>FRESH-ALPHA-KEYWORD</p>" }
                    })],
                    3 => vec![serde_json::json!({
                        "id": "cm-1",
                        "createdDateTime": "2026-11-20T05:00:00Z",
                        "lastModifiedDateTime": "2026-11-20T05:01:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>EDITED-BETA-KEYWORD</p>" }
                    })],
                    4 => vec![serde_json::json!({
                        "id": "cm-1",
                        "createdDateTime": "2026-11-20T05:00:00Z",
                        "lastModifiedDateTime": "2026-11-20T05:01:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>EDITED-BETA-KEYWORD</p>" },
                        "reactions": [{
                            "reactionType": "heart",
                            "user": { "user": { "id": "u3", "displayName": "Bob" } }
                        }]
                    })],
                    6 => vec![serde_json::json!({
                        "id": "uncached-old-edit",
                        "createdDateTime": "2026-01-01T00:00:00Z",
                        "lastModifiedDateTime": "2026-11-20T05:01:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>UNCACHED-HISTORICAL-EDIT</p>" }
                    })],
                    7 => vec![serde_json::json!({
                        "id": "delayed-original",
                        "createdDateTime": "2026-01-02T00:00:00Z",
                        "lastModifiedDateTime": "2026-01-02T00:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>DELAYED-ORIGINAL</p>" }
                    })],
                    _ => vec![serde_json::json!({
                        "id": "cm-1",
                        "@removed": { "reason": "deleted" }
                    })],
                };
                Json(serde_json::json!({
                    "value": value,
                    "@odata.deltaLink": format!("{base}?s={s}")
                }))
            }
        }),
    );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: Some("Me".to_string()),
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_teams(&[TeamSummary {
            id: "t1".to_string(),
            display_name: "Eng".to_string(),
            description: None,
            channels: vec![crate::models::ChannelSummary {
                id: "ch1".to_string(),
                team_id: "t1".to_string(),
                team_name: "Eng".to_string(),
                display_name: "General".to_string(),
                description: None,
                membership_type: "standard".to_string(),
                web_url: None,
            }],
        }])
        .unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let mut rotation = ChannelRotationState::default();
    let mut restricted = HashSet::new();
    let pinned = HashSet::new();

    // Stage 0: First sync -> historical message, 0 unread, 0 notification.
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        0
    );
    while let Ok(ev) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            notify_candidate, ..
        } = ev
        {
            assert!(notify_candidate.is_none(), "initial sync must not notify");
        }
    }

    // Stage 1: New message -> unread = 1, notify = Some, ConversationsUpdated emitted, searchable.
    stage.store(1, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    let mut saw_notify = false;
    let mut saw_sidebar_convs = false;
    while let Ok(ev) = event_rx.try_recv() {
        match ev {
            CoreEvent::MessagesUpdated {
                notify_candidate, ..
            } => {
                saw_notify = notify_candidate.is_some();
            }
            CoreEvent::ConversationsUpdated(convs) => {
                saw_sidebar_convs = convs
                    .iter()
                    .any(|c| c.conv_key == "chan:t1:ch1" && c.unread_count == 1);
            }
            _ => {}
        }
    }
    assert!(saw_notify);
    assert!(saw_sidebar_convs);
    assert_eq!(
        storage
            .search_messages("FRESH-ALPHA-KEYWORD", None, 10)
            .unwrap()
            .len(),
        1
    );

    // Stage 2: Re-delivery of same message -> unread stays 1, 0 notifications.
    stage.store(2, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    assert!(
        event_rx.try_recv().is_err(),
        "re-delivery should emit zero events"
    );

    // Stage 3: Same-ID edit -> unread stays 1, notify = None, search updated.
    stage.store(3, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    while let Ok(ev) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            notify_candidate, ..
        } = ev
        {
            assert!(notify_candidate.is_none(), "edit must not notify");
        }
    }
    assert_eq!(
        storage
            .search_messages("FRESH-ALPHA-KEYWORD", None, 10)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        storage
            .search_messages("EDITED-BETA-KEYWORD", None, 10)
            .unwrap()
            .len(),
        1
    );

    // Stage 4: Reaction -> unread stays 1, notify = None, reaction stored.
    stage.store(4, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    while let Ok(ev) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            notify_candidate, ..
        } = ev
        {
            assert!(notify_candidate.is_none(), "reaction must not notify");
        }
    }
    assert_eq!(
        storage
            .get_message("chan:t1:ch1", "cm-1")
            .unwrap()
            .unwrap()
            .reactions
            .len(),
        1
    );

    // Stage 5: Deletion -> unread stays 1, notify = None, removed from search, preview updated.
    stage.store(5, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    assert_eq!(
        storage
            .search_messages("EDITED-BETA-KEYWORD", None, 10)
            .unwrap()
            .len(),
        0
    );
    assert!(
        storage
            .get_message("chan:t1:ch1", "cm-1")
            .unwrap()
            .unwrap()
            .deleted
    );
    assert_eq!(
        storage
            .get_conversation("chan:t1:ch1")
            .unwrap()
            .unwrap()
            .last_msg_preview
            .as_deref(),
        Some("(deleted message)")
    );

    stage.store(6, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    let summary = storage.get_conversation("chan:t1:ch1").unwrap().unwrap();
    assert_eq!(summary.unread_count, 1);
    assert_eq!(
        storage
            .search_messages("UNCACHED-HISTORICAL-EDIT", None, 10)
            .unwrap()
            .len(),
        1
    );
    while let Ok(event) = event_rx.try_recv() {
        if let CoreEvent::MessagesUpdated {
            notify_candidate, ..
        } = event
        {
            assert!(notify_candidate.is_none());
        }
    }

    stage.store(7, Ordering::SeqCst);
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        Some("chat:c-open"),
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    let summary = storage.get_conversation("chan:t1:ch1").unwrap().unwrap();
    assert_eq!(summary.unread_count, 2);
    assert!(
        matches!(event_rx.try_recv(), Ok(CoreEvent::MessagesUpdated {
        notify_candidate: Some(candidate), ..
    }) if candidate.preview == "DELAYED-ORIGINAL")
    );

    server.abort();
}

#[tokio::test]
async fn test_window_focus_reading_vs_unfocused_throttle_and_non_destructive_resume() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    // 1) Pure state-machine checks: reading & no-focus-reporting stay at 1x even after 10 min;
    //    explicitly unfocused window throttles to 4x immediately and 10x at 600s.
    assert_eq!(
        effective_active_idle_multiplier(WindowFocusState::Focused, Duration::from_secs(700)),
        1
    );
    assert_eq!(
        effective_active_idle_multiplier(WindowFocusState::Unknown, Duration::from_secs(700)),
        1
    );
    assert_eq!(
        effective_active_idle_multiplier(WindowFocusState::Unfocused, Duration::from_secs(5)),
        4
    );
    assert_eq!(
        effective_active_idle_multiplier(WindowFocusState::Unfocused, Duration::from_secs(600)),
        10
    );

    // 2) Live engine check: focus-gained resume respects 403 circuit breaker and throttles rapid flap.
    let c403_hits = Arc::new(AtomicUsize::new(0));
    let cok_hits = Arc::new(AtomicUsize::new(0));
    let h403 = Arc::clone(&c403_hits);
    let hok = Arc::clone(&cok_hits);

    let app = Router::new()
        .route(
            "/v1.0/chats/c403/messages",
            get(move || {
                let h = Arc::clone(&h403);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({ "error": { "code": "Forbidden", "message": "Denied" } })),
                    )
                }
            }),
        )
        .route(
            "/v1.0/chats/c-ok/messages",
            get(move || {
                let h = Arc::clone(&hok);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "value": [{
                                "id": "m1",
                                "createdDateTime": "2026-11-20T05:00:00Z",
                                "messageType": "message",
                                "from": { "user": { "id": "u2", "displayName": "Alice" } },
                                "body": { "contentType": "html", "content": "<p>ok</p>" }
                            }]
                        })),
                    )
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        active_poll_ms: 2_500,
        chat_poll_ms: 60_000,
        channel_poll_ms: 60_000,
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let ctrl = spawn_sync_engine(cfg, graph, storage, event_tx);

    // 403 room: FocusLost -> FocusGained must NOT clear restricted_convs.
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c403".to_string(),
        }),
        None,
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(c403_hits.load(Ordering::SeqCst), 1);
    ctrl.set_window_focus(false);
    tokio::time::sleep(Duration::from_millis(30)).await;
    ctrl.set_window_focus(true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        c403_hits.load(Ordering::SeqCst),
        1,
        "automatic focus resume must not clear 403 restriction"
    );

    // Normal room: immediate focus sync -> rapid FocusLost/FocusGained flap within resume_min_gap is throttled.
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c-ok".to_string(),
        }),
        None,
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let baseline_hits = cok_hits.load(Ordering::SeqCst);
    assert_eq!(baseline_hits, 1);
    ctrl.set_window_focus(false);
    ctrl.set_window_focus(true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        cok_hits.load(Ordering::SeqCst),
        baseline_hits,
        "rapid focus return right after sync must be throttled"
    );

    ctrl.request(SyncCommand::Shutdown);
    server.abort();
}

#[tokio::test]
async fn test_no_late_stale_focus_results_on_rapid_focus_switch() {
    use axum::{routing::get, Json, Router};

    let app = Router::new()
        .route(
            "/v1.0/chats/c-slow/messages",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Json(serde_json::json!({
                    "value": [{
                        "id": "slow-1",
                        "createdDateTime": "2026-11-20T05:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "html", "content": "<p>STALE-SLOW</p>" }
                    }]
                }))
            }),
        )
        .route(
            "/v1.0/chats/c-fast/messages",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{
                        "id": "fast-1",
                        "createdDateTime": "2026-11-20T05:01:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u3", "displayName": "Bob" } },
                        "body": { "contentType": "html", "content": "<p>CURRENT-FAST</p>" }
                    }]
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        active_poll_ms: 10_000,
        chat_poll_ms: 60_000,
        channel_poll_ms: 60_000,
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let ctrl = spawn_sync_engine(cfg, graph, storage, event_tx);

    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c-slow".to_string(),
        }),
        None,
    );
    tokio::time::sleep(Duration::from_millis(40)).await;
    ctrl.set_focus(
        Some(ConversationTarget::Chat {
            chat_id: "c-fast".to_string(),
        }),
        None,
    );

    let mut saw_fast = false;
    let mut saw_slow = false;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(650);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), event_rx.recv()).await {
            Ok(Some(CoreEvent::MessagesUpdated { conv_key, .. })) => {
                if conv_key == "chat:c-fast" {
                    saw_fast = true;
                } else if conv_key == "chat:c-slow" {
                    saw_slow = true;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {}
        }
    }
    assert!(saw_fast, "expected fast current focus event");
    assert!(
        !saw_slow,
        "stale slow focus response must never emit MessagesUpdated"
    );

    ctrl.request(SyncCommand::Shutdown);
    server.abort();
}

fn regression_graph(addr: std::net::SocketAddr) -> GraphClient {
    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("u1".to_string()),
        user_display_name: Some("Me".to_string()),
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1")
}

// TEAMS-10: a chat whose `$batch` sub-response is throttled must stay dirty, so the next
// tick fetches it again; the other chats of the same batch are processed as usual.
#[tokio::test]
async fn regression_teams_10_throttled_batch_subresponse_stays_dirty() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{atomic::AtomicUsize, Mutex};

    let batch_calls = Arc::new(AtomicUsize::new(0));
    let bc = Arc::clone(&batch_calls);
    let batch_urls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let bu = Arc::clone(&batch_urls);

    let chat = |id: &str| {
        serde_json::json!({
            "id": id,
            "chatType": "oneOnOne",
            "lastUpdatedDateTime": "2026-11-20T09:00:00Z",
            "members": [
                { "userId": "u1", "displayName": "Me" },
                { "userId": format!("peer-{id}"), "displayName": format!("Peer {id}") }
            ],
            "lastMessagePreview": {
                "id": format!("{id}-m1"),
                "createdDateTime": "2026-11-20T09:00:00Z",
                "isDeleted": false,
                "from": { "user": { "id": format!("peer-{id}"), "displayName": format!("Peer {id}") } },
                "body": { "contentType": "html", "content": "<p>hello</p>" }
            }
        })
    };
    let chats = serde_json::json!({ "value": [chat("c-ok"), chat("c-throttled")] });

    let app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(move || {
                let chats = chats.clone();
                async move { Json(chats) }
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(req): Json<serde_json::Value>| {
                let bc = Arc::clone(&bc);
                let bu = Arc::clone(&bu);
                async move {
                    let call = bc.fetch_add(1, Ordering::SeqCst) + 1;
                    let reqs = req["requests"].as_array().cloned().unwrap_or_default();
                    let mut urls = Vec::new();
                    let mut responses = Vec::new();
                    for sub in reqs {
                        let id = sub["id"].as_str().unwrap_or("0").to_string();
                        let url = sub["url"].as_str().unwrap_or("").to_string();
                        let chat_id = if url.contains("/chats/c-throttled/") {
                            "c-throttled"
                        } else {
                            "c-ok"
                        };
                        if chat_id == "c-throttled" && call == 1 {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 429,
                                "headers": { "Retry-After": "1" },
                                "body": { "error": { "code": "TooManyRequests", "message": "throttled" } }
                            }));
                        } else {
                            responses.push(serde_json::json!({
                                "id": id,
                                "status": 200,
                                "body": {
                                    "value": [{
                                        "id": format!("{chat_id}-m1"),
                                        "createdDateTime": "2026-11-20T09:00:00Z",
                                        "messageType": "message",
                                        "from": { "user": { "id": format!("peer-{chat_id}"), "displayName": "Peer" } },
                                        "body": { "contentType": "html", "content": "<p>hello</p>" }
                                    }]
                                }
                            }));
                        }
                        urls.push(url);
                    }
                    bu.lock().unwrap().push(urls);
                    Json(serde_json::json!({ "responses": responses }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let graph = regression_graph(addr);
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let mut chat_cache = HashMap::new();
    let mut seeded = false;
    let mut cursor_init = false;
    let mut rolling = 0usize;

    // Tick 1: c-ok is stored and recorded clean; c-throttled is neither.
    poll_chats_tier2_with_rolling_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
        &mut rolling,
    )
    .await
    .unwrap();
    assert!(storage
        .get_message("chat:c-ok", "c-ok-m1")
        .unwrap()
        .is_some());
    assert!(storage
        .get_message("chat:c-throttled", "c-throttled-m1")
        .unwrap()
        .is_none());
    assert_eq!(
        chat_cache
            .get("chat:c-ok")
            .and_then(|e| e.last_msg_id.as_deref()),
        Some("c-ok-m1")
    );
    assert_ne!(
        chat_cache
            .get("chat:c-throttled")
            .and_then(|e| e.last_msg_id.as_deref()),
        Some("c-throttled-m1"),
        "a throttled chat must not be recorded as clean"
    );

    // Tick 2: the throttled chat is asked for again and its message arrives.
    poll_chats_tier2_with_rolling_cache(
        &graph,
        &storage,
        &event_tx,
        &mut chat_cache,
        &mut seeded,
        &mut cursor_init,
        &mut rolling,
    )
    .await
    .unwrap();
    let urls = batch_urls.lock().unwrap().clone();
    assert_eq!(
        urls.len(),
        2,
        "one $batch per tick, no extra request in the same tick: {urls:?}"
    );
    assert!(
        urls[1]
            .iter()
            .any(|u| u.contains("/chats/c-throttled/messages")),
        "tick 2 must retry the throttled chat: {urls:?}"
    );
    assert!(storage
        .get_message("chat:c-throttled", "c-throttled-m1")
        .unwrap()
        .is_some());
    assert_eq!(
        chat_cache
            .get("chat:c-throttled")
            .and_then(|e| e.last_msg_id.as_deref()),
        Some("c-throttled-m1")
    );

    server.abort();
}

// TEAMS-20: a deleted channel (404 on delta) leaves the rotation without aborting the
// batch or raising a backoff; the channels after it are still polled in the same tick.
#[tokio::test]
async fn regression_teams_20_deleted_channel_does_not_abort_rotation() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    let gone_hits = Arc::new(AtomicUsize::new(0));
    let live_hits = Arc::new(AtomicUsize::new(0));
    let gh = Arc::clone(&gone_hits);
    let lh = Arc::clone(&live_hits);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let live_delta_link =
        format!("http://{addr}/v1.0/teams/t1/channels/ch-live/messages/delta?state=next");

    let gone_route = move || {
        let gh = Arc::clone(&gh);
        async move {
            gh.fetch_add(1, Ordering::SeqCst);
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": { "code": "NotFound", "message": "The channel was deleted." }
                })),
            )
        }
    };
    let app = Router::new()
        .route(
            "/v1.0/teams/t1/channels/ch-gone/messages/delta",
            get(gone_route.clone()),
        )
        .route("/v1.0/teams/t1/channels/ch-gone/messages", get(gone_route))
        .route(
            "/v1.0/teams/t1/channels/ch-live/messages/delta",
            get(move || {
                let lh = Arc::clone(&lh);
                let link = live_delta_link.clone();
                async move {
                    lh.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "value": [{
                            "id": "live-1",
                            "createdDateTime": "2026-11-20T05:00:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "u2", "displayName": "Alice" } },
                            "body": { "contentType": "html", "content": "<p>still here</p>" }
                        }],
                        "@odata.deltaLink": link
                    }))
                }
            }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let graph = regression_graph(addr);
    let storage = Storage::open_in_memory().unwrap();
    let channel = |id: &str, name: &str| crate::models::ChannelSummary {
        id: id.to_string(),
        team_id: "t1".to_string(),
        team_name: "Eng".to_string(),
        display_name: name.to_string(),
        description: None,
        membership_type: "standard".to_string(),
        web_url: None,
    };
    storage
        .upsert_teams(&[TeamSummary {
            id: "t1".to_string(),
            display_name: "Eng".to_string(),
            description: None,
            channels: vec![channel("ch-gone", "Deleted"), channel("ch-live", "General")],
        }])
        .unwrap();

    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let pinned = HashSet::new();
    let mut rotation = ChannelRotationState::default();
    let mut restricted = HashSet::new();

    // Before the fix the 404 was returned as the tick's error (and counted as a transient
    // failure by the caller) and the rest of the batch was not polled.
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        None,
        &mut rotation,
        &mut restricted,
    )
    .await
    .expect("a deleted channel must not fail the tick");
    assert_eq!(gone_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        live_hits.load(Ordering::SeqCst),
        1,
        "the other channel is polled in the same tick"
    );
    assert!(storage
        .get_message("chan:t1:ch-live", "live-1")
        .unwrap()
        .is_some());
    assert!(restricted.contains("chan:t1:ch-gone"));
    assert!(!restricted.contains("chan:t1:ch-live"));

    // The deleted channel is out of the rotation on the following ticks.
    poll_channels_tier3_rotating(
        &graph,
        &storage,
        &event_tx,
        None,
        &pinned,
        None,
        &mut rotation,
        &mut restricted,
    )
    .await
    .unwrap();
    assert_eq!(gone_hits.load(Ordering::SeqCst), 1);
    assert_eq!(live_hits.load(Ordering::SeqCst), 2);

    server.abort();
}

#[tokio::test]
async fn refresh_all_conversations_overlaps_channel_deltas_and_presence_and_emits_teams_early() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use tokio::sync::Barrier;

    let barrier = Arc::new(Barrier::new(3));
    let b_ch1 = Arc::clone(&barrier);
    let b_ch2 = Arc::clone(&barrier);
    let b_pres = Arc::clone(&barrier);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let ch1_delta = format!("{base}/teams/t1/channels/ch1/messages/delta?state=ok");
    let ch2_delta = format!("{base}/teams/t1/channels/ch2/messages/delta?state=ok");

    let app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{
                        "id": "c-dm",
                        "chatType": "oneOnOne",
                        "members": [
                            { "userId": "me", "displayName": "Me" },
                            { "userId": "peer-1", "displayName": "Alice" }
                        ]
                    }]
                }))
            }),
        )
        .route(
            "/v1.0/me/joinedTeams",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "t1", "displayName": "Eng" }]
                }))
            }),
        )
        .route(
            "/v1.0/$batch",
            post(|| async {
                Json(serde_json::json!({
                    "responses": [{
                        "id": "0",
                        "status": 200,
                        "body": {
                            "value": [
                                { "id": "ch1", "displayName": "General" },
                                { "id": "ch2", "displayName": "Alerts" }
                            ]
                        }
                    }]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/delta",
            get(move || {
                let barrier = Arc::clone(&b_ch1);
                let link = ch1_delta.clone();
                async move {
                    barrier.wait().await;
                    Json(serde_json::json!({
                        "value": [{
                            "id": "m-ch1",
                            "createdDateTime": "2026-11-20T06:00:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "peer-1", "displayName": "Alice" } },
                            "body": { "contentType": "text", "content": "hello ch1" }
                        }],
                        "@odata.deltaLink": link
                    }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch2/messages/delta",
            get(move || {
                let barrier = Arc::clone(&b_ch2);
                let link = ch2_delta.clone();
                async move {
                    barrier.wait().await;
                    Json(serde_json::json!({
                        "value": [{
                            "id": "m-ch2",
                            "createdDateTime": "2026-11-20T06:01:00Z",
                            "messageType": "message",
                            "from": { "user": { "id": "peer-1", "displayName": "Alice" } },
                            "body": { "contentType": "text", "content": "hello ch2" }
                        }],
                        "@odata.deltaLink": link
                    }))
                }
            }),
        )
        .route(
            "/v1.0/communications/getPresencesByUserId",
            post(move || {
                let barrier = Arc::clone(&b_pres);
                async move {
                    barrier.wait().await;
                    Json(serde_json::json!({
                        "value": [{
                            "id": "peer-1",
                            "availability": "Available",
                            "activity": "Available"
                        }]
                    }))
                }
            }),
        );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let graph = regression_graph(addr);
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let mut chat_cache = ChatPollCache::new();
    let mut chat_cache_seeded = false;
    let mut chats_cursor_initialized = false;
    let mut rolling_cursor = 0usize;
    let pinned = HashSet::new();
    let mut presence_cache = PresencePollCache::new();

    tokio::time::timeout(
        Duration::from_secs(3),
        refresh_all_conversations_with_cache(
            &graph,
            &storage,
            &event_tx,
            &mut chat_cache,
            &mut chat_cache_seeded,
            &mut chats_cursor_initialized,
            &mut rolling_cursor,
            &pinned,
            None,
            None,
            Some(&mut presence_cache),
        ),
    )
    .await
    .expect("channel deltas and presence polling must execute concurrently")
    .unwrap();

    let mut events = Vec::new();
    while let Ok(ev) = event_rx.try_recv() {
        events.push(ev);
    }
    let teams_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::TeamsUpdated(_)))
        .expect("TeamsUpdated event must be emitted");
    let last_convs_pos = events
        .iter()
        .rposition(|e| matches!(e, CoreEvent::ConversationsUpdated(_)))
        .expect("ConversationsUpdated event must be emitted");
    assert!(
        teams_pos < last_convs_pos,
        "TeamsUpdated should be emitted before final post-delta ConversationsUpdated"
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, CoreEvent::PresenceUpdated(_))));
    assert!(storage
        .get_message("chan:t1:ch1", "m-ch1")
        .unwrap()
        .is_some());
    assert!(storage
        .get_message("chan:t1:ch2", "m-ch2")
        .unwrap()
        .is_some());

    server.abort();
}

#[tokio::test]
async fn poll_channels_tier3_rotating_runs_batch_concurrently_and_unmarks_transient_failures() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use tokio::sync::Barrier;

    // 5 channels in batch 1 (out of 6 total) so the round does not wrap yet and we can
    // verify ch3 (transient 500) is unmarked while ch1/ch2/ch4/ch5 stay marked polled.
    let barrier = Arc::new(Barrier::new(5));
    let ok_handler = |id: &'static str, base: String, barrier: Arc<Barrier>| {
        move || {
            let barrier = Arc::clone(&barrier);
            let link = format!("{base}/teams/t1/channels/{id}/messages/delta?s=1");
            async move {
                barrier.wait().await;
                Json(serde_json::json!({
                    "value": [{
                        "id": format!("m-{id}"),
                        "createdDateTime": "2026-11-20T07:00:00Z",
                        "messageType": "message",
                        "from": { "user": { "id": "u2", "displayName": "Alice" } },
                        "body": { "contentType": "text", "content": format!("msg {id}") }
                    }],
                    "@odata.deltaLink": link
                }))
            }
        }
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let b3 = Arc::clone(&barrier);

    let app = Router::new()
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/delta",
            get(ok_handler("ch1", base.clone(), Arc::clone(&barrier))),
        )
        .route(
            "/v1.0/teams/t1/channels/ch2/messages/delta",
            get(ok_handler("ch2", base.clone(), Arc::clone(&barrier))),
        )
        .route(
            "/v1.0/teams/t1/channels/ch3/messages/delta",
            get(move || {
                let barrier = Arc::clone(&b3);
                async move {
                    barrier.wait().await;
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({
                            "error": { "code": "InternalServerError", "message": "boom" }
                        })),
                    )
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch4/messages/delta",
            get(ok_handler("ch4", base.clone(), Arc::clone(&barrier))),
        )
        .route(
            "/v1.0/teams/t1/channels/ch5/messages/delta",
            get(ok_handler("ch5", base.clone(), Arc::clone(&barrier))),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let graph = regression_graph(addr);
    let storage = Storage::open_in_memory().unwrap();
    let mk_ch = |id: &str, name: &str| crate::models::ChannelSummary {
        id: id.to_string(),
        team_id: "t1".to_string(),
        team_name: "Eng".to_string(),
        display_name: name.to_string(),
        description: None,
        membership_type: "standard".to_string(),
        web_url: None,
    };
    storage
        .upsert_teams(&[TeamSummary {
            id: "t1".to_string(),
            display_name: "Eng".to_string(),
            description: None,
            channels: vec![
                mk_ch("ch1", "01-Alpha"),
                mk_ch("ch2", "02-Beta"),
                mk_ch("ch3", "03-Gamma"),
                mk_ch("ch4", "04-Delta"),
                mk_ch("ch5", "05-Epsilon"),
                mk_ch("ch6", "06-Zeta"),
            ],
        }])
        .unwrap();

    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let pinned = HashSet::new();
    let mut rotation = ChannelRotationState::default();
    let mut restricted = HashSet::new();

    let res = tokio::time::timeout(
        Duration::from_secs(3),
        poll_channels_tier3_rotating(
            &graph,
            &storage,
            &event_tx,
            None,
            &pinned,
            None,
            &mut rotation,
            &mut restricted,
        ),
    )
    .await
    .expect("channel rotation batch must execute concurrently");
    assert!(
        res.is_err(),
        "transient 500 must be surfaced to backoff tracker"
    );
    assert!(storage
        .get_message("chan:t1:ch1", "m-ch1")
        .unwrap()
        .is_some());
    assert!(storage
        .get_message("chan:t1:ch2", "m-ch2")
        .unwrap()
        .is_some());
    assert!(storage
        .get_message("chan:t1:ch4", "m-ch4")
        .unwrap()
        .is_some());
    assert!(storage
        .get_message("chan:t1:ch5", "m-ch5")
        .unwrap()
        .is_some());
    assert!(rotation.polled_in_round.contains("chan:t1:ch1"));
    assert!(rotation.polled_in_round.contains("chan:t1:ch2"));
    assert!(rotation.polled_in_round.contains("chan:t1:ch4"));
    assert!(rotation.polled_in_round.contains("chan:t1:ch5"));
    assert!(
        !rotation.polled_in_round.contains("chan:t1:ch3"),
        "failed channel must be unmarked so it retries on the next tick"
    );
    assert!(restricted.is_empty());

    server.abort();
}

// Track 5: a fresh page-1 /me/chats response must be able to replace a stale EOF (saved
// when the list was shorter) and a cleared, expired link; a later-page link is kept.
#[test]
fn chats_list_cursor_page_one_replaces_stale_eof_and_cleared_link() {
    let storage = Storage::open_in_memory().unwrap();
    let cursor = |storage: &Storage| {
        storage
            .get_sync_cursor(SyncCursor::CHATS_LIST_SCOPE)
            .unwrap()
            .expect("chat-list cursor saved")
    };
    let save = |delta_link: Option<&str>, oldest: Option<&str>| {
        storage
            .save_sync_cursor(&SyncCursor {
                scope_key: SyncCursor::CHATS_LIST_SCOPE.to_string(),
                delta_link: delta_link.map(str::to_string),
                oldest_msg_ts: oldest.map(str::to_string),
                synced_at: chrono::Utc::now().to_rfc3339(),
            })
            .unwrap();
    };
    let page2 = "https://graph.microsoft.com/v1.0/me/chats?$skiptoken=page2";

    // 1) Stored EOF + page 1 now has a nextLink: paging resumes.
    save(None, Some(SyncCursor::HISTORY_EOF));
    save_initial_chats_list_cursor(&storage, Some(page2.to_string())).unwrap();
    let resumed = cursor(&storage);
    assert_eq!(resumed.delta_link.as_deref(), Some(page2));
    assert!(!resumed.is_history_eof());

    // 2) A link saved by later paging is not rewound by another page-1 response.
    let page5 = "https://graph.microsoft.com/v1.0/me/chats?$skiptoken=page5";
    save(Some(page5), None);
    save_initial_chats_list_cursor(&storage, Some(page2.to_string())).unwrap();
    assert_eq!(cursor(&storage).delta_link.as_deref(), Some(page5));
    save_initial_chats_list_cursor(&storage, None).unwrap();
    assert_eq!(cursor(&storage).delta_link.as_deref(), Some(page5));

    // 3) An expired link cleared by load_older_chats is replaced by the fresh nextLink.
    save(None, None);
    save_initial_chats_list_cursor(&storage, Some(page2.to_string())).unwrap();
    assert_eq!(cursor(&storage).delta_link.as_deref(), Some(page2));

    // 4) A blank nextLink counts as none: page 1 is the whole list.
    save(Some("   "), None);
    save_initial_chats_list_cursor(&storage, Some("  ".to_string())).unwrap();
    let eof = cursor(&storage);
    assert!(eof.is_history_eof());
    assert_eq!(eof.delta_link, None);
}
