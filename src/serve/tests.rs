use axum::http::{header, HeaderMap, Method, StatusCode};
use bitefoundry_serve::{
    is_loopback_host_header, normalize_origin, origin_allowed, validate_bind_and_auth, ServeAuth,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::{types::parse_mention_inputs, *};
use crate::{
    auth::AuthManager,
    models::{ConversationKind, ConversationTarget},
};

async fn spawn_test_server(token: Option<String>) -> String {
    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-123");
    let storage = Storage::open_in_memory().unwrap();
    let router = build_router(cfg, graph, storage, token);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn health_is_public_and_protected_routes_require_bearer_token() {
    let base = spawn_test_server(Some("secret-token".to_string())).await;
    let client = reqwest::Client::new();

    // /health must succeed without Authorization header
    let res = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: HealthResponse = res.json().await.unwrap();
    assert!(body.ok);
    assert_eq!(body.user_id.as_deref(), Some("me-123"));
    assert_eq!(body.version, env!("CARGO_PKG_VERSION"));

    // Protected route without token -> 401 structured JSON error
    let res = client
        .get(format!("{base}/conversations"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let err: Value = res.json().await.unwrap();
    assert_eq!(err["ok"], false);
    assert_eq!(err["error"]["code"], "unauthorized");
    assert!(err["error"]["message"].as_str().is_some());

    // Protected route with wrong token -> 401
    let res = client
        .get(format!("{base}/conversations"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Protected route with valid token -> 200
    let res = client
        .get(format!("{base}/conversations"))
        .bearer_auth("secret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let data: Value = res.json().await.unwrap();
    assert!(data["conversations"].is_array());
}

#[tokio::test]
async fn validation_rejects_empty_bodies_and_bad_queries() {
    let base = spawn_test_server(None).await;
    let client = reqwest::Client::new();

    let res = client
        .post(format!("{base}/chats"))
        .json(&json!({ "members": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = client
        .get(format!("{base}/search?q=%20%20"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = client
        .get(format!("{base}/conversations?kind=bogus"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = client
        .post(format!("{base}/presence"))
        .json(&json!({ "availability": "InvalidState" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = client
        .post(format!("{base}/conversations/chat%3A1/messages"))
        .json(&json!({ "markdown": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn parses_mention_inputs_both_formats() {
    let parsed = parse_mention_inputs(&[
        MentionInput::Spec("u1:Alice".to_string()),
        MentionInput::Object {
            id: Some(5),
            user_id: "u2".to_string(),
            display_name: "Bob".to_string(),
        },
    ])
    .unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].id, 0);
    assert_eq!(parsed[0].user_id, "u1");
    assert_eq!(parsed[1].id, 5);
    assert_eq!(parsed[1].display_name, "Bob");
}

#[tokio::test]
async fn offline_routes_resolve_url_encoded_conv_key_and_search() {
    use crate::models::MessageItem;

    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();

    let conv = crate::models::ConversationSummary {
        conv_key: "chat:19:room1@thread.v2".to_string(),
        target: ConversationTarget::Chat {
            chat_id: "19:room1@thread.v2".to_string(),
        },
        kind: ConversationKind::OneOnOne,
        team_id: None,
        team_name: None,
        title: "Alice".to_string(),
        topic: None,
        unread_count: 1,
        last_read_at: None,
        last_msg_id: Some("m1".to_string()),
        last_msg_author: Some("Alice".to_string()),
        last_msg_preview: Some("Deploy complete".to_string()),
        last_updated_at: Some("2026-11-15T06:00:00Z".to_string()),
        pinned: false,
        peer_user_id: Some("u-alice".to_string()),
        web_url: None,
    };
    storage.upsert_conversations(&[conv]).unwrap();
    storage
        .upsert_messages(&[MessageItem {
            msg_key: "chat:19:room1@thread.v2|m1".to_string(),
            conv_key: "chat:19:room1@thread.v2".to_string(),
            msg_id: "m1".to_string(),
            parent_msg_id: None,
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: Some("u-alice".to_string()),
            author_name: "Alice".to_string(),
            is_me: false,
            created_at: "2026-11-15T06:00:00Z".to_string(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: "<p>Deployment completed</p>".to_string(),
            body_plain: "Deployment completed".to_string(),
            attachments: vec![],
            mentions: vec![],
            reactions: vec![],
            reply_count: 0,
            web_url: None,
            etag: None,
        }])
        .unwrap();

    let router = build_router(cfg, graph, storage, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // URL-encoded conv_key resolves cleanly in offline mode
    let res = client
        .get(format!(
            "{base}/conversations/chat%3A19%3Aroom1%40thread.v2/messages?offline=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["conversation"]["title"], "Alice");
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][0]["body_plain"], "Deployment completed");

    // Search finds cached message
    let res = client
        .get(format!("{base}/search?q=Deployment&target=Alice"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let search_body: Value = res.json().await.unwrap();
    assert_eq!(search_body["hits"].as_array().unwrap().len(), 1);
    assert_eq!(search_body["hits"][0]["msg_id"], "m1");
}

#[tokio::test]
async fn conversations_limit_messages_before_pagination_and_pure_teams_openapi() {
    use crate::models::MessageItem;

    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();

    let mk_conv = |id: &str, title: &str, updated: &str| crate::models::ConversationSummary {
        conv_key: format!("chat:{id}"),
        target: ConversationTarget::Chat {
            chat_id: id.to_string(),
        },
        kind: ConversationKind::OneOnOne,
        team_id: None,
        team_name: None,
        title: title.to_string(),
        topic: None,
        unread_count: 0,
        last_read_at: None,
        last_msg_id: None,
        last_msg_author: None,
        last_msg_preview: None,
        last_updated_at: Some(updated.to_string()),
        pinned: false,
        peer_user_id: None,
        web_url: None,
    };
    storage
        .upsert_conversations(&[
            mk_conv("c1", "First Room", "2026-11-15T06:00:00Z"),
            mk_conv("c2", "Second Room", "2026-11-15T05:00:00Z"),
        ])
        .unwrap();

    let mk_msg = |id: &str, ts: &str| MessageItem {
        msg_key: format!("chat:c1|{id}"),
        conv_key: "chat:c1".to_string(),
        msg_id: id.to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: Some("u1".to_string()),
        author_name: "Bob".to_string(),
        is_me: false,
        created_at: ts.to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: format!("<p>{id}</p>"),
        body_plain: id.to_string(),
        attachments: vec![],
        mentions: vec![],
        reactions: vec![],
        reply_count: 0,
        web_url: None,
        etag: None,
    };
    storage
        .upsert_messages(&[
            mk_msg("m1", "2026-10-30T10:00:00Z"),
            mk_msg("m2", "2026-10-31T10:00:00Z"),
            mk_msg("m3", "2026-11-01T10:00:00Z"),
        ])
        .unwrap();

    let router = build_router(cfg, graph, storage, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // `GET /conversations?limit=1` truncates to 1
    let res = client
        .get(format!("{base}/conversations?limit=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conv_body: Value = res.json().await.unwrap();
    assert_eq!(conv_body["conversations"].as_array().unwrap().len(), 1);

    // `GET /conversations/{key}/messages?before=m3&limit=1&offline=true`
    let res = client
        .get(format!(
            "{base}/conversations/chat%3Ac1/messages?before=m3&limit=1&offline=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let msg_body: Value = res.json().await.unwrap();
    assert_eq!(msg_body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(msg_body["messages"][0]["msg_id"], "m2");
    assert_eq!(msg_body["has_more"], true);
    assert_eq!(msg_body["next_before"], "m2");

    // Invalid `before` -> 400 BAD_REQUEST
    let res = client
        .get(format!(
            "{base}/conversations/chat%3Ac1/messages?before=not-a-date&offline=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // `/openapi.json` advertises only pure Teams endpoints
    let res = client
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let spec: Value = res.json().await.unwrap();
    let paths = spec["paths"].as_object().unwrap();
    assert!(paths.contains_key("/conversations"));
    assert!(paths.contains_key("/conversations/{key}/messages"));
    for p in paths.keys() {
        assert!(
            !p.starts_with("/mail")
                && !p.starts_with("/calendar")
                && !p.starts_with("/contacts")
                && !p.starts_with("/todo")
                && !p.contains("onenote"),
            "unexpected non-Teams route in openapi: {p}"
        );
    }
}

#[test]
fn serve_auth_generates_a_token_on_loopback_and_refuses_open_non_loopback_binds() {
    let mk = |bind: &str, token: Option<&str>, allow_keyless: bool| {
        ServeOptions {
            bind: bind.to_string(),
            port: DEFAULT_PORT,
            token: token.map(str::to_string),
            allow_keyless,
            ..ServeOptions::default()
        }
        .to_shared()
    };

    // Loopback without --token: a fresh 32-byte secret per call.
    let (_, ServeAuth::GeneratedToken(first)) =
        validate_bind_and_auth(&mk("127.0.0.1", None, false)).unwrap()
    else {
        panic!("expected a generated token");
    };
    let (_, ServeAuth::GeneratedToken(second)) =
        validate_bind_and_auth(&mk("::1", Some("   "), false)).unwrap()
    else {
        panic!("a blank --token must not disable authentication");
    };
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(first, second);

    assert_eq!(
        validate_bind_and_auth(&mk("127.0.0.1", None, true))
            .unwrap()
            .1,
        ServeAuth::Keyless
    );
    assert_eq!(
        validate_bind_and_auth(&mk("127.0.0.1", Some(" secret "), false))
            .unwrap()
            .1,
        ServeAuth::Token("secret".to_string())
    );
    assert_eq!(
        validate_bind_and_auth(&mk("0.0.0.0", Some("secret"), false))
            .unwrap()
            .1,
        ServeAuth::Token("secret".to_string())
    );

    // Non-loopback always needs an operator-chosen token; keyless is never an option there.
    assert!(validate_bind_and_auth(&mk("0.0.0.0", None, false)).is_err());
    assert!(validate_bind_and_auth(&mk("192.168.1.10", None, true)).is_err());
    assert!(validate_bind_and_auth(&mk("0.0.0.0", Some("   "), false)).is_err());
    assert!(validate_bind_and_auth(&mk("127.0.0.1", Some("secret"), true)).is_err());
}

#[test]
fn origin_and_host_predicates_are_exact() {
    assert_eq!(
        normalize_origin("http://localhost:3000").as_deref(),
        Some("http://localhost:3000")
    );
    assert_eq!(
        normalize_origin("HTTP://LocalHost:3000/").as_deref(),
        Some("http://localhost:3000")
    );
    assert_eq!(
        normalize_origin("https://app.example:443").as_deref(),
        Some("https://app.example")
    );
    for bad in [
        "null",
        "*",
        "http://*.example",
        "https://app.example/path",
        "file:///c:/x",
        "localhost:3000",
        "https://u:p@app.example",
        "",
    ] {
        assert!(
            normalize_origin(bad).is_none(),
            "{bad:?} must not be an origin"
        );
    }

    for ok in [
        "127.0.0.1:8788",
        "localhost:8788",
        "LOCALHOST",
        "[::1]:8788",
        "127.0.0.1",
        "127.8.9.1:1",
    ] {
        assert!(is_loopback_host_header(ok), "{ok:?}");
    }
    for bad in [
        "evil.example:8788",
        "localhost.evil.example",
        "127.0.0.1.evil.example",
        "evil.example@127.0.0.1",
        "192.168.1.10:8788",
        "",
        "localhost/x",
    ] {
        assert!(!is_loopback_host_header(bad), "{bad:?}");
    }

    let allowed = vec!["http://localhost:3000".to_string()];
    assert!(origin_allowed("http://localhost:3000", &allowed));
    assert!(!origin_allowed("http://localhost:3000", &[]));
    assert!(!origin_allowed("http://localhost:3001", &allowed));
    assert!(!origin_allowed("https://localhost:3000", &allowed));
    assert!(!origin_allowed(
        "http://localhost:3000.evil.example",
        &allowed
    ));
    assert!(!origin_allowed("null", &allowed));
    assert!(!origin_allowed("https://evil.example", &allowed));
}

async fn spawn_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

async fn guard_test_router(token: Option<&str>, security: RouterSecurity) -> String {
    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-123");
    let storage = Storage::open_in_memory().unwrap();
    spawn_router(build_router_with(
        cfg,
        graph,
        storage,
        token.map(str::to_string),
        security,
    ))
    .await
}

async fn guard_status(
    base: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, HeaderMap) {
    let mut req = reqwest::Client::new().request(method, format!("{base}{path}"));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let res = req.body(body.to_string()).send().await.unwrap();
    (res.status(), res.headers().clone())
}

#[tokio::test]
async fn guard_refuses_foreign_origin_and_host_in_keyless_mode() {
    let router = guard_test_router(None, RouterSecurity::default()).await;
    let read = "/conversations/chat%3Anope/read";
    let download = "/conversations/chat%3Anope/messages/1/attachments/download";

    // The CSRF shape from NEW-1: a "simple" cross-site POST with a text/plain JSON body.
    let (status, _) = guard_status(
        &router,
        Method::POST,
        download,
        &[
            ("origin", "https://evil.example"),
            ("content-type", "text/plain"),
        ],
        r#"{"out_dir":"C:\\Users\\Public"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    for origin in ["https://evil.example", "null", "http://localhost:3000"] {
        let (status, headers) =
            guard_status(&router, Method::POST, read, &[("origin", origin)], "").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "origin {origin}");
        assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
    let (status, _) = guard_status(
        &router,
        Method::GET,
        "/health",
        &[("sec-fetch-site", "cross-site")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // No Origin (curl, agents) passes the guard.
    let (status, _) = guard_status(&router, Method::GET, "/health", &[], "").await;
    assert_eq!(status, StatusCode::OK);

    // DNS rebinding: the browser sends the attacker's host name to the loopback listener.
    let (status, _) = guard_status(
        &router,
        Method::GET,
        "/health",
        &[("host", "evil.example:8788")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for host in ["127.0.0.1:8788", "localhost:8788", "[::1]:8788"] {
        let (status, _) =
            guard_status(&router, Method::GET, "/health", &[("host", host)], "").await;
        assert_eq!(status, StatusCode::OK, "host {host}");
    }

    // A non-loopback listener (token required there) serves whatever name reaches it.
    let lan = guard_test_router(
        Some("secret"),
        RouterSecurity {
            loopback_bind: false,
            ..RouterSecurity::default()
        },
    )
    .await;
    let (status, _) = guard_status(
        &lan,
        Method::GET,
        "/health",
        &[("host", "teams.corp.example:8788")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn http_mcp_is_authenticated_read_only_by_default_and_never_offers_host_file_tools() {
    let read_only = guard_test_router(Some("secret"), RouterSecurity::default()).await;
    let writable = guard_test_router(
        Some("secret"),
        RouterSecurity {
            mcp_allow_write: true,
            ..RouterSecurity::default()
        },
    )
    .await;
    let rpc = |base: &str, bearer: Option<&str>, method: &str, params: Value| {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut req = reqwest::Client::new()
            .post(format!("{base}/mcp"))
            .json(&body);
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        async move { req.send().await.unwrap() }
    };
    let call = |base: &str, name: &str, arguments: Value| {
        let params = json!({ "name": name, "arguments": arguments });
        rpc(base, Some("secret"), "tools/call", params)
    };
    let tool_names = |list: Value| -> Vec<String> {
        let tools = list["result"]["tools"].as_array().unwrap();
        tools
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };

    let res = rpc(&read_only, None, "tools/list", json!({})).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let init = json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } });
    let init: Value = rpc(&read_only, Some("secret"), "initialize", init)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "teams", "{init}");

    // Read-only by default: write tools are hidden and rejected; reads still work.
    let list = rpc(&read_only, Some("secret"), "tools/list", json!({})).await;
    let names = tool_names(list.json().await.unwrap());
    assert!(names.iter().any(|n| n == "get_messages"), "{names:?}");
    assert!(!names.iter().any(|n| n == "send_message"), "{names:?}");
    let sent: Value = call(
        &read_only,
        "send_message",
        json!({ "target": "chat:x", "markdown": "hi" }),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(sent["result"]["isError"], true, "{sent}");
    let reason = sent["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        reason.contains("--mcp-allow-write") && reason.contains("read-only"),
        "{sent}"
    );
    let found: Value = call(&read_only, "search_messages", json!({ "query": "hello" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(found["result"]["isError"], false, "{found}");

    // Opted in: write tools appear, but tools that touch files on the server host never do.
    let list = rpc(&writable, Some("secret"), "tools/list", json!({})).await;
    let names = tool_names(list.json().await.unwrap());
    assert!(names.iter().any(|n| n == "send_message"), "{names:?}");
    for host_tool in ["send_file", "download_attachment"] {
        assert!(!names.iter().any(|n| n == host_tool), "{names:?}");
        let args = json!({ "target": "chat:x", "msg_id": "m", "path": "C:/Windows/win.ini" });
        let res: Value = call(&writable, host_tool, args).await.json().await.unwrap();
        assert!(res["error"].is_object(), "{res}");
    }
}

#[tokio::test]
async fn cors_is_opt_in_and_exact_even_with_a_token() {
    // With a token and no --cors-origin there is no CORS at all (previously permissive).
    let router = guard_test_router(Some("secret"), RouterSecurity::default()).await;
    let bearer = ("authorization", "Bearer secret");
    let (status, headers) = guard_status(
        &router,
        Method::GET,
        "/conversations",
        &[bearer, ("origin", "https://app.example")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    let (status, _) = guard_status(&router, Method::GET, "/conversations", &[bearer], "").await;
    assert_eq!(status, StatusCode::OK);

    let router = guard_test_router(
        Some("secret"),
        RouterSecurity {
            loopback_bind: true,
            cors_origins: vec![
                "https://app.example/".to_string(),
                "not an origin".to_string(),
            ],
            ..RouterSecurity::default()
        },
    )
    .await;
    let (status, headers) = guard_status(
        &router,
        Method::GET,
        "/conversations",
        &[bearer, ("origin", "https://app.example")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example")
    );
    // The allowed origin still needs the bearer token.
    let (status, _) = guard_status(
        &router,
        Method::GET,
        "/conversations",
        &[("origin", "https://app.example")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A preflight from the allowed origin is answered by the CORS layer…
    let (status, headers) = guard_status(
        &router,
        Method::OPTIONS,
        "/conversations",
        &[
            ("origin", "https://app.example"),
            ("access-control-request-method", "GET"),
            ("access-control-request-headers", "authorization"),
        ],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example")
    );
    // …and every other origin gets nothing, including sibling sub-domains and ports.
    for origin in [
        "https://evil.example",
        "https://app.example:8443",
        "https://x.app.example",
        "http://app.example",
    ] {
        let (status, headers) = guard_status(
            &router,
            Method::GET,
            "/conversations",
            &[bearer, ("origin", origin)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "origin {origin}");
        assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
}

#[tokio::test]
async fn raw_body_routes_require_json_content_type() {
    let router = guard_test_router(None, RouterSecurity::default()).await;
    let download = "/conversations/chat%3Anope/messages/1/attachments/download";
    let delete = "/conversations/chat%3Anope/messages/1";

    for (method, path) in [(Method::POST, download), (Method::DELETE, delete)] {
        let (status, _) = guard_status(
            &router,
            method.clone(),
            path,
            &[("content-type", "text/plain")],
            r#"{"index":0}"#,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{method} text/plain"
        );
        let (status, _) = guard_status(&router, method.clone(), path, &[], r#"{"index":0}"#).await;
        assert_eq!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{method} without a Content-Type"
        );
        // Accepted media type: the request now fails later, on the unknown conversation.
        for content_type in [
            "application/json",
            "application/json; charset=utf-8",
            "Application/JSON",
        ] {
            let (status, _) = guard_status(
                &router,
                method.clone(),
                path,
                &[("content-type", content_type)],
                r#"{"index":0}"#,
            )
            .await;
            assert_ne!(
                status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{method} {content_type}"
            );
            assert_ne!(status, StatusCode::FORBIDDEN);
        }
        // An empty body needs no Content-Type.
        let (status, _) = guard_status(&router, method.clone(), path, &[], "  ").await;
        assert_ne!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{method} empty body"
        );
    }
}

#[test]
fn keyless_out_dir_must_stay_inside_the_download_directory() {
    let root = tempfile::tempdir().unwrap();
    let downloads = root.path().join("downloads");
    std::fs::create_dir_all(downloads.join("existing")).unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let outside_str = outside.to_string_lossy().to_string();
    let inside_abs = downloads.join("existing").join("new-leaf");
    let inside_abs_str = inside_abs.to_string_lossy().to_string();
    let keyless = |raw: Option<&str>| resolve_api_out_dir(&downloads, raw, false, None);

    assert_eq!(keyless(None).unwrap(), downloads);
    assert_eq!(keyless(Some("   ")).unwrap(), downloads);
    assert_eq!(keyless(Some("sub")).unwrap(), downloads.join("sub"));
    assert_eq!(
        keyless(Some("existing/deeper/leaf")).unwrap(),
        downloads.join("existing/deeper/leaf")
    );
    assert_eq!(keyless(Some(&inside_abs_str)).unwrap(), inside_abs);

    for bad in ["../x", "sub/../../x", "existing/..", outside_str.as_str()] {
        let err = keyless(Some(bad)).expect_err(bad);
        assert_eq!(err.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(
            err.message,
            "out_dir must be inside the configured download directory"
        );
    }
    #[cfg(windows)]
    for bad in [
        r"C:\Windows",
        "C:foo",
        r"\\srv\share\x",
        r"\\?\C:\Windows",
        r"\Windows",
        "c:/windows/temp",
    ] {
        assert!(keyless(Some(bad)).is_err(), "{bad}");
    }
    #[cfg(windows)]
    {
        // Drive-letter and directory case do not matter on Windows.
        let shouty = inside_abs_str.to_uppercase();
        assert!(keyless(Some(&shouty)).is_ok(), "{shouty}");
    }
    #[cfg(unix)]
    {
        assert!(keyless(Some("/etc")).is_err());
        // A symlink inside the download directory must not lead out of it.
        std::os::unix::fs::symlink(&outside, downloads.join("escape")).unwrap();
        assert!(keyless(Some("escape")).is_err());
        assert!(keyless(Some("escape/deeper")).is_err());
    }

    // A download directory that does not exist yet still contains its own children.
    let fresh = root.path().join("not-created-yet");
    assert_eq!(
        resolve_api_out_dir(&fresh, Some("a/b"), false, None).unwrap(),
        fresh.join("a/b")
    );
    assert!(resolve_api_out_dir(&fresh, Some(&outside_str), false, None).is_err());

    // A bearer token holder, or the explicit env opt-out, keeps the old behaviour.
    assert_eq!(
        resolve_api_out_dir(&downloads, Some(&outside_str), true, None).unwrap(),
        outside
    );
    assert_eq!(
        resolve_api_out_dir(&downloads, Some(&outside_str), false, Some("1")).unwrap(),
        outside
    );
    assert!(resolve_api_out_dir(&downloads, Some(&outside_str), false, Some("0")).is_err());
}

#[tokio::test]
async fn keyless_download_refuses_outside_out_dir_before_any_graph_call() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let cfg = AppConfig {
        download_dir: root.path().join("downloads").to_string_lossy().to_string(),
        ..AppConfig::default()
    };
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-123");
    let router = spawn_router(build_router(
        cfg,
        graph,
        Storage::open_in_memory().unwrap(),
        None,
    ))
    .await;

    let body = json!({ "out_dir": outside.to_string_lossy() }).to_string();
    let (status, _) = guard_status(
        &router,
        Method::POST,
        "/conversations/chat%3Anope/messages/1/attachments/download",
        &[("content-type", "application/json")],
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing may be written outside"
    );
}

#[tokio::test]
async fn download_and_target_resolution_preserve_403_and_500_status_codes() {
    use crate::auth::StoredTokens;

    let mock_app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": {
                            "code": "Authorization_RequestDenied",
                            "message": "Insufficient privileges"
                        }
                    })),
                )
            }),
        )
        .route(
            "/v1.0/me/joinedTeams",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": {
                            "code": "Authorization_RequestDenied",
                            "message": "Insufficient privileges"
                        }
                    })),
                )
            }),
        )
        .route(
            "/v1.0/chats/c-err/messages/m999",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": { "code": "InternalServerError", "message": "boom" } })),
                )
            }),
        )
        .route(
            "/v1.0/chats/c-err/messages/m1",
            get(|| async { Json(json!({ "id": "m1", "etag": "2", "messageType": "message" })) }),
        );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{mock_addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("me-1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-1");
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_conversations(&[crate::models::ConversationSummary {
            conv_key: "chat:c-err".to_string(),
            target: ConversationTarget::Chat {
                chat_id: "c-err".to_string(),
            },
            kind: ConversationKind::OneOnOne,
            team_id: None,
            team_name: None,
            title: "ErrRoom".to_string(),
            topic: None,
            unread_count: 0,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: None,
            pinned: false,
            peer_user_id: None,
            web_url: None,
        }])
        .unwrap();

    let router = build_router(cfg, graph, storage, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api_server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // Target resolution encountering 403 from Graph returns 403 Forbidden (not 404)
    let res = client
        .get(format!("{base}/conversations/UnknownChat/messages"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        res.json::<Value>().await.unwrap()["error"]["code"],
        "permission_denied"
    );

    // download_attachment encountering Graph 500 returns 500 (not 400)
    let res = client
        .post(format!(
            "{base}/conversations/chat%3Ac-err/messages/m999/attachments/download"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let res = client
        .post(format!(
            "{base}/conversations/chat%3Ac-err/messages/missing/attachments/download"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        res.json::<Value>().await.unwrap()["error"]["code"],
        "not_found"
    );

    // A stale if_match answers 409 before any PATCH (the mock has no PATCH route).
    let res = client
        .patch(format!("{base}/conversations/chat%3Ac-err/messages/m1"))
        .json(&json!({ "markdown": "new", "if_match": "1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);

    api_server.abort();
    mock_server.abort();
}

#[tokio::test]
async fn cached_inline_hosted_image_exposed_in_messages_threads_and_download() {
    use crate::auth::StoredTokens;
    use crate::models::{ConversationSummary, MessageItem};

    let png_bytes = b"\x89PNG\r\n\x1a\nhttp-inline-shot".to_vec();
    let served_bytes = png_bytes.clone();
    let mock_app = Router::new().route(
        "/v1.0/chats/c1/messages/m2/hostedContents/1/$value",
        get(move || {
            let bytes = served_bytes.clone();
            async move { (StatusCode::OK, bytes) }
        }),
    );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    let dl_dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig {
        graph_base_url: format!("http://{mock_addr}/v1.0"),
        download_dir: dl_dir.path().display().to_string(),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("me-1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-1");
    let storage = Storage::open_in_memory().unwrap();

    storage
        .upsert_conversations(&[
            ConversationSummary {
                conv_key: "chat:c1".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "c1".to_string(),
                },
                kind: ConversationKind::OneOnOne,
                team_id: None,
                team_name: None,
                title: "Inline Chat".to_string(),
                topic: None,
                unread_count: 0,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: None,
                last_msg_preview: None,
                last_updated_at: None,
                pinned: false,
                peer_user_id: None,
                web_url: None,
            },
            ConversationSummary {
                conv_key: "chan:t1:ch1".to_string(),
                target: ConversationTarget::Channel {
                    team_id: "t1".to_string(),
                    channel_id: "ch1".to_string(),
                },
                kind: ConversationKind::Channel,
                team_id: Some("t1".to_string()),
                team_name: Some("Eng".to_string()),
                title: "General".to_string(),
                topic: None,
                unread_count: 0,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: None,
                last_msg_preview: None,
                last_updated_at: None,
                pinned: false,
                peer_user_id: None,
                web_url: None,
            },
        ])
        .unwrap();

    let graph_hosted_url =
        "https://graph.microsoft.com/v1.0/chats/c1/messages/m1/hostedContents/1/$value";
    let local_hosted_url =
        format!("http://{mock_addr}/v1.0/chats/c1/messages/m2/hostedContents/1/$value");

    let mk_cached =
        |conv_key: &str, msg_id: &str, parent: Option<&str>, ts: &str, url: &str| MessageItem {
            msg_key: format!("{conv_key}|{msg_id}"),
            conv_key: conv_key.to_string(),
            msg_id: msg_id.to_string(),
            parent_msg_id: parent.map(str::to_string),
            reply_to_id: None,
            reply_to_author: None,
            reply_to_preview: None,
            subject: None,
            author_id: Some("u1".to_string()),
            author_name: "Alice".to_string(),
            is_me: false,
            created_at: ts.to_string(),
            last_modified_at: None,
            deleted: false,
            importance: "normal".to_string(),
            message_type: "message".to_string(),
            body_html: format!(r#"<p>Inline</p><img src="{url}">"#),
            body_plain: "Inline".to_string(),
            attachments: vec![],
            mentions: vec![],
            reactions: vec![],
            reply_count: 0,
            web_url: None,
            etag: None,
        };

    let root_1 = mk_cached(
        "chan:t1:ch1",
        "root-1",
        None,
        "2026-11-18T10:02:00Z",
        graph_hosted_url,
    );
    storage
        .upsert_messages(&[
            mk_cached(
                "chat:c1",
                "m1",
                None,
                "2026-11-18T10:00:00Z",
                graph_hosted_url,
            ),
            mk_cached(
                "chat:c1",
                "m2",
                None,
                "2026-11-18T10:01:00Z",
                &local_hosted_url,
            ),
            root_1.clone(),
        ])
        .unwrap();
    storage
        .save_fetched_thread(
            &crate::models::ThreadView {
                conv_key: "chan:t1:ch1".to_string(),
                root: root_1,
                replies: vec![],
            },
            true,
        )
        .unwrap();

    let router = build_router(cfg, graph, storage, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api_server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // GET /conversations/{key}/messages?offline=true exposes hosted:1
    let res = client
        .get(format!(
            "{base}/conversations/chat%3Ac1/messages?offline=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["messages"][0]["attachments"][0]["id"], "hosted:1");
    assert_eq!(
        body["messages"][0]["attachments"][0]["content_url"],
        graph_hosted_url
    );

    // GET /conversations/{key}/threads/{root_id}?offline=true exposes hosted:1
    let res = client
        .get(format!(
            "{base}/conversations/chan%3At1%3Ach1/threads/root-1?offline=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let thread_body: Value = res.json().await.unwrap();
    assert_eq!(
        thread_body["thread"]["root"]["attachments"][0]["id"],
        "hosted:1"
    );

    // POST /conversations/{key}/messages/{msg_id}/attachments/download downloads hosted:1
    let res = client
        .post(format!(
            "{base}/conversations/chat%3Ac1/messages/m2/attachments/download"
        ))
        .json(&json!({ "index": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let dl_body: Value = res.json().await.unwrap();
    assert_eq!(dl_body["ok"], true);
    assert_eq!(dl_body["bytes_written"], png_bytes.len());
    let saved_path = dl_body["path"].as_str().unwrap();
    assert_eq!(std::fs::read(saved_path).unwrap(), png_bytes);

    api_server.abort();
    mock_server.abort();
}

#[tokio::test]
async fn offline_thread_requires_reply_coverage() {
    use crate::models::{ConversationSummary, MessageItem, ThreadView};

    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_conversations(&[ConversationSummary {
            conv_key: "chan:t1:ch1".to_string(),
            target: ConversationTarget::Channel {
                team_id: "t1".to_string(),
                channel_id: "ch1".to_string(),
            },
            kind: ConversationKind::Channel,
            team_id: Some("t1".to_string()),
            team_name: Some("Eng".to_string()),
            title: "General".to_string(),
            topic: None,
            unread_count: 0,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: None,
            pinned: false,
            peer_user_id: None,
            web_url: None,
        }])
        .unwrap();

    let mk = |msg_id: &str, parent: Option<&str>, ts: &str| MessageItem {
        msg_key: format!("chan:t1:ch1|{msg_id}"),
        conv_key: "chan:t1:ch1".to_string(),
        msg_id: msg_id.to_string(),
        parent_msg_id: parent.map(str::to_string),
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: Some("u1".to_string()),
        author_name: "Alice".to_string(),
        is_me: false,
        created_at: ts.to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: format!("<p>{msg_id}</p>"),
        body_plain: msg_id.to_string(),
        attachments: vec![],
        mentions: vec![],
        reactions: vec![],
        reply_count: 0,
        web_url: None,
        etag: None,
    };

    let root = mk("root-1", None, "2026-11-20T09:00:00Z");
    let r1 = mk("reply-1", Some("root-1"), "2026-11-20T09:01:00Z");
    let r2 = mk("reply-2", Some("root-1"), "2026-11-20T09:02:00Z");
    let r3 = mk("reply-3", Some("root-1"), "2026-11-20T09:03:00Z");

    storage
        .save_fetched_thread(
            &ThreadView {
                conv_key: "chan:t1:ch1".to_string(),
                root: root.clone(),
                replies: vec![r2.clone(), r3.clone()],
            },
            false,
        )
        .unwrap();

    let router = build_router(cfg, graph, storage.clone(), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api_server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // limit=2 matches incomplete window -> 200 with reply_count: null
    let res = client
        .get(format!(
            "{base}/conversations/chan%3At1%3Ach1/threads/root-1?offline=true&limit=2"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["thread"]["returned"], 2);
    assert_eq!(body["thread"]["has_more"], true);
    assert!(body["thread"]["root"]["reply_count"].is_null(), "{body}");

    // limit=3 exceeds incomplete window -> 404 with coverage message
    let res = client
        .get(format!(
            "{base}/conversations/chan%3At1%3Ach1/threads/root-1?offline=true&limit=3"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let err_body: Value = res.json().await.unwrap();
    assert_eq!(err_body["ok"], false);
    assert_eq!(err_body["error"]["code"], "not_found");
    assert!(
        err_body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("reply limit 3"),
        "{err_body}"
    );

    // Save complete window (all 3 replies) -> limit=2 returns 200 with has_more: true and reply_count: 3
    storage
        .save_fetched_thread(
            &ThreadView {
                conv_key: "chan:t1:ch1".to_string(),
                root,
                replies: vec![r1, r2, r3],
            },
            true,
        )
        .unwrap();
    let res = client
        .get(format!(
            "{base}/conversations/chan%3At1%3Ach1/threads/root-1?offline=true&limit=2"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["thread"]["returned"], 2);
    assert_eq!(body["thread"]["has_more"], true);
    assert_eq!(body["thread"]["root"]["reply_count"], 3);

    api_server.abort();
}

#[tokio::test]
async fn chat_kind_refresh_skips_joined_teams() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::auth::StoredTokens;

    let team_calls = Arc::new(AtomicUsize::new(0));
    let counted = team_calls.clone();
    let mock_app = Router::new()
        .route(
            "/v1.0/me/chats",
            get(|| async { Json(json!({ "value": [] })) }),
        )
        .route(
            "/v1.0/me/joinedTeams",
            get(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                async {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "error": { "code": "Forbidden", "message": "no teams" } })),
                    )
                }
            }),
        );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    let cfg = AppConfig {
        graph_base_url: format!("http://{mock_addr}/v1.0"),
        ..AppConfig::default()
    };
    let tokens = StoredTokens {
        access_token: "tok".to_string(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: Some("me-1".to_string()),
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".to_string(),
    };
    let auth = AuthManager::from_tokens(cfg.clone(), tokens);
    let graph = GraphClient::new(cfg.clone(), auth)
        .unwrap()
        .with_my_user_id("me-1");
    let router = build_router(cfg, graph, Storage::open_in_memory().unwrap(), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = reqwest::Client::new();
    let get_json = |query: &str| {
        let request = client.get(format!("http://{addr}/conversations?{query}"));
        async move {
            let res = request.send().await.unwrap();
            (res.status(), res.json::<Value>().await.unwrap())
        }
    };

    for query in [
        "kind=oneOnOne&refresh=true",
        "kind=group&refresh=true&limit=5",
    ] {
        let (status, body) = get_json(query).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert!(body["conversations"].is_array(), "{query}: {body}");
        assert!(
            body.get("teams_error").is_none() && body.get("channel_errors").is_none(),
            "{query}: {body}"
        );
    }
    let (status, _) = get_json("kind=bogus&refresh=true").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(team_calls.load(Ordering::SeqCst), 0);

    // Requests that do list joined teams report why they failed instead of dropping it.
    for query in ["refresh=true&limit=5", "kind=channel&refresh=true"] {
        let (status, body) = get_json(query).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert!(body["teams_error"].is_string(), "{query}: {body}");
    }
    assert_eq!(team_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn graph_errors_preserve_status_and_code_across_routes() {
    let cfg = AppConfig::default();
    let graph = GraphClient::new(cfg.clone(), AuthManager::new(cfg).unwrap()).unwrap();
    for (message, status, code) in [
        ("Not logged in", 401, "not_authenticated"),
        (
            "Conversation/channel not found: x (chats lookup failed: Not logged in)",
            401,
            "not_authenticated",
        ),
        ("Token expired", 401, "token_expired"),
        (
            "Graph API error (GET /me): 401 Unauthorized",
            401,
            "unauthorized",
        ),
        (
            "Graph API error (GET /me): 403 Forbidden",
            403,
            "permission_denied",
        ),
        ("Graph API error (GET /me): 404 Not Found", 404, "not_found"),
        ("Conversation/channel not found", 404, "target_not_found"),
        (
            "Graph API error (PATCH /me): 412 Precondition Failed",
            412,
            "conflict",
        ),
        (crate::graph::ETAG_CONFLICT, 409, "conflict"),
    ] {
        for error in [
            anyhow_api_error(anyhow::anyhow!(message)),
            map_target_error(&graph, anyhow::anyhow!(message)).await,
            map_download_error(&graph, anyhow::anyhow!(message)).await,
        ] {
            assert_eq!(
                (error.status.as_u16(), error.code.as_str()),
                (status, code),
                "{message}"
            );
        }
    }
}
