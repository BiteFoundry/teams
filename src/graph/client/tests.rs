use std::{sync::Arc, time::Duration};

use reqwest::StatusCode;

use super::{
    transport::{parse_retry_after_secs, RetryClass},
    *,
};
use crate::auth::AuthManager;
use crate::config::AppConfig;

#[test]
fn test_resolve_url_relative_and_absolute() {
    let cfg = AppConfig {
        graph_base_url: "https://graph.microsoft.com/v1.0/".to_string(),
        ..Default::default()
    };
    let auth = AuthManager::new(cfg.clone()).unwrap_or_else(|_| {
        AuthManager::from_tokens(
            cfg.clone(),
            crate::auth::StoredTokens {
                access_token: "t".into(),
                refresh_token: None,
                expires_at: 9_999_999_999,
                client_id: "c".into(),
                tenant_id: "t".into(),
                user_id: None,
                user_display_name: None,
                user_email: None,
                auth_mode: "access_token".into(),
            },
        )
    });
    let client = GraphClient::new(cfg, auth).unwrap();
    assert_eq!(
        client.resolve_url("/me"),
        "https://graph.microsoft.com/v1.0/me"
    );
    assert_eq!(
        client.resolve_url("me/chats"),
        "https://graph.microsoft.com/v1.0/me/chats"
    );
    assert_eq!(
        client.resolve_url("https://graph.microsoft.com/v1.0/me/chats?$skiptoken=abc"),
        "https://graph.microsoft.com/v1.0/me/chats?$skiptoken=abc"
    );
    assert_eq!(
        client.resolve_url("http://127.0.0.1:8080/next"),
        "http://127.0.0.1:8080/next"
    );
}

#[test]
fn test_normalize_chat_message_and_reactions() {
    let json = serde_json::json!({
        "id": "1700000001",
        "messageType": "message",
        "createdDateTime": "2026-11-15T06:00:00Z",
        "lastModifiedDateTime": "2026-11-15T06:01:00Z",
        "subject": "Weekly Sync",
        "importance": "high",
        "from": {
            "user": { "id": "u-me", "displayName": "Alice" }
        },
        "body": {
            "contentType": "html",
            "content": "<blockquote itemtype=\"http://schema.skype.com/Reply\" itemid=\"1700000000\"><strong>Bob</strong><p>Original message</p></blockquote><p>This is a reply</p>"
        },
        "mentions": [
            {
                "id": 0,
                "mentionText": "Bob",
                "mentioned": { "user": { "id": "u-peer", "displayName": "Bob" } }
            }
        ],
        "reactions": [
            { "reactionType": "like", "user": { "user": { "id": "u-peer", "displayName": "Bob" } } },
            { "reactionType": "like", "user": { "user": { "id": "u-me", "displayName": "Alice" } } },
            { "reactionType": "heart", "user": { "user": { "id": "u-other", "displayName": "Carol" } } }
        ],
        "replies": [{ "id": "r1" }, { "id": "r2" }]
    });

    let raw: GraphChatMessage = serde_json::from_value(json).unwrap();
    let item = normalize_chat_message("chat:c1", None, Some("u-me"), raw);

    assert_eq!(item.msg_key, "chat:c1|1700000001");
    assert!(item.is_me);
    assert_eq!(item.author_name, "Alice");
    assert_eq!(item.subject.as_deref(), Some("Weekly Sync"));
    assert_eq!(item.importance, "high");
    assert_eq!(item.reply_to_id.as_deref(), Some("1700000000"));
    assert_eq!(item.reply_to_author.as_deref(), Some("Bob"));
    assert_eq!(item.reply_to_preview.as_deref(), Some("Original message"));
    assert_eq!(item.reply_count, 2);
    assert_eq!(item.mentions.len(), 1);
    assert_eq!(item.mentions[0].user_id, "u-peer");

    assert_eq!(item.reactions.len(), 2);
    assert_eq!(item.reactions[0].reaction_type, "like");
    assert_eq!(item.reactions[0].count, 2);
    assert!(item.reactions[0].me_reacted);
    assert_eq!(item.reactions[0].users, vec!["Bob", "Alice"]);
    assert_eq!(item.reactions[1].reaction_type, "heart");
    assert_eq!(item.reactions[1].count, 1);
    assert!(!item.reactions[1].me_reacted);
}

