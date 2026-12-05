use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use tempfile::tempdir;
use tokio::net::TcpListener;

// TEAMS-13: each config directory has its own keyring account.
#[test]
fn regression_teams_13_keyring_account_is_per_config_dir() {
    let root = tempdir().unwrap();
    let default_dir = root.path().join("default-profile");
    let work = root.path().join("work");
    let home = root.path().join("home");

    assert_eq!(keyring_account_for(&default_dir, &default_dir), "default");

    let a = keyring_account_for(&work, &default_dir);
    let b = keyring_account_for(&home, &default_dir);
    assert!(
        a.starts_with("profile-") && a.len() == "profile-".len() + 16,
        "{a}"
    );
    assert_ne!(a, b);
    assert_ne!(a, "default");
    assert_eq!(
        a,
        keyring_account_for(&work, &default_dir),
        "stable across calls"
    );

    // Trailing separators do not make a new profile; the directory need not exist.
    let mut trailing = work.to_string_lossy().into_owned();
    trailing.push(std::path::MAIN_SEPARATOR);
    assert_eq!(keyring_account_for(Path::new(&trailing), &default_dir), a);
    let mut default_trailing = default_dir.to_string_lossy().into_owned();
    default_trailing.push(std::path::MAIN_SEPARATOR);
    assert_eq!(
        keyring_account_for(Path::new(&default_trailing), &default_dir),
        "default"
    );

    #[cfg(windows)]
    {
        let upper = work.to_string_lossy().to_uppercase().replace('\\', "/");
        assert_eq!(keyring_account_for(Path::new(&upper), &default_dir), a);
    }

    // Non-existent multi-level tail under existing root remains stable and distinct.
    let nested_a = root.path().join("not-yet").join("profile-a");
    let nested_b = root.path().join("not-yet").join("profile-b");
    assert_eq!(
        keyring_account_for(&nested_a, &nested_a),
        KEYRING_DEFAULT_ACCOUNT
    );
    assert_ne!(
        keyring_account_for(&nested_a, &default_dir),
        keyring_account_for(&nested_b, &default_dir)
    );
}

#[cfg(unix)]
#[test]
fn test_keyring_account_symlinked_and_canonical_paths_match() {
    let root = tempdir().unwrap();
    let real_home = root.path().join("real-home");
    std::fs::create_dir_all(real_home.join(".config/teams-cli")).unwrap();
    let sym_home = root.path().join("sym-home");
    std::os::unix::fs::symlink(&real_home, &sym_home).unwrap();

    let sym_default = sym_home.join(".config/teams-cli");
    let real_default = real_home.join(".config/teams-cli");
    assert_eq!(
        keyring_account_for(&real_default, &sym_default),
        KEYRING_DEFAULT_ACCOUNT
    );
    assert_eq!(
        keyring_account_for(&sym_default, &real_default),
        KEYRING_DEFAULT_ACCOUNT
    );

    // Non-existent tail under symlinked vs canonical home produces the exact same profile hash.
    let sym_profile = sym_home.join("profiles/work-not-created-yet");
    let real_profile = real_home.join("profiles/work-not-created-yet");
    assert_eq!(
        keyring_account_for(&sym_profile, &real_default),
        keyring_account_for(&real_profile, &sym_default)
    );
}

#[test]
fn test_pkce_s256_rfc7636_vector() {
    // RFC 7636 Appendix B test vector
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    assert_eq!(compute_pkce_s256(verifier), expected);
}

#[test]
fn test_stored_tokens_expiry_skew() {
    let now = chrono::Utc::now().timestamp();
    let fresh = StoredTokens {
        access_token: "tok".into(),
        refresh_token: Some("rt".into()),
        expires_at: now + 300,
        client_id: "cid".into(),
        tenant_id: "common".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".into(),
    };
    assert!(!fresh.is_expired_soon(90));
    assert!(fresh.is_expired_soon(300));

    let expiring = StoredTokens {
        expires_at: now + 30,
        ..fresh
    };
    assert!(expiring.is_expired_soon(90));
    assert!(!expiring.is_expired_soon(10));
}

