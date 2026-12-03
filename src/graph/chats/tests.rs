use std::collections::HashSet;

use super::{
    mapping::{map_graph_chat, GraphChat},
    messages::collect_batch_chat_messages,
    users::user_bind_url,
};
use crate::{
    graph::client::{BatchSubResponse, GraphClient},
    models::ConversationKind,
};

#[test]
fn test_user_bind_url_escapes_odata_key_and_keeps_plain_ids() {
    // GUIDs and ordinary addresses are byte-identical to the previous format!() output.
    for plain in [
        "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0",
        "alice@contoso.com",
        "first.last_x-y@sub.contoso.com",
    ] {
        assert_eq!(
            user_bind_url(plain),
            format!("https://graph.microsoft.com/v1.0/users('{plain}')")
        );
    }
    assert_eq!(
        user_bind_url("o'brien@contoso.com"),
        "https://graph.microsoft.com/v1.0/users('o''brien@contoso.com')"
    );
    assert_eq!(
        user_bind_url("user_ext.com#EXT#@tenant.onmicrosoft.com"),
        "https://graph.microsoft.com/v1.0/users('user_ext.com%23EXT%23@tenant.onmicrosoft.com')"
    );
    assert_eq!(
        user_bind_url("a b/c?d%e"),
        "https://graph.microsoft.com/v1.0/users('a%20b%2Fc%3Fd%25e')"
    );
}

#[test]
fn test_chat_title_and_unread_derivation_one_on_one() {
    let raw: GraphChat = serde_json::from_value(serde_json::json!({
        "id": "19:abc@unq.gbl.spaces",
        "chatType": "oneOnOne",
        "members": [
            { "userId": "me-1", "displayName": "Me" },
            { "userId": "peer-2", "displayName": "Alice" }
        ],
        "viewpoint": {
            "lastMessageReadDateTime": "2026-11-15T05:00:00Z"
        },
        "lastMessagePreview": {
            "id": "m100",
            "createdDateTime": "2026-11-15T06:00:00Z",
            "from": { "user": { "id": "peer-2", "displayName": "Alice" } },
            "body": { "contentType": "html", "content": "Hello" }
        }
    }))
    .unwrap();

    let summary = map_graph_chat(raw, Some("me-1"));
    assert_eq!(summary.kind, ConversationKind::OneOnOne);
    assert_eq!(summary.title, "Alice");
    assert_eq!(summary.peer_user_id.as_deref(), Some("peer-2"));
    assert_eq!(summary.unread_count, 1);
    assert_eq!(summary.last_msg_author.as_deref(), Some("Alice"));
}

#[test]
fn test_chat_title_group_without_topic_and_read_own_msg() {
    let raw: GraphChat = serde_json::from_value(serde_json::json!({
        "id": "19:grp@thread.v2",
        "chatType": "group",
        "topic": "",
        "members": [
            { "userId": "me-1", "displayName": "Me" },
            { "userId": "u2", "displayName": "Bob" },
            { "userId": "u3", "displayName": "Carol" },
            { "userId": "u4", "displayName": "Dave" },
            { "userId": "u5", "displayName": "Eve" },
            { "userId": "u6", "displayName": "Frank" }
        ],
        "viewpoint": {
            "lastMessageReadDateTime": "2026-11-15T05:00:00Z"
        },
        "lastMessagePreview": {
            "id": "m200",
            "createdDateTime": "2026-11-15T06:00:00Z",
            "from": { "user": { "id": "me-1", "displayName": "Me" } },
            "body": { "contentType": "text", "content": "Message I sent" }
        }
    }))
    .unwrap();

    let summary = map_graph_chat(raw, Some("me-1"));
    assert_eq!(summary.kind, ConversationKind::Group);
    assert_eq!(summary.title, "Bob, Carol, Dave, Eve");
    assert_eq!(summary.peer_user_id, None);
    // Sent by me -> unread_count must be 0
    assert_eq!(summary.unread_count, 0);
}