#[test]
fn test_normalize_chat_message_synthesizes_inline_hosted_image_attachment() {
    let json = serde_json::json!({
        "id": "m1",
        "messageType": "message",
        "createdDateTime": "2026-11-18T10:00:00Z",
        "from": {
            "user": { "id": "u-peer", "displayName": "Bob" }
        },
        "body": {
            "contentType": "html",
            "content": "<p><img src=\"https://graph.microsoft.com/v1.0/chats/19:abc/messages/m1/hostedContents/aWQ9MQ==/$value\"></p>"
        },
        "attachments": []
    });

    let raw: GraphChatMessage = serde_json::from_value(json).unwrap();
    let item = normalize_chat_message("chat:19:abc", None, Some("u-me"), raw);
    assert!(!is_pure_system_noise(&item));
    assert_eq!(item.attachments.len(), 1);
    assert_eq!(item.attachments[0].id, "hosted:aWQ9MQ==");
    assert_eq!(item.attachments[0].content_type, "hostedContent");
    assert_eq!(
        item.attachments[0].content_url.as_deref(),
        Some("https://graph.microsoft.com/v1.0/chats/19:abc/messages/m1/hostedContents/aWQ9MQ==/$value")
    );
    assert!(crate::img_preview::is_image_mime_or_name(
        &item.attachments[0].content_type,
        item.attachments[0].name.as_deref()
    ));
}

#[test]
fn test_retry_after_header_parsing() {
    let mut headers = reqwest::header::HeaderMap::new();
    assert_eq!(parse_retry_after_secs(&headers, 0), 1);
    assert_eq!(parse_retry_after_secs(&headers, 1), 2);
    assert_eq!(parse_retry_after_secs(&headers, 2), 4);

    headers.insert(reqwest::header::RETRY_AFTER, "7".parse().unwrap());
    assert_eq!(parse_retry_after_secs(&headers, 0), 7);
}