#[test]
fn test_file_fallback_roundtrip_and_delete() {
    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("nested").join("credentials.json");

    assert!(load_tokens_from_path(&cred_path).unwrap().is_none());

    let tokens = StoredTokens {
        access_token: "eyJ-access".into(),
        refresh_token: Some("0.AR-refresh".into()),
        expires_at: 1_900_000_000,
        client_id: "client-123".into(),
        tenant_id: "tenant-456".into(),
        user_id: Some("user-1".into()),
        user_display_name: Some("Alice".into()),
        user_email: Some("alice@example.com".into()),
        auth_mode: "pkce".into(),
    };

    save_tokens_to_path(&tokens, &cred_path).unwrap();
    assert!(cred_path.exists());

    let loaded = load_tokens_from_path(&cred_path).unwrap().unwrap();
    assert_eq!(loaded, tokens);

    delete_tokens_at_path(&cred_path).unwrap();
    assert!(!cred_path.exists());
    assert!(load_tokens_from_path(&cred_path).unwrap().is_none());
}

#[tokio::test]
async fn test_direct_access_token_login_and_valid_token() {
    let cfg = AppConfig {
        client_id: "cid".into(),
        tenant_id: "tid".into(),
        ..Default::default()
    };

    let tok = StoredTokens {
        access_token: "direct-tok".into(),
        refresh_token: None,
        expires_at: chrono::Utc::now().timestamp() + 1800,
        client_id: cfg.client_id.clone(),
        tenant_id: cfg.tenant_id.clone(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let mgr = AuthManager::from_tokens(cfg, tok);
    assert_eq!(mgr.valid_access_token().await.unwrap(), "direct-tok");
    assert!(!mgr.is_refreshable().await);
}

#[tokio::test]
async fn test_client_credentials_login_and_concurrent_refresh() {
    use axum::{routing::post, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();

    let app = Router::new().route(
        "/tenant-1/oauth2/v2.0/token",
        post(move |body: String| {
            let hits = hits_clone.clone();
            async move {
                let count = hits.fetch_add(1, Ordering::SeqCst) + 1;
                if body.contains("grant_type=client_credentials") {
                    Json(serde_json::json!({
                        "access_token": format!("cc-token-{count}"),
                        "expires_in": 3600
                    }))
                } else {
                    Json(serde_json::json!({
                        "access_token": format!("refreshed-token-{count}"),
                        "refresh_token": "new-rt",
                        "expires_in": 3600
                    }))
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("creds.json");

    let cfg = AppConfig {
        auth_base_url: format!("http://{addr}"),
        client_id: "cid".into(),
        tenant_id: "tenant-1".into(),
        ..Default::default()
    };

    // 1. Client credentials login
    let dummy = StoredTokens {
        access_token: "old".into(),
        refresh_token: Some("rt-0".into()),
        expires_at: 0,
        client_id: "cid".into(),
        tenant_id: "tenant-1".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".into(),
    };
    let mgr = AuthManager::from_tokens(cfg.clone(), dummy).with_token_path(cred_path.clone());
    let logged_in = mgr
        .login(&LoginOptions {
            client_secret: Some("secret-xyz".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(logged_in.auth_mode, "client_credentials");
    assert_eq!(logged_in.access_token, "cc-token-1");
    assert!(
        !cred_path.exists(),
        "login stages tokens in memory; `teams login` persists them after /me succeeds"
    );
    mgr.update_identity("u-1".into(), "User".into(), None)
        .await
        .unwrap();
    assert_eq!(
        load_tokens_from_path(&cred_path)
            .unwrap()
            .unwrap()
            .access_token,
        "cc-token-1"
    );

    // 2. Concurrent refresh_for_failed_token prevents thundering herd
    let expired_tok = StoredTokens {
        access_token: "stale-tok".into(),
        refresh_token: Some("rt-1".into()),
        expires_at: chrono::Utc::now().timestamp() + 300,
        client_id: "cid".into(),
        tenant_id: "tenant-1".into(),
        user_id: None,
        user_display_name: None,
        user_email: None,
        auth_mode: "pkce".into(),
    };
    let mgr2 = Arc::new(
        AuthManager::from_tokens(cfg, expired_tok.clone()).with_token_path(cred_path.clone()),
    );
    save_tokens_to_path(&expired_tok, &cred_path).unwrap();
    let hits_before = hits.load(Ordering::SeqCst);
    let (r1, r2, r3) = tokio::join!(
        mgr2.refresh_for_failed_token("stale-tok"),
        mgr2.refresh_for_failed_token("stale-tok"),
        mgr2.refresh_for_failed_token("stale-tok"),
    );
    assert_eq!(r1.unwrap().access_token, r2.unwrap().access_token);
    assert_eq!(r3.unwrap().refresh_token.as_deref(), Some("new-rt"));
    assert_eq!(hits.load(Ordering::SeqCst) - hits_before, 1);
}

#[tokio::test]
async fn test_hot_reload_external_f12_token_from_disk() {
    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("credentials.json");
    let now = chrono::Utc::now().timestamp();

    let initial = StoredTokens {
        access_token: "f12-old-token".into(),
        refresh_token: None,
        expires_at: now + 20, // within 90s skew -> triggers hot-reload check
        client_id: "cid".into(),
        tenant_id: "tid".into(),
        user_id: Some("u1".into()),
        user_display_name: Some("Tester".into()),
        user_email: None,
        auth_mode: "access_token".into(),
    };
    save_tokens_to_path(&initial, &cred_path).unwrap();

    let mgr =
        AuthManager::from_tokens(AppConfig::default(), initial).with_token_path(cred_path.clone());

    let externally_refreshed = StoredTokens {
        access_token: "f12-fresh-token".into(),
        refresh_token: None,
        expires_at: now + 3600,
        client_id: "cid".into(),
        tenant_id: "tid".into(),
        user_id: Some("u1".into()),
        user_display_name: Some("Tester".into()),
        user_email: None,
        auth_mode: "access_token".into(),
    };
    save_tokens_to_path(&externally_refreshed, &cred_path).unwrap();

    assert_eq!(mgr.valid_access_token().await.unwrap(), "f12-fresh-token");
}

#[test]
fn test_should_open_browser_headless_linux_and_overrides() {
    use bitefoundry_auth::pkce::should_open_browser_with_env;

    assert!(!should_open_browser_with_env(
        false,
        Some("1"),
        None,
        Some(":0"),
        None,
        None
    ));
    assert!(!should_open_browser_with_env(
        true,
        Some("true"),
        None,
        Some(":0"),
        Some("wayland-0"),
        Some("Ubuntu")
    ));
    assert!(should_open_browser_with_env(
        false, None, None, None, None, None
    ));
    assert!(!should_open_browser_with_env(
        true, None, None, None, None, None
    ));
    assert!(!should_open_browser_with_env(
        true,
        Some("0"),
        None,
        Some("  "),
        Some(""),
        None
    ));
    assert!(should_open_browser_with_env(
        true,
        None,
        None,
        Some(":0"),
        None,
        None
    ));
    assert!(should_open_browser_with_env(
        true,
        None,
        None,
        None,
        Some("wayland-0"),
        None
    ));
    assert!(should_open_browser_with_env(
        true,
        None,
        None,
        None,
        None,
        Some("AlmaLinux-8")
    ));
}

fn make_test_jwt_with_encoder(payload: &serde_json::Value, standard_padded: bool) -> String {
    use base64::engine::general_purpose::STANDARD;
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let json_bytes = serde_json::to_vec(payload).unwrap();
    let body = if standard_padded {
        STANDARD.encode(json_bytes)
    } else {
        URL_SAFE_NO_PAD.encode(json_bytes)
    };
    format!("{header}.{body}.sig")
}

#[test]
fn test_parse_jwt_claims_padded_and_standard_base64() {
    let exp = 1_893_456_000_i64;
    let payload = serde_json::json!({
        "exp": exp,
        "oid": "oid-user-123?>",
        "name": "Bob",
        "upn": "bob@contoso.com",
        "tid": "tenant-abc",
        "appid": "app-xyz"
    });
    let jwt_std = make_test_jwt_with_encoder(&payload, true);
    let jwt_url = make_test_jwt_with_encoder(&payload, false);

    for tok in [&jwt_std, &jwt_url, &format!("Bearer {jwt_std}")] {
        let claims = decode_jwt_claims_unverified(tok).expect("claims must parse");
        assert_eq!(claims.exp, Some(exp));
        assert_eq!(claims.oid.as_deref(), Some("oid-user-123?>"));
        assert_eq!(claims.name.as_deref(), Some("Bob"));
        assert_eq!(claims.upn.as_deref(), Some("bob@contoso.com"));
        assert_eq!(claims.tid.as_deref(), Some("tenant-abc"));
        assert_eq!(claims.appid.as_deref(), Some("app-xyz"));
    }

    let fallback_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "exp": exp,
            "sub": "sub-999",
            "preferred_username": "pref@contoso.com",
            "azp": "azp-111"
        }),
        false,
    );
    let fallback_claims = decode_jwt_claims_unverified(&fallback_jwt).unwrap();
    assert_eq!(fallback_claims.sub.as_deref(), Some("sub-999"));
    assert_eq!(
        fallback_claims.preferred_username.as_deref(),
        Some("pref@contoso.com")
    );
    assert_eq!(fallback_claims.appid.as_deref(), Some("azp-111"));
}

#[test]
fn test_read_external_token_file_raw_and_azure_cli_json() {
    let dir = tempdir().unwrap();
    let cfg = AppConfig::default();
    let future_exp = chrono::Utc::now().timestamp() + 3600;
    let jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "exp": future_exp,
            "oid": "oid-42",
            "name": "Hong",
            "upn": "hong@example.com",
            "tid": "tid-42",
            "appid": "cid-42"
        }),
        true,
    );

    let raw_path = dir.path().join("access_token");
    std::fs::write(&raw_path, format!("\u{feff}\n  Bearer {jwt}  \n\n")).unwrap();
    let raw_tok = read_external_token_file(&raw_path, &cfg).unwrap();
    assert_eq!(raw_tok.access_token, jwt);
    assert_eq!(raw_tok.expires_at, future_exp);
    assert_eq!(raw_tok.user_id.as_deref(), Some("oid-42"));
    assert_eq!(raw_tok.user_display_name.as_deref(), Some("Hong"));
    assert_eq!(raw_tok.user_email.as_deref(), Some("hong@example.com"));
    assert_eq!(raw_tok.tenant_id, "tid-42");
    assert_eq!(raw_tok.client_id, "cid-42");
    assert_eq!(raw_tok.auth_mode, "token_file");

    let az_path = dir.path().join("az.json");
    let az_json = serde_json::json!({
        "accessToken": jwt,
        "expiresOn": "2030-01-15T12:00:00Z",
        "tenant": "az-tenant",
        "tokenType": "Bearer"
    });
    std::fs::write(&az_path, az_json.to_string()).unwrap();
    let az_tok = read_external_token_file(&az_path, &cfg).unwrap();
    assert_eq!(az_tok.access_token, jwt);
    assert_eq!(az_tok.expires_at, 1_894_708_800);
    assert_eq!(az_tok.tenant_id, "az-tenant");
    assert_eq!(az_tok.user_id.as_deref(), Some("oid-42"));
    assert_eq!(az_tok.auth_mode, "token_file");

    let empty_path = dir.path().join("empty");
    std::fs::write(&empty_path, "\u{feff}   \n").unwrap();
    let err = read_external_token_file(&empty_path, &cfg).unwrap_err();
    assert!(err.to_string().contains("Token file is empty"));
}

#[tokio::test]
async fn test_token_refresh_cmd_auto_refreshes_expiring_token_file() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("access_token");
    let now = chrono::Utc::now().timestamp();

    let soon_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "exp": now + 60,
            "oid": "u-1",
            "name": "Tester",
            "upn": "tester@example.com"
        }),
        false,
    );
    let fresh_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "exp": now + 3600,
            "oid": "u-1",
            "name": "Tester",
            "upn": "tester@example.com"
        }),
        false,
    );
    std::fs::write(&token_path, &soon_jwt).unwrap();

    let mut cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        token_refresh_mins: 5,
        ..Default::default()
    };
    #[cfg(windows)]
    {
        cfg.token_refresh_cmd = format!("echo {fresh_jwt}> \"{}\"", token_path.display());
    }
    #[cfg(not(windows))]
    {
        cfg.token_refresh_cmd =
            format!("printf '%s\\n' '{fresh_jwt}' > '{}'", token_path.display());
    }

    let mgr = AuthManager::new(cfg).unwrap();
    assert!(mgr.is_refreshable().await);

    let returned = mgr.valid_access_token().await.unwrap();
    assert_eq!(returned, fresh_jwt);
    assert_eq!(mgr.current_tokens().await.unwrap().access_token, fresh_jwt);
}