#[test]
fn test_chat_title_group_with_topic() {
    let raw: GraphChat = serde_json::from_value(serde_json::json!({
        "id": "19:grp2@thread.v2",
        "chatType": "group",
        "topic": "Backend Sprint",
        "members": [
            { "userId": "me-1", "displayName": "Me" },
            { "userId": "u2", "displayName": "Bob" }
        ]
    }))
    .unwrap();

    let summary = map_graph_chat(raw, Some("me-1"));
    assert_eq!(summary.title, "Backend Sprint");
    assert_eq!(summary.topic.as_deref(), Some("Backend Sprint"));
    assert_eq!(summary.unread_count, 0);
}

#[tokio::test]
async fn test_list_chats_page_orderby_fallback_and_pagination() {
    use axum::{extract::RawQuery, http::StatusCode, routing::get, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let ordered_attempts = Arc::new(AtomicUsize::new(0));
    let ordered_clone = ordered_attempts.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let page2_url = format!("{base}/me/chats?page=2");
    let page2_url_clone = page2_url.clone();

    let app = Router::new().route(
        "/v1.0/me/chats",
        get(move |RawQuery(q): RawQuery| {
            let ordered_attempts = ordered_clone.clone();
            let page2_url = page2_url_clone.clone();
            async move {
                let query = q.unwrap_or_default();
                if query.contains("orderby") {
                    let n = ordered_attempts.fetch_add(1, Ordering::SeqCst);
                    return match n {
                        0 | 1 => (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({
                                "error": { "code": "BadRequest", "message": "Invalid $orderby" }
                            })),
                        ),
                        2 => (
                            StatusCode::NOT_IMPLEMENTED,
                            Json(serde_json::json!({
                                "error": { "code": "NotImplemented", "message": "OrderBy unsupported" }
                            })),
                        ),
                        _ => (
                            StatusCode::FORBIDDEN,
                            Json(serde_json::json!({
                                "error": { "code": "Forbidden", "message": "Missing Chat.Read" }
                            })),
                        ),
                    };
                }
                if query.contains("page=2") {
                    return (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "value": [
                                { "id": "chat-2", "chatType": "group", "topic": "Dup" },
                                { "id": "chat-3", "chatType": "group", "topic": "Three" }
                            ]
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "value": [
                            { "id": "chat-1", "chatType": "group", "topic": "One" },
                            { "id": "chat-2", "chatType": "group", "topic": "Two" }
                        ],
                        "@odata.nextLink": page2_url
                    })),
                )
            }
        }),
    );

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: base,
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("me-1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg.clone(), auth.clone())
        .unwrap()
        .with_my_user_id("me-1");

    // Attempt 0: 400 Bad Request triggers fallback and memoizes unsupported $orderby
    let (p1, next) = client.list_chats_page(2, None).await.unwrap();
    assert_eq!(ordered_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(p1.len(), 2);
    assert_eq!(next.as_deref(), Some(page2_url.as_str()));

    // Subsequent call on the same client skips $orderby completely (ordered_attempts stays 1)
    let all = client.list_chats(10).await.unwrap();
    assert_eq!(ordered_attempts.load(Ordering::SeqCst), 1);
    let keys: Vec<&str> = all.iter().map(|c| c.conv_key.as_str()).collect();
    assert_eq!(keys, vec!["chat:chat-1", "chat:chat-2", "chat:chat-3"]);
    assert_eq!(all[0].title, "One");
    assert_eq!(all[1].title, "Two");
    assert_eq!(all[2].title, "Three");

    // Fresh client #2: 400 (n=1) -> fallback; fresh client #3: 501 Not Implemented (n=2) -> fallback
    let client_400 = GraphClient::new(cfg.clone(), auth.clone())
        .unwrap()
        .with_my_user_id("me-1");
    let (p1_400, _) = client_400.list_chats_page(2, None).await.unwrap();
    assert_eq!(p1_400.len(), 2);

    let client_501 = GraphClient::new(cfg.clone(), auth.clone())
        .unwrap()
        .with_my_user_id("me-1");
    let (p1_501, _) = client_501.list_chats_page(2, None).await.unwrap();
    assert_eq!(p1_501.len(), 2);

    // Fresh client #4: 403 Forbidden (n=3) must NOT trigger fallback
    let client_403 = GraphClient::new(cfg, auth).unwrap().with_my_user_id("me-1");
    let err = client_403.list_chats_page(2, None).await.unwrap_err();
    assert!(err.to_string().contains("403"));
}

#[tokio::test]
async fn test_list_chat_messages_page_skips_system_noise_and_paginates() {
    use axum::{extract::RawQuery, routing::get, Json, Router};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let p2_url = format!("{base}/chats/c1/messages?page=2");
    let p3_url = format!("{base}/chats/c1/messages?page=3");
    let p4_url = format!("{base}/chats/c1/messages?page=4");
    let (p2_c, p3_c, p4_c) = (p2_url.clone(), p3_url.clone(), p4_url.clone());

    let app = Router::new().route(
        "/v1.0/chats/c1/messages",
        get(move |RawQuery(q): RawQuery| {
            let (p2_url, p3_url, p4_url) = (p2_c.clone(), p3_c.clone(), p4_c.clone());
            async move {
                let query = q.unwrap_or_default();
                if query.contains("page=2") {
                    Json(serde_json::json!({
                        "value": [
                            {
                                "id": "sys-2",
                                "messageType": "systemEventMessage",
                                "createdDateTime": "2026-11-18T10:04:00Z",
                                "body": { "contentType": "html", "content": "<systemEventMessage/>" }
                            }
                        ],
                        "@odata.nextLink": p3_url
                    }))
                } else if query.contains("page=3") {
                    Json(serde_json::json!({
                        "value": [
                            {
                                "id": "m2",
                                "messageType": "message",
                                "createdDateTime": "2026-11-18T10:03:00Z",
                                "from": { "user": { "id": "u2", "displayName": "B" } },
                                "body": { "contentType": "text", "content": "second" }
                            },
                            {
                                "id": "m1",
                                "messageType": "message",
                                "createdDateTime": "2026-11-18T10:02:00Z",
                                "from": { "user": { "id": "u1", "displayName": "A" } },
                                "body": { "contentType": "text", "content": "first" }
                            }
                        ],
                        "@odata.nextLink": p4_url
                    }))
                } else if query.contains("page=4") {
                    Json(serde_json::json!({
                        "value": [
                            {
                                "id": "m0",
                                "messageType": "message",
                                "createdDateTime": "2026-11-18T10:01:00Z",
                                "from": { "user": { "id": "u1", "displayName": "A" } },
                                "body": { "contentType": "text", "content": "oldest" }
                            }
                        ]
                    }))
                } else {
                    Json(serde_json::json!({
                        "value": [
                            {
                                "id": "sys-1",
                                "messageType": "systemEventMessage",
                                "createdDateTime": "2026-11-18T10:05:00Z",
                                "body": { "contentType": "html", "content": "<systemEventMessage/>" }
                            }
                        ],
                        "@odata.nextLink": p2_url
                    }))
                }
            }
        }),
    );

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: base,
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("me-1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap().with_my_user_id("me-1");

    let (page, next) = client
        .list_chat_messages_page("c1", 20, None)
        .await
        .unwrap();
    let page_ids: Vec<&str> = page.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(page_ids, vec!["m1", "m2"]);
    assert_eq!(next.as_deref(), Some(p4_url.as_str()));

    let all = client.list_chat_messages("c1", 10).await.unwrap();
    let all_ids: Vec<&str> = all.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(all_ids, vec!["m0", "m1", "m2"]);
}

#[test]
fn batch_chat_messages_report_failed_subresponses_as_none() {
    let chat_ids = vec![
        "c-ok".to_string(),
        "c-throttled".to_string(),
        "c-missing".to_string(),
        "c-garbled".to_string(),
    ];
    let responses: Vec<BatchSubResponse> = serde_json::from_value(serde_json::json!([
        {
            "id": "1",
            "status": 429,
            "headers": { "Retry-After": "5" },
            "body": { "error": { "code": "TooManyRequests", "message": "throttled" } }
        },
        {
            "id": "0",
            "status": 200,
            "body": {
                "value": [{
                    "id": "m1",
                    "createdDateTime": "2026-11-20T09:00:00Z",
                    "messageType": "message",
                    "from": { "user": { "id": "u2", "displayName": "Alice" } },
                    "body": { "contentType": "html", "content": "<p>hi</p>" }
                }]
            }
        },
        { "id": "3", "status": 200, "body": { "value": "not a list" } }
    ]))
    .unwrap();

    let out = collect_batch_chat_messages(&chat_ids, responses, Some("u1"), 20);
    let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["c-ok", "c-throttled", "c-missing", "c-garbled"]);
    let ok = out[0].1.as_ref().expect("2xx sub-response yields messages");
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].msg_id, "m1");
    assert_eq!(ok[0].conv_key, "chat:c-ok");
    assert!(
        out[1].1.is_none(),
        "429 sub-response is a failure, not an empty chat"
    );
    assert!(out[2].1.is_none(), "a missing sub-response is a failure");
    assert!(out[3].1.is_none(), "an unparseable body is a failure");

    // A real empty chat is `Some(vec![])`.
    let empty: Vec<BatchSubResponse> = serde_json::from_value(serde_json::json!([
        { "id": "0", "status": 200, "body": { "value": [] } }
    ]))
    .unwrap();
    let out = collect_batch_chat_messages(&chat_ids[..1], empty, Some("u1"), 20);
    assert_eq!(out[0].1.as_deref(), Some(&[][..]));
}

