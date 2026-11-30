use super::mutations::{build_chat_message_payload, message_item_path};
use crate::{
    graph::client::{extract_graph_http_status, GraphClient},
    models::{
        ChannelSummary, ConversationTarget, InlineImageUpload, MentionInfo, OutgoingMessage,
        UploadedReferenceAttachment,
    },
};

#[test]
fn test_build_chat_message_payload_auto_inserts_attachment_and_hosted_tags() {
    let outgoing = OutgoingMessage {
        subject: Some("Announcement".into()),
        body_html: "<p>Please check the file</p>".into(),
        mentions: vec![MentionInfo {
            id: 0,
            user_id: "u-1".into(),
            display_name: "Alice".into(),
        }],
        attachments: vec![UploadedReferenceAttachment {
            id: "153fa47d-18c9-4179-be08-9879815a9f90".into(),
            name: "report.pdf".into(),
            content_url: "https://contoso.sharepoint.com/report.pdf".into(),
            size: 1234,
            drive_item_id: Some("item-1".into()),
        }],
        inline_images: vec![InlineImageUpload {
            temp_id: "1".into(),
            mime_type: "image/png".into(),
            bytes: vec![1, 2, 3, 4],
            file_name: Some("clip.png".into()),
        }],
        importance: Some("urgent".into()),
        quote_reply_to: None,
    };

    let payload = build_chat_message_payload(&outgoing, None);
    let content = payload["body"]["content"].as_str().unwrap();
    assert!(
        content.contains("<attachment id=\"153fa47d-18c9-4179-be08-9879815a9f90\"></attachment>")
    );
    assert!(content.contains("<img src=\"../hostedContents/1/$value\" alt=\"clip.png\">"));
    assert_eq!(payload["subject"], "Announcement");
    assert_eq!(payload["importance"], "urgent");
    assert_eq!(payload["attachments"][0]["contentType"], "reference");
    assert_eq!(
        payload["hostedContents"][0]["@microsoft.graph.temporaryId"],
        "1"
    );
    assert_eq!(payload["hostedContents"][0]["contentBytes"], "AQIDBA==");
    assert_eq!(payload["mentions"][0]["mentioned"]["user"]["id"], "u-1");
}

#[test]
fn test_message_item_path_routing() {
    let chat = ConversationTarget::Chat {
        chat_id: "c1".into(),
    };
    assert_eq!(
        message_item_path(&chat, "m1", None),
        "/chats/c1/messages/m1"
    );

    let chan = ConversationTarget::Channel {
        team_id: "t1".into(),
        channel_id: "ch1".into(),
    };
    assert_eq!(
        message_item_path(&chan, "m1", None),
        "/teams/t1/channels/ch1/messages/m1"
    );
    assert_eq!(
        message_item_path(&chan, "r1", Some("m1")),
        "/teams/t1/channels/ch1/messages/m1/replies/r1"
    );
}