#[tokio::test]
async fn test_token_refresh_cmd_bootstraps_missing_token_file_and_stdout_only() {
    let dir = tempdir().unwrap();
    let missing_path = dir.path().join("bootstrapped_token");
    let now = chrono::Utc::now().timestamp();
    let fresh_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "exp": now + 3600,
            "oid": "boot-oid",
            "upn": "boot@example.com"
        }),
        false,
    );

    let mut cfg = AppConfig {
        token_file: missing_path.to_string_lossy().to_string(),
        ..Default::default()
    };
    #[cfg(windows)]
    {
        cfg.token_refresh_cmd = format!("echo {fresh_jwt}> \"{}\"", missing_path.display());
    }
    #[cfg(not(windows))]
    {
        cfg.token_refresh_cmd = format!(
            "printf '%s\\n' '{fresh_jwt}' > '{}'",
            missing_path.display()
        );
    }
    let mgr = AuthManager::new(cfg).unwrap();
    assert_eq!(mgr.valid_access_token().await.unwrap(), fresh_jwt);

    let mut cfg_stdout = AppConfig::default();
    #[cfg(windows)]
    {
        cfg_stdout.token_refresh_cmd = format!("echo {fresh_jwt}");
    }
    #[cfg(not(windows))]
    {
        cfg_stdout.token_refresh_cmd = format!("printf '%s\\n' '{fresh_jwt}'");
    }
    let mgr_stdout = AuthManager::new(cfg_stdout).unwrap();
    let tok = mgr_stdout.current_tokens().await.unwrap();
    assert_eq!(tok.access_token, fresh_jwt);
    assert_eq!(tok.auth_mode, "refresh_cmd");
    assert_eq!(tok.user_id.as_deref(), Some("boot-oid"));
}