/// Mock `/me/chats` with Graph-style paging: the nextLink carries the first page's `$top`.
async fn spawn_paged_chats_server(
    total: usize,
    ignore_top: bool,
) -> (GraphClient, tokio::task::JoinHandle<()>) {
    use axum::{extract::RawQuery, routing::get, Json, Router};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let route_base = base.clone();
    let app = Router::new().route(
        "/v1.0/me/chats",
        get(move |RawQuery(query): RawQuery| {
            let base = route_base.clone();
            async move {
                let q = query.unwrap_or_default();
                let param = |name: &str| {
                    q.split('&').find_map(|kv| {
                        let (k, v) = kv.split_once('=')?;
                        (k == name).then(|| v.parse::<usize>().ok()).flatten()
                    })
                };
                let top = if ignore_top {
                    50
                } else {
                    param("$top").unwrap_or(50)
                };
                let skip = param("$skiptoken").unwrap_or(0);
                let page: Vec<serde_json::Value> = (skip..total.min(skip + top))
                    .map(|i| {
                        serde_json::json!({
                            "id": format!("c{i:03}"),
                            "chatType": "group",
                            "topic": format!("Chat {i}"),
                            "lastUpdatedDateTime": "2026-11-21T09:00:00Z",
                            "members": []
                        })
                    })
                    .collect();
                let next_skip = skip + page.len();
                let mut body = serde_json::json!({ "value": page });
                if next_skip < total {
                    body["@odata.nextLink"] = serde_json::Value::String(format!(
                        "{base}/me/chats?$top={top}&$skiptoken={next_skip}"
                    ));
                }
                Json(body)
            }
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: base,
        ..crate::config::AppConfig::default()
    };
    let tokens = crate::auth::StoredTokens {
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
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg, auth).unwrap().with_my_user_id("u1");
    (graph, server)
}

// TEAMS-08: with limit 70 the second page (50 rows) is cut after 20. The cursor must lead
// back to that page; the old cursor pointed at page 3 and rows 70..100 were never listed.
#[tokio::test]
async fn regression_teams_08_chats_cursor_no_skip() {
    let (graph, server) = spawn_paged_chats_server(120, false).await;

    let first = graph.list_chats_with_cursor(70).await.unwrap();
    assert_eq!(first.chats.len(), 70);
    assert!(!first.eof);
    let mut seen: HashSet<String> = first.chats.iter().map(|c| c.conv_key.clone()).collect();
    assert_eq!(seen.len(), 70);

    // Follow the cursor the way the chat list does (`list_chats_page` until no link).
    let mut cursor = first.next_link.clone();
    assert!(
        cursor
            .as_deref()
            .is_some_and(|l| l.contains("$skiptoken=50")),
        "{cursor:?}"
    );
    let mut pages = 0;
    while let Some(link) = cursor {
        let (chats, next) = graph.list_chats_page(50, Some(&link)).await.unwrap();
        seen.extend(chats.into_iter().map(|c| c.conv_key));
        cursor = next;
        pages += 1;
        assert!(pages <= 5, "cursor must reach the end");
    }
    let expected: HashSet<String> = (0..120).map(|i| format!("chat:c{i:03}")).collect();
    assert_eq!(
        seen, expected,
        "following the cursor must not skip any chat"
    );

    server.abort();
}

#[tokio::test]
async fn chats_cursor_is_unchanged_when_no_page_is_cut() {
    let (graph, server) = spawn_paged_chats_server(120, false).await;

    // A limit that ends on a page boundary: the cursor is the next page, as before.
    let res = graph.list_chats_with_cursor(100).await.unwrap();
    assert_eq!(res.chats.len(), 100);
    assert!(!res.eof);
    assert!(
        res.next_link
            .as_deref()
            .is_some_and(|l| l.contains("$skiptoken=100")),
        "{:?}",
        res.next_link
    );

    // Everything fits: end of list, no cursor.
    let all = graph.list_chats_with_cursor(500).await.unwrap();
    assert_eq!(all.chats.len(), 120);
    assert!(all.eof);
    assert!(all.next_link.is_none());

    server.abort();
}

#[tokio::test]
async fn chats_cursor_restarts_when_first_page_over_returns() {
    // A server that ignores `$top` cuts the very first page: there is no link to re-read,
    // so the result says "not at the end, no cursor" and the caller starts over.
    let (graph, server) = spawn_paged_chats_server(120, true).await;
    let res = graph.list_chats_with_cursor(30).await.unwrap();
    assert_eq!(res.chats.len(), 30);
    assert!(res.next_link.is_none());
    assert!(!res.eof, "a cut first page is not the end of the list");
    server.abort();
}

#[tokio::test]
async fn search_users_memoizes_filter_unsupported_and_skips_fallback_on_403() {
    use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1) Server rejects `$filter` with 400 Request_UnsupportedQuery and supports plain `$top`.
    let filter_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));
    let fh = Arc::clone(&filter_hits);
    let bh = Arc::clone(&fallback_hits);
    let router = Router::new().route(
        "/v1.0/users",
        get(move |Query(q): Query<HashMap<String, String>>| {
            let fh = Arc::clone(&fh);
            let bh = Arc::clone(&bh);
            async move {
                if q.contains_key("$filter") {
                    fh.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": {
                                "code": "Request_UnsupportedQuery",
                                "message": "Unsupported query"
                            }
                        })),
                    )
                } else {
                    bh.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "value": [
                                { "id": "u1", "displayName": "Alice Smith", "mail": "alice@example.com" },
                                { "id": "u2", "displayName": "Bob Jones", "mail": "bob@example.com" }
                            ]
                        })),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..Default::default()
    };
    let tokens = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("me".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tokens.clone());
    let client = GraphClient::new(cfg, auth).unwrap().with_my_user_id("me");

    let r1 = client.search_users("ali", 10).await.unwrap();
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0].display_name, "Alice Smith");
    let r2 = client.search_users("bob", 10).await.unwrap();
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].display_name, "Bob Jones");

    assert_eq!(
        filter_hits.load(Ordering::SeqCst),
        1,
        "$filter failure should be memoized after the first unsupported error"
    );
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 2);
    server.abort();

    // 2) Server returns 403 Forbidden: must NOT issue a wasted second fallback call.
    let forbidden_hits = Arc::new(AtomicUsize::new(0));
    let f403 = Arc::clone(&forbidden_hits);
    let router_403 = Router::new().route(
        "/v1.0/users",
        get(move || {
            let f403 = Arc::clone(&f403);
            async move {
                f403.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": { "code": "Authorization_RequestDenied", "message": "Missing User.ReadBasic.All" }
                    })),
                )
            }
        }),
    );
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let server2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, router_403).await;
    });
    let cfg2 = crate::config::AppConfig {
        graph_base_url: format!("http://{addr2}/v1.0"),
        ..Default::default()
    };
    let auth2 = crate::auth::AuthManager::from_tokens(cfg2.clone(), tokens);
    let client2 = GraphClient::new(cfg2, auth2).unwrap().with_my_user_id("me");

    assert!(client2.search_users("ali", 10).await.is_err());
    assert_eq!(
        forbidden_hits.load(Ordering::SeqCst),
        1,
        "403 Forbidden must return immediately without a fallback request"
    );
    server2.abort();
}