#[tokio::test]
async fn test_channel_messages_page_inline_replies_and_thread_multipage() {
    use axum::{extract::RawQuery, routing::get, Json, Router};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let ch_p2 = format!("{base}/teams/t1/channels/ch1/messages?page=2");
    let rep_p2 = format!("{base}/teams/t1/channels/ch1/messages/root-2/replies?page=2");
    let ch_p2_c = ch_p2.clone();
    let rep_p2_c = rep_p2.clone();

    let app = Router::new()
        .route(
            "/v1.0/teams/t1/channels/ch1/messages",
            get(move |RawQuery(q): RawQuery| {
                let ch_p2 = ch_p2_c.clone();
                async move {
                    let query = q.unwrap_or_default();
                    if query.contains("page=2") {
                        Json(serde_json::json!({
                            "value": [
                                {
                                    "id": "root-1",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:00:00Z",
                                    "from": { "user": { "id": "u1", "displayName": "A" } },
                                    "body": { "contentType": "text", "content": "oldest root" },
                                    "replies": [
                                        {
                                            "id": "rep-1a",
                                            "messageType": "message",
                                            "createdDateTime": "2026-11-18T10:00:30Z",
                                            "from": { "user": { "id": "u2", "displayName": "B" } },
                                            "body": { "contentType": "text", "content": "reply 1a" }
                                        }
                                    ]
                                }
                            ]
                        }))
                    } else {
                        Json(serde_json::json!({
                            "value": [
                                {
                                    "id": "root-3",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:03:00Z",
                                    "from": { "user": { "id": "u1", "displayName": "A" } },
                                    "body": { "contentType": "text", "content": "newest root" },
                                    "replies": []
                                },
                                {
                                    "id": "root-2",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:01:00Z",
                                    "from": { "user": { "id": "u1", "displayName": "A" } },
                                    "body": { "contentType": "text", "content": "middle root" },
                                    "replies": [
                                        {
                                            "id": "rep-2a",
                                            "messageType": "message",
                                            "createdDateTime": "2026-11-18T10:02:00Z",
                                            "from": { "user": { "id": "u2", "displayName": "B" } },
                                            "body": { "contentType": "text", "content": "reply 2a" }
                                        }
                                    ]
                                }
                            ],
                            "@odata.nextLink": ch_p2
                        }))
                    }
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels/ch1/messages/root-2/replies",
            get(move |RawQuery(q): RawQuery| {
                let rep_p2 = rep_p2_c.clone();
                async move {
                    let query = q.unwrap_or_default();
                    if query.contains("page=2") {
                        Json(serde_json::json!({
                            "value": [
                                {
                                    "id": "rep-2a",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:01:30Z",
                                    "from": { "user": { "id": "u2", "displayName": "B" } },
                                    "body": { "contentType": "text", "content": "first reply" }
                                }
                            ]
                        }))
                    } else {
                        Json(serde_json::json!({
                            "value": [
                                {
                                    "id": "rep-2c",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:03:00Z",
                                    "from": { "user": { "id": "u2", "displayName": "B" } },
                                    "body": { "contentType": "text", "content": "third reply" }
                                },
                                {
                                    "id": "rep-2b",
                                    "messageType": "message",
                                    "createdDateTime": "2026-11-18T10:02:00Z",
                                    "from": { "user": { "id": "u1", "displayName": "A" } },
                                    "body": { "contentType": "text", "content": "second reply" }
                                }
                            ],
                            "@odata.nextLink": rep_p2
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

    let (p1, next) = client
        .list_channel_messages_page("t1", "ch1", 50, None)
        .await
        .unwrap();
    let p1_ids: Vec<&str> = p1.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(p1_ids, vec!["root-2", "rep-2a", "root-3"]);
    assert_eq!(p1[1].parent_msg_id.as_deref(), Some("root-2"));
    assert_eq!(next.as_deref(), Some(ch_p2.as_str()));

    // limit = 2 root posts preserves inline expanded reply rep-2a as well
    let limited = client.list_channel_messages("t1", "ch1", 2).await.unwrap();
    let limited_ids: Vec<&str> = limited.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(limited_ids, vec!["root-2", "rep-2a", "root-3"]);

    // Multi-page thread replies
    let replies = client
        .list_thread_replies("t1", "ch1", "root-2", 100)
        .await
        .unwrap();
    let reply_ids: Vec<&str> = replies.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(reply_ids, vec!["rep-2a", "rep-2b", "rep-2c"]);
}

#[tokio::test]
async fn fetch_thread_replies_walks_oldest_first_pages_to_return_latest() {
    use axum::{extract::Query, routing::get, Json, Router};
    use std::collections::HashMap;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let page2_url = format!("{base}/teams/t1/channels/ch1/messages/root-1/replies?page=2");
    let p2_clone = page2_url.clone();

    let router = Router::new().route(
        "/v1.0/teams/t1/channels/ch1/messages/root-1/replies",
        get(move |Query(q): Query<HashMap<String, String>>| {
            let next = p2_clone.clone();
            async move {
                let is_p2 = q.get("page").map(String::as_str) == Some("2");
                let (start, end) = if is_p2 {
                    (50usize, 60usize)
                } else {
                    (0usize, 50usize)
                };
                let vals: Vec<serde_json::Value> = (start..end)
                    .map(|i| {
                        serde_json::json!({
                            "id": format!("rep-{i:02}"),
                            "messageType": "message",
                            "createdDateTime": format!("2026-11-20T10:{:02}:00Z", i),
                            "from": { "user": { "id": "u1", "displayName": "Alice" } },
                            "body": { "contentType": "text", "content": format!("reply {i}") }
                        })
                    })
                    .collect();
                if is_p2 {
                    Json(serde_json::json!({ "value": vals }))
                } else {
                    Json(serde_json::json!({ "value": vals, "@odata.nextLink": next }))
                }
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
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

    let replies = client
        .list_thread_replies("t1", "ch1", "root-1", 50)
        .await
        .unwrap();
    assert_eq!(replies.len(), 50);
    assert_eq!(replies.first().unwrap().msg_id, "rep-10");
    assert_eq!(replies.last().unwrap().msg_id, "rep-59");
}

#[tokio::test]
async fn list_joined_teams_with_channels_overlaps_pagination_and_fallback_preserving_order() {
    use axum::{
        http::StatusCode,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Barrier;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1.0");
    let t1_page2 = format!("{base}/teams/t1/channels?page=2");
    let t1_page2_for_batch = t1_page2.clone();

    // Both t1's pagination follow-up AND t2's fallback must arrive together to pass the barrier.
    let barrier = Arc::new(Barrier::new(2));
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);

    let router = Router::new()
        .route(
            "/v1.0/me/joinedTeams",
            get(|| async {
                Json(serde_json::json!({
                    "value": [
                        { "id": "t1", "displayName": "Team One" },
                        { "id": "t2", "displayName": "Team Two" },
                        { "id": "t3", "displayName": "Team Three" }
                    ]
                }))
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move || {
                let next = t1_page2_for_batch.clone();
                async move {
                    Json(serde_json::json!({
                        "responses": [
                            {
                                "id": "0",
                                "status": 200,
                                "body": {
                                    "value": [{ "id": "c1a", "displayName": "General" }],
                                    "@odata.nextLink": next
                                }
                            },
                            {
                                "id": "1",
                                "status": 500,
                                "body": { "error": { "code": "InternalServerError", "message": "retry direct" } }
                            },
                            {
                                "id": "2",
                                "status": 403,
                                "body": { "error": { "code": "Forbidden", "message": "denied" } }
                            }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t1/channels",
            get(move || {
                let barrier = Arc::clone(&b1);
                async move {
                    barrier.wait().await;
                    Json(serde_json::json!({
                        "value": [{ "id": "c1b", "displayName": "Random" }]
                    }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t2/channels",
            get(move || {
                let barrier = Arc::clone(&b2);
                async move {
                    barrier.wait().await;
                    Json(serde_json::json!({
                        "value": [{ "id": "c2a", "displayName": "Design" }]
                    }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t3/channels",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": { "code": "Forbidden", "message": "denied" }
                    })),
                )
            }),
        );

    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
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

    let joined = tokio::time::timeout(
        Duration::from_secs(3),
        client.list_joined_teams_with_channels(),
    )
    .await
    .expect("per-team channel pagination and fallback must overlap concurrently")
    .unwrap();

    let team_ids: Vec<&str> = joined.teams.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(team_ids, vec!["t1", "t2", "t3"]);
    let t1_ch: Vec<&str> = joined.teams[0]
        .channels
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(t1_ch, vec!["c1a", "c1b"]);
    let t2_ch: Vec<&str> = joined.teams[1]
        .channels
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(t2_ch, vec!["c2a"]);
    assert!(joined.teams[2].channels.is_empty());
    assert_eq!(joined.channel_errors.len(), 1);
    assert_eq!(joined.channel_errors[0].team_id, "t3");
    assert_eq!(joined.channel_errors[0].status, Some(403));

    server.abort();
}

fn track5_channel_client(base: String) -> GraphClient {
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
    GraphClient::new(cfg, auth).unwrap().with_my_user_id("me-1")
}

// Track 5: /allChannels lists channels shared into the team; 403/404 falls back to
// /channels, while other errors are not masked by the fallback.
#[tokio::test]
async fn list_team_channels_uses_all_channels_with_fallback_on_403_404() {
    use axum::{http::StatusCode, routing::get, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let own_hits = Arc::new(AtomicUsize::new(0));
    let own_hits_shared = Arc::clone(&own_hits);
    let own_hits_bad = Arc::clone(&own_hits);
    let router = Router::new()
        .route(
            "/v1.0/teams/t-all/allChannels",
            get(|| async {
                Json(serde_json::json!({
                    "value": [
                        { "id": "ch-gen", "displayName": "General", "membershipType": "standard" },
                        { "id": "ch-in", "displayName": "Partner Room", "membershipType": "shared" }
                    ]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t-all/channels",
            get(move || {
                let hits = Arc::clone(&own_hits_shared);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({ "value": [] }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t-forbidden/allChannels",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": { "code": "Forbidden", "message": "Shared channels are disabled" }
                    })),
                )
            }),
        )
        .route(
            "/v1.0/teams/t-forbidden/channels",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "ch-own", "displayName": "General", "membershipType": "standard" }]
                }))
            }),
        )
        // t-legacy has no /allChannels route: the mock answers 404.
        .route(
            "/v1.0/teams/t-legacy/channels",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "ch-legacy", "displayName": "Ops", "membershipType": "private" }]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t-bad/allChannels",
            get(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": { "code": "BadRequest", "message": "bad select" }
                    })),
                )
            }),
        )
        .route(
            "/v1.0/teams/t-bad/channels",
            get(move || {
                let hits = Arc::clone(&own_hits_bad);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({ "value": [] }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client = track5_channel_client(format!("http://{addr}/v1.0"));

    let ids = |chs: &[ChannelSummary]| -> Vec<(String, String)> {
        chs.iter()
            .map(|c| (c.id.clone(), c.membership_type.clone()))
            .collect()
    };
    let all = client.list_team_channels("t-all", "All").await.unwrap();
    assert_eq!(
        ids(&all),
        vec![
            ("ch-gen".to_string(), "standard".to_string()),
            ("ch-in".to_string(), "shared".to_string())
        ]
    );

    let forbidden = client
        .list_team_channels("t-forbidden", "Forbidden")
        .await
        .unwrap();
    assert_eq!(
        ids(&forbidden),
        vec![("ch-own".to_string(), "standard".to_string())]
    );

    let legacy = client
        .list_team_channels("t-legacy", "Legacy")
        .await
        .unwrap();
    assert_eq!(
        ids(&legacy),
        vec![("ch-legacy".to_string(), "private".to_string())]
    );

    let bad = client.list_team_channels("t-bad", "Bad").await;
    let err = format!("{:#}", bad.expect_err("a 400 is not a missing endpoint"));
    assert_eq!(extract_graph_http_status(&err), Some(400));
    assert_eq!(
        own_hits.load(Ordering::SeqCst),
        0,
        "/channels is only asked when /allChannels answers 403/404"
    );

    server.abort();
}

// Track 5: the joined-teams $batch asks /allChannels; a 403/404 sub-response re-lists the
// team's own channels instead of reporting the team as failed.
#[tokio::test]
async fn joined_teams_batch_requests_all_channels_and_falls_back_per_team() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{Arc, Mutex};

    let batch_urls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let batch_urls_c = Arc::clone(&batch_urls);
    let router = Router::new()
        .route(
            "/v1.0/me/joinedTeams",
            get(|| async {
                Json(serde_json::json!({
                    "value": [
                        { "id": "t-all", "displayName": "All" },
                        { "id": "t-forbidden", "displayName": "Forbidden" },
                        { "id": "t-legacy", "displayName": "Legacy" }
                    ]
                }))
            }),
        )
        .route(
            "/v1.0/$batch",
            post(move |Json(body): Json<serde_json::Value>| {
                let urls = Arc::clone(&batch_urls_c);
                async move {
                    let reqs = body["requests"].as_array().cloned().unwrap_or_default();
                    let responses: Vec<serde_json::Value> = reqs
                        .iter()
                        .map(|req| {
                            let id = req["id"].as_str().unwrap_or("0");
                            let url = req["url"].as_str().unwrap_or("");
                            urls.lock().unwrap().push(url.to_string());
                            if url.contains("/teams/t-all/allChannels") {
                                serde_json::json!({
                                    "id": id,
                                    "status": 200,
                                    "body": { "value": [
                                        { "id": "ch-gen", "displayName": "General", "membershipType": "standard" },
                                        { "id": "ch-in", "displayName": "Partner Room", "membershipType": "shared" }
                                    ] }
                                })
                            } else if url.contains("/teams/t-forbidden/") {
                                serde_json::json!({
                                    "id": id,
                                    "status": 403,
                                    "body": { "error": { "code": "Forbidden", "message": "denied" } }
                                })
                            } else {
                                serde_json::json!({
                                    "id": id,
                                    "status": 404,
                                    "body": { "error": { "code": "NotFound", "message": "missing" } }
                                })
                            }
                        })
                        .collect();
                    Json(serde_json::json!({ "responses": responses }))
                }
            }),
        )
        .route(
            "/v1.0/teams/t-forbidden/channels",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "ch-own", "displayName": "General" }]
                }))
            }),
        )
        .route(
            "/v1.0/teams/t-legacy/channels",
            get(|| async {
                Json(serde_json::json!({
                    "value": [{ "id": "ch-legacy", "displayName": "Ops" }]
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client = track5_channel_client(format!("http://{addr}/v1.0"));

    let joined = client.list_joined_teams_with_channels().await.unwrap();
    let urls = batch_urls.lock().unwrap().clone();
    assert_eq!(urls.len(), 3);
    assert!(
        urls.iter().all(|u| u.contains("/allChannels?")),
        "batch asks /allChannels: {urls:?}"
    );
    assert!(
        joined.channel_errors.is_empty(),
        "{:?}",
        joined.channel_errors
    );
    let channel_ids = |idx: usize| -> Vec<&str> {
        joined.teams[idx]
            .channels
            .iter()
            .map(|c| c.id.as_str())
            .collect()
    };
    assert_eq!(channel_ids(0), vec!["ch-gen", "ch-in"]);
    assert_eq!(joined.teams[0].channels[1].membership_type, "shared");
    assert_eq!(channel_ids(1), vec!["ch-own"]);
    assert_eq!(channel_ids(2), vec!["ch-legacy"]);

    server.abort();
}