#[tokio::test]
async fn test_token_refresh_cmd_failure_fallback_and_bail() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("access_token");
    let now = chrono::Utc::now().timestamp();

    let soon_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now + 120 }), false);
    std::fs::write(&token_path, &soon_jwt).unwrap();
    let cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        token_refresh_mins: 5,
        token_refresh_cmd: "exit 1".to_string(),
        ..Default::default()
    };

    let mgr = AuthManager::new(cfg.clone()).unwrap();
    assert_eq!(mgr.valid_access_token().await.unwrap(), soon_jwt);

    let expired_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now - 60 }), false);
    std::fs::write(&token_path, &expired_jwt).unwrap();
    let err = mgr.valid_access_token().await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("External token refresh failed"),
        "unexpected error: {msg}"
    );
    assert!(msg.contains("exp:"), "missing exp in error: {msg}");
}

#[tokio::test]
async fn test_expired_external_tokens_return_clear_expiry_error() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("expired_token");
    let now = chrono::Utc::now().timestamp();
    let expired_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now - 120 }), false);
    std::fs::write(&token_path, &expired_jwt).unwrap();

    let cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        ..Default::default()
    };
    let mgr_file = AuthManager::new(cfg.clone()).unwrap();
    assert!(!mgr_file.is_refreshable().await);
    let err_file = mgr_file.valid_access_token().await.unwrap_err();
    let msg_file = err_file.to_string();
    assert!(
        msg_file.contains("Token expired (exp:") && msg_file.contains("auth_mode=token_file"),
        "unexpected token_file error: {msg_file}"
    );

    let env_tok = env_access_token_from_str(&expired_jwt, &AppConfig::default()).unwrap();
    assert_eq!(env_tok.auth_mode, "env_token");
    let mgr_env = AuthManager::from_tokens(AppConfig::default(), env_tok);
    let err_env = mgr_env.valid_access_token().await.unwrap_err();
    let msg_env = err_env.to_string();
    assert!(
        msg_env.contains("Token expired (exp:") && msg_env.contains("auth_mode=env_token"),
        "unexpected env_token error: {msg_env}"
    );
}