#[tokio::test]
async fn read_state_and_reactions_send_graph_wire_values() {
    use axum::{
        extract::{Path, RawQuery},
        http::StatusCode,
        routing::{get, post},
        Json, Router,
    };
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    const TENANT: &str = "ef5caeba-6457-407b-bf24-703265ac7c31";
    let org_calls = Arc::new(AtomicUsize::new(0));
    let calls = org_calls.clone();
    let router = Router::new()
        .route(
            "/organization",
            get(move |RawQuery(query): RawQuery| async move {
                assert_eq!(query.as_deref(), Some("$select=id"));
                calls.fetch_add(1, Ordering::SeqCst);
                Json(json!({"value":[{"id":TENANT}]}))
            }),
        )
        .route(
            "/chats/chat/{action}",
            post(
                |Path(action): Path<String>, Json(body): Json<Value>| async move {
                    let mut expected = json!({"user":{"id":"me-1","tenantId":TENANT}});
                    match action.as_str() {
                        "markChatUnreadForUser" => {
                            expected["lastMessageReadDateTime"] = "2026-11-20T00:00:00Z".into()
                        }
                        "markChatReadForUser" => (),
                        _ => panic!("unexpected action {action}"),
                    }
                    assert_eq!(body, expected);
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/chats/chat/messages/msg/{action}",
            post(
                |Path(action): Path<String>, Json(body): Json<Value>| async move {
                    let emoji = match action.as_str() {
                        "setReaction" => "👍",
                        "unsetReaction" => "❤️",
                        _ => panic!("unexpected {action}"),
                    };
                    assert_eq!(body, json!({"reactionType":emoji}));
                    StatusCode::NO_CONTENT
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://{}", listener.local_addr().unwrap()),
        tenant_id: "organizations".into(),
        ..Default::default()
    };
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let stored = crate::auth::StoredTokens {
        access_token: "opaque".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "test".into(),
        tenant_id: "common".into(),
        user_id: Some("me-1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let make_client = |cfg: crate::config::AppConfig, tok| {
        let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
        GraphClient::new(cfg, auth).unwrap()
    };
    use base64::Engine;
    let token_claim =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!({"tid":TENANT}).to_string());
    let mut token = stored.clone();
    token.tenant_id = "fcc6caff-3f30-4e9b-90fa-75baed03f4ca".to_string();
    token.access_token = format!("e30.{token_claim}.sig");
    make_client(cfg.clone(), token)
        .mark_chat_read("chat")
        .await
        .unwrap();
    let mut configured = cfg.clone();
    configured.tenant_id = TENANT.into();
    make_client(configured, stored.clone())
        .mark_chat_read("chat")
        .await
        .unwrap();
    assert_eq!(org_calls.load(Ordering::SeqCst), 0);
    let client = make_client(cfg, stored);
    client.mark_chat_read("chat").await.unwrap();
    client
        .mark_chat_unread("chat", Some("2026-11-20T00:00:00Z"))
        .await
        .unwrap();
    assert_eq!(org_calls.load(Ordering::SeqCst), 1);
    let target = crate::models::ConversationTarget::Chat {
        chat_id: "chat".into(),
    };
    client
        .set_reaction(&target, "msg", None, "like", true)
        .await
        .unwrap();
    client
        .set_reaction(&target, "msg", None, "heart", false)
        .await
        .unwrap();
}