#[tokio::test]
async fn test_graph_resilience_401_429_and_batch_chunking() {
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tempfile::tempdir;

    let throttle_calls = Arc::new(AtomicUsize::new(0));
    let throttle_clone = throttle_calls.clone();
    let batch_calls = Arc::new(AtomicUsize::new(0));
    let batch_clone = batch_calls.clone();

    let app = Router::new()
        .route(
            "/tid/oauth2/v2.0/token",
            post(|| async {
                Json(serde_json::json!({
                    "access_token": "fresh-token",
                    "refresh_token": "rt-2",
                    "expires_in": 3600
                }))
            }),
        )
        .route(
            "/v1.0/me",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer fresh-token" {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "id": "u-1",
                            "displayName": "Alice",
                            "mail": "alice@example.com"
                        })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(serde_json::json!({
                            "error": { "code": "InvalidAuthenticationToken", "message": "expired" }
                        })),
                    )
                }
            }),
        )
        .route(
            "/v1.0/throttled",
            get(move || {
                let calls = throttle_clone.clone();
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("Retry-After", "1")],
                            Json(serde_json::json!({ "error": { "code": "TooManyRequests" } })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({ "ok": true })),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(body): Json<serde_json::Value>| {
                let calls = batch_clone.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let reqs = body["requests"].as_array().unwrap();
                    assert!(reqs.len() <= 20);
                    let responses: Vec<serde_json::Value> = reqs
                        .iter()
                        .map(|r| {
                            serde_json::json!({
                                "id": r["id"],
                                "status": 200,
                                "body": { "echo": r["url"] }
                            })
                        })
                        .collect();
                    Json(serde_json::json!({ "responses": responses }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let cfg = AppConfig {
        auth_base_url: format!("http://{addr}"),
        graph_base_url: format!("http://{addr}/v1.0"),
        tenant_id: "tid".into(),
        ..Default::default()
    };

    let tok = crate::auth::StoredTokens {
        access_token: "stale-token".into(),
        refresh_token: Some("rt-1".into()),
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: "cid".into(),
        tenant_id: "tid".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".into(),
    };
    let auth =
        AuthManager::from_tokens(cfg.clone(), tok).with_token_path(dir.path().join("creds.json"));
    let client = GraphClient::new(cfg, auth).unwrap();

    // 401 -> refresh -> retry succeeds
    let me = client.get_me().await.unwrap();
    assert_eq!(me.id, "u-1");
    assert_eq!(me.display_name, "Alice");

    // 429 -> Retry-After -> retry succeeds
    let val: serde_json::Value = client.get_json("/throttled").await.unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(throttle_calls.load(Ordering::SeqCst), 2);

    // $batch > 20 chunks into 2 requests
    let sub_reqs: Vec<BatchSubRequest> = (0..25)
        .map(|i| BatchSubRequest {
            id: i.to_string(),
            method: "GET".into(),
            url: format!("/items/{i}"),
            body: None,
            headers: None,
        })
        .collect();
    let batch_resps = client.batch(&sub_reqs).await.unwrap();
    assert_eq!(batch_resps.len(), 25);
    assert_eq!(batch_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_bearer_is_refused_for_hosts_outside_the_graph_origin() {
    let cfg = AppConfig {
        graph_base_url: "https://graph.microsoft.com/v1.0".to_string(),
        ..AppConfig::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "secret-token".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let client = GraphClient::new(cfg.clone(), AuthManager::from_tokens(cfg, tok)).unwrap();

    // Refused before any connection: the error names the host only, never the query.
    for url in [
        "https://evil.example/v1.0/me/chats?$skiptoken=SECRETCURSOR",
        "http://graph.microsoft.com/v1.0/me",
        "https://graph.microsoft.com.evil.example/v1.0/me",
    ] {
        let err = client
            .get_json::<serde_json::Value>(url)
            .await
            .expect_err("credentials must not leave the Graph origin");
        let msg = format!("{err:#}");
        assert!(
            msg.starts_with("Refusing to send Graph credentials to an unexpected host: "),
            "{msg}"
        );
        assert!(
            !msg.contains("SECRETCURSOR") && !msg.contains("secret-token"),
            "{msg}"
        );
    }
    let err = client
        .post_json::<_, serde_json::Value>("https://evil.example/collect", &serde_json::json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Refusing to send Graph credentials to an unexpected host: evil.example"
    );
}

#[test]
fn test_retry_class_never_replays_writes_after_gateway_errors() {
    for status in [
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::SERVICE_UNAVAILABLE,
    ] {
        assert!(RetryClass::Idempotent.retries_status(status));
        assert!(RetryClass::NonIdempotent.retries_status(status));
    }
    for status in [StatusCode::BAD_GATEWAY, StatusCode::GATEWAY_TIMEOUT] {
        assert!(RetryClass::Idempotent.retries_status(status));
        assert!(!RetryClass::NonIdempotent.retries_status(status));
    }
    for status in [StatusCode::INTERNAL_SERVER_ERROR, StatusCode::NOT_FOUND] {
        assert!(!RetryClass::Idempotent.retries_status(status));
        assert!(!RetryClass::NonIdempotent.retries_status(status));
    }
}

#[tokio::test]
async fn test_rename_upload_put_not_retried_on_gateway_error() {
    use axum::{http::StatusCode, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = Router::new().fallback(move || {
        let hits = counter.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            (
                StatusCode::BAD_GATEWAY,
                [("Retry-After", "0")],
                "bad gateway",
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let client = GraphClient::new(cfg.clone(), AuthManager::from_tokens(cfg, tok)).unwrap();

    let err = client
        .put_bytes::<serde_json::Value>(
            "/me/drive/root:/a.txt:/content?@microsoft.graph.conflictBehavior=rename",
            b"data".to_vec(),
            Some("application/octet-stream"),
        )
        .await
        .expect_err("a 502 on a rename upload must not be replayed");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(format!("{err:#}").contains("): 502"), "{err:#}");
}

#[test]
fn test_retry_after_cap_at_30_secs() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::RETRY_AFTER, "3600".parse().unwrap());
    assert_eq!(parse_retry_after_secs(&headers, 0), 30);

    headers.insert(reqwest::header::RETRY_AFTER, "0".parse().unwrap());
    assert_eq!(parse_retry_after_secs(&headers, 0), 1);
}

#[tokio::test]
async fn test_502_504_retries_and_single_flight_resolve_my_user_id() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let gateway_calls = Arc::new(AtomicUsize::new(0));
    let gw_clone = gateway_calls.clone();
    let me_calls = Arc::new(AtomicUsize::new(0));
    let me_clone = me_calls.clone();

    let app = Router::new()
        .route(
            "/v1.0/gateway-flaky",
            get(move || {
                let calls = gw_clone.clone();
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    match n {
                        0 => (
                            StatusCode::BAD_GATEWAY,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({ "error": { "code": "BadGateway" } })),
                        ),
                        1 => (
                            StatusCode::GATEWAY_TIMEOUT,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({ "error": { "code": "GatewayTimeout" } })),
                        ),
                        _ => (
                            StatusCode::OK,
                            [("Retry-After", "0")],
                            Json(serde_json::json!({ "ok": true })),
                        ),
                    }
                }
            }),
        )
        .route(
            "/v1.0/me",
            get(move || {
                let calls = me_clone.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Json(serde_json::json!({
                        "id": "single-flight-u1",
                        "displayName": "Single Flight",
                        "mail": "sf@example.com"
                    }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap();

    let gw_res: serde_json::Value = client.get_json("/gateway-flaky").await.unwrap();
    assert_eq!(gw_res["ok"], true);
    assert_eq!(gateway_calls.load(Ordering::SeqCst), 3);

    let (r1, r2, r3, r4) = tokio::join!(
        client.resolve_my_user_id(),
        client.resolve_my_user_id(),
        client.resolve_my_user_id(),
        client.resolve_my_user_id(),
    );
    assert_eq!(r1.as_deref(), Some("single-flight-u1"));
    assert_eq!(r2.as_deref(), Some("single-flight-u1"));
    assert_eq!(r3.as_deref(), Some("single-flight-u1"));
    assert_eq!(r4.as_deref(), Some("single-flight-u1"));
    assert_eq!(me_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn batch_executes_multiple_chunks_concurrently_and_preserves_order() {
    use axum::{routing::post, Json, Router};
    use tokio::sync::Barrier;

    let barrier = Arc::new(Barrier::new(2));
    let b_clone = Arc::clone(&barrier);

    let app = Router::new().route(
        "/v1.0/$batch",
        post(move |Json(payload): Json<serde_json::Value>| {
            let barrier = Arc::clone(&b_clone);
            async move {
                // Both chunks MUST be in flight simultaneously or this barrier deadlocks.
                barrier.wait().await;
                let reqs = payload["requests"].as_array().cloned().unwrap_or_default();
                let responses: Vec<serde_json::Value> = reqs
                    .into_iter()
                    .map(|r| {
                        let id = r["id"].as_str().unwrap_or("").to_string();
                        serde_json::json!({
                            "id": id,
                            "status": 200,
                            "body": { "echo": id }
                        })
                    })
                    .collect();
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
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");

    let sub_reqs: Vec<BatchSubRequest> = (0..25)
        .map(|i| BatchSubRequest {
            id: i.to_string(),
            method: "GET".to_string(),
            url: format!("/teams/t{i}/channels"),
            body: None,
            headers: None,
        })
        .collect();

    let res = tokio::time::timeout(Duration::from_secs(3), client.batch(&sub_reqs))
        .await
        .expect("batch chunks must overlap concurrently instead of running serially")
        .unwrap();
    let ids: Vec<String> = res.into_iter().map(|r| r.id).collect();
    let expected: Vec<String> = (0..25).map(|i| i.to_string()).collect();
    assert_eq!(ids, expected, "chunk response ordering must be preserved");
    server.abort();
}

#[test]
fn test_should_send_bearer_origin_guard() {
    let base = "https://graph.microsoft.com/v1.0";
    assert!(should_send_bearer(base, "/me/drive/items/1/content"));
    assert!(should_send_bearer(
        base,
        "/chats/c1/messages/m1/hostedContents/1/$value"
    ));
    assert!(should_send_bearer(
        base,
        "https://graph.microsoft.com/v1.0/shares/123"
    ));
    assert!(should_send_bearer(
        base,
        "https://cdn.microsoft.com/file.bin"
    ));
    assert!(!should_send_bearer(base, "https://evil.example.com/steal"));
    assert!(!should_send_bearer(base, "https://evil.example.com/x.png"));
    assert!(!should_send_bearer(base, "//evil.example.com/x.png"));
    assert!(!should_send_bearer(
        base,
        "https://contoso.sharepoint.com/sites/a/doc.pdf"
    ));
    assert!(!should_send_bearer(
        base,
        "http://graph.microsoft.com/v1.0/me"
    ));

    let mock_base = "http://127.0.0.1:4567/v1.0";
    assert!(should_send_bearer(
        mock_base,
        "http://127.0.0.1:4567/files/a.bin"
    ));
    assert!(should_send_bearer(
        mock_base,
        "http://localhost:4567/files/a.bin"
    ));
    assert!(!should_send_bearer(
        mock_base,
        "http://127.0.0.1:9999/files/a.bin"
    ));
}