#[tokio::test]
async fn test_external_token_skips_keyring_and_persistence() {
    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("should_not_be_created_creds.json");
    let token_path = dir.path().join("ext_token");
    let now = chrono::Utc::now().timestamp();
    let fresh_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now + 3600 }), false);
    std::fs::write(&token_path, &fresh_jwt).unwrap();

    let cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        ..Default::default()
    };
    assert!(should_skip_keyring_on_init(&cfg));

    let ext_tok = read_external_token_file(&token_path, &cfg).unwrap();
    let mgr = AuthManager::from_tokens(cfg, ext_tok).with_token_path(cred_path.clone());
    mgr.update_identity(
        "u-ext".into(),
        "External User".into(),
        Some("ext@example.com".into()),
    )
    .await
    .unwrap();
    assert!(
        !cred_path.exists(),
        "external token must never be persisted to credentials.json/keyring"
    );
    let updated = mgr.current_tokens().await.unwrap();
    assert_eq!(updated.access_token, fresh_jwt);
}

#[tokio::test]
async fn test_token_refresh_cmd_coalesces_concurrent_calls() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("access_token");
    let count_path = dir.path().join("runs.log");
    let now = chrono::Utc::now().timestamp();

    let soon_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now + 60 }), false);
    let fresh_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now + 3600 }), false);
    std::fs::write(&token_path, &soon_jwt).unwrap();

    let mut cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        token_refresh_mins: 5,
        ..Default::default()
    };
    #[cfg(windows)]
    {
        cfg.token_refresh_cmd = format!(
            "echo hit>> \"{}\" && echo {fresh_jwt}> \"{}\"",
            count_path.display(),
            token_path.display()
        );
    }
    #[cfg(not(windows))]
    {
        cfg.token_refresh_cmd = format!(
            "echo hit >> '{}' && printf '%s\\n' '{fresh_jwt}' > '{}'",
            count_path.display(),
            token_path.display()
        );
    }

    let mgr = Arc::new(AuthManager::new(cfg).unwrap());
    let (r1, r2, r3) = tokio::join!(
        mgr.valid_access_token(),
        mgr.valid_access_token(),
        mgr.valid_access_token(),
    );
    assert_eq!(r1.unwrap(), fresh_jwt);
    assert_eq!(r2.unwrap(), fresh_jwt);
    assert_eq!(r3.unwrap(), fresh_jwt);
    let log = std::fs::read_to_string(&count_path).unwrap();
    assert_eq!(
        log.lines().count(),
        1,
        "concurrent refresh_cmd calls must coalesce into one execution"
    );
}

#[test]
fn test_diagnose_access_token_scopes_chat_read_basic_only() {
    let jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "scp": "User.Read Chat.ReadBasic",
            "oid": "u-1"
        }),
        false,
    );
    let diag = diagnose_access_token_scopes(&jwt);
    assert!(diag.has_scope_claims);
    assert!(diag.chat_read_basic_only);
    assert!(diag
        .warnings
        .iter()
        .any(|w| w.contains("Presence.Read.All")));
    assert!(!diag.can_read_chats);
    assert!(!diag.can_send_chats);
    assert!(!diag.can_read_channels);
    assert!(diag.warnings.iter().any(|w| w.contains("Chat.ReadBasic")));
}

#[test]
fn test_diagnose_access_token_scopes_full_delegated_and_app_roles() {
    let delegated_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "scp": "User.Read Chat.ReadWrite ChannelMessage.Read.All Presence.Read.All",
            "oid": "u-2"
        }),
        false,
    );
    let diag_del = diagnose_access_token_scopes(&delegated_jwt);
    assert!(diag_del.has_scope_claims);
    assert!(diag_del.can_read_chats);
    assert!(!diag_del.chat_read_basic_only);
    assert!(diag_del.can_send_chats);
    assert!(diag_del.can_read_channels);
    assert!(diag_del.warnings.is_empty());

    let app_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "roles": ["Chat.Read.All", "ChannelMessage.Read.All", "Presence.Read.All"],
            "appid": "app-1"
        }),
        false,
    );
    let diag_app = diagnose_access_token_scopes(&app_jwt);
    assert!(diag_app.has_scope_claims);
    assert!(diag_app.can_read_chats);
    assert!(!diag_app.chat_read_basic_only);
    assert!(!diag_app.can_send_chats);
    assert!(diag_app.can_read_channels);
    assert!(diag_app.warnings.is_empty());

    let app_rw_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "roles": ["Chat.ReadWrite.All", "ChannelMessage.Read.All", "Presence.Read.All"],
            "appid": "app-2"
        }),
        false,
    );
    let diag_app_rw = diagnose_access_token_scopes(&app_rw_jwt);
    assert!(diag_app_rw.can_read_chats);
    assert!(diag_app_rw.can_send_chats);
    assert!(diag_app_rw.can_read_channels);
    assert!(diag_app_rw.warnings.is_empty());
}

#[test]
fn test_diagnose_access_token_scopes_opaque_and_no_claims() {
    let opaque = diagnose_access_token_scopes("opaque-non-jwt-token");
    assert!(!opaque.has_scope_claims);
    assert!(opaque.warnings.is_empty());

    let no_scope_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "oid": "u-3",
            "exp": 1_900_000_000
        }),
        false,
    );
    let no_scope = diagnose_access_token_scopes(&no_scope_jwt);
    assert!(!no_scope.has_scope_claims);
    assert!(no_scope.warnings.is_empty());
}

#[test]
fn test_explain_graph_permission_error_403_vs_network() {
    let basic_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "scp": "User.Read Chat.ReadBasic"
        }),
        false,
    );
    let full_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "scp": "User.Read Chat.ReadWrite ChannelMessage.Read.All Presence.Read.All"
        }),
        false,
    );

    let explained_basic = explain_graph_permission_error(
        "Graph API error (GET https://graph.microsoft.com/v1.0/chats/c1/messages): 403 Forbidden [Forbidden] Missing scope",
        Some(&basic_jwt),
    )
    .expect("403 must be explained");
    assert!(explained_basic.contains("403"));
    assert!(explained_basic.contains("Chat.ReadBasic"));

    let explained_full = explain_graph_permission_error(
        "Graph API error (GET https://graph.microsoft.com/v1.0/chats/c1/messages): 403 Forbidden",
        Some(&full_jwt),
    )
    .expect("403 with full token falls back to generic explanation");
    assert!(explained_full.contains("403"));
    assert!(!explained_full.contains("Chat.ReadBasic"));

    let read_only_jwt = make_test_jwt_with_encoder(
        &serde_json::json!({
            "scp": "User.Read Chat.Read ChannelMessage.Read.All"
        }),
        false,
    );
    let explained_patch = explain_graph_permission_error(
        "Graph API error (PATCH https://graph.microsoft.com/v1.0/teams/t1/channels/c1/messages/m1): 403 Forbidden",
        Some(&read_only_jwt),
    )
    .expect("write 403 must be explained");
    assert!(
        explained_patch.contains("denied this write"),
        "{explained_patch}"
    );
    assert!(
        !explained_patch.contains("read scopes"),
        "{explained_patch}"
    );

    assert_eq!(
        explain_graph_permission_error(
            "Graph HTTP request failed (GET http://127.0.0.1:40312/v1.0/chats/c1/messages): connection refused",
            Some(&basic_jwt),
        ),
        None
    );
    assert_eq!(
        explain_graph_permission_error("dns resolution failed", Some(&basic_jwt)),
        None
    );
}

#[test]
fn test_stored_tokens_debug_redacts_secrets() {
    let tok = StoredTokens {
        access_token: "super-secret-access-token".into(),
        refresh_token: Some("super-secret-refresh-token".into()),
        expires_at: 1_900_000_000,
        client_id: "cid".into(),
        tenant_id: "tid".into(),
        user_id: Some("u1".into()),
        user_display_name: Some("Alice".into()),
        user_email: Some("alice@example.com".into()),
        auth_mode: "pkce".into(),
    };
    let dbg = format!("{tok:?}");
    assert!(!dbg.contains("super-secret-access-token"));
    assert!(!dbg.contains("super-secret-refresh-token"));
    assert!(dbg.contains("[REDACTED]"));
    assert!(dbg.contains("Alice"));
}

#[tokio::test]
async fn test_external_token_file_mtime_len_cache_and_http_client() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("ext_tok.json");
    let now = chrono::Utc::now().timestamp();
    let jwt1 = make_test_jwt_with_encoder(
        &serde_json::json!({ "exp": now + 3600, "oid": "u-1" }),
        false,
    );
    let jwt2 = make_test_jwt_with_encoder(
        &serde_json::json!({ "exp": now + 7200, "oid": "u-2-longer" }),
        false,
    );

    std::fs::write(&token_path, &jwt1).unwrap();
    let cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        ..Default::default()
    };
    let mgr = AuthManager::new(cfg).unwrap();

    let t1 = mgr.cached_external_token_file(&token_path).unwrap();
    assert_eq!(t1.access_token, jwt1);
    let t1_cached = mgr.cached_external_token_file(&token_path).unwrap();
    assert_eq!(t1_cached.access_token, jwt1);

    std::fs::write(&token_path, &jwt2).unwrap();
    let t2 = mgr.cached_external_token_file(&token_path).unwrap();
    assert_eq!(t2.access_token, jwt2);
    assert_eq!(t2.user_id.as_deref(), Some("u-2-longer"));
}

#[tokio::test]
async fn test_token_refresh_cmd_cooldown_while_unexpired() {
    let dir = tempdir().unwrap();
    let token_path = dir.path().join("access_token");
    let count_path = dir.path().join("fail_runs.log");
    let now = chrono::Utc::now().timestamp();

    let soon_jwt = make_test_jwt_with_encoder(&serde_json::json!({ "exp": now + 120 }), false);
    std::fs::write(&token_path, &soon_jwt).unwrap();

    let mut cfg = AppConfig {
        token_file: token_path.to_string_lossy().to_string(),
        token_refresh_mins: 5,
        ..Default::default()
    };
    #[cfg(windows)]
    {
        cfg.token_refresh_cmd = format!("echo hit>> \"{}\" && exit 1", count_path.display());
    }
    #[cfg(not(windows))]
    {
        cfg.token_refresh_cmd = format!("echo hit >> '{}' && exit 1", count_path.display());
    }

    let mgr = AuthManager::new(cfg).unwrap();
    assert_eq!(mgr.valid_access_token().await.unwrap(), soon_jwt);
    assert_eq!(mgr.valid_access_token().await.unwrap(), soon_jwt);
    assert_eq!(mgr.valid_access_token().await.unwrap(), soon_jwt);

    let runs = std::fs::read_to_string(&count_path).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "failing refresh_cmd while token is still valid must enter 15s cooldown"
    );
}

#[tokio::test]
async fn test_accept_pkce_callback_ignores_stray_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        bitefoundry_auth::await_loopback_callback(
            listener,
            "expected-state-123",
            Duration::from_secs(10),
            "Teams CLI",
        )
        .await
    });

    let client = reqwest::Client::new();
    let stray1 = client
        .get(format!("http://{addr}/?foo=bar"))
        .send()
        .await
        .unwrap();
    assert_eq!(stray1.status(), reqwest::StatusCode::BAD_REQUEST);

    let stray2 = client
        .get(format!("http://{addr}/callback?code=wrong&state=bad-state"))
        .send()
        .await
        .unwrap();
    assert_eq!(stray2.status(), reqwest::StatusCode::BAD_REQUEST);

    let ok_resp = client
        .get(format!(
            "http://{addr}/?code=valid-auth-code&state=expected-state-123"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);

    let cb = server_task.await.unwrap().unwrap();
    assert_eq!(cb.code, "valid-auth-code");
}
