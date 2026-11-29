//! One-click GitHub Release self-updater (`teams update`) with SHA-256 verification
//! and safe Windows NTFS running-executable replacement.

use std::time::Duration;

use anyhow::{Context, Result};
use bitefoundry_runtime::updater::{self as shared, UpdaterConfig};

pub use bitefoundry_runtime::updater::cleanup_stale_old_binary;

use crate::models::UpdateCheckResult;

fn updater_config() -> UpdaterConfig {
    UpdaterConfig::new(
        "teams",
        "teams-cli",
        env!("CARGO_PKG_VERSION"),
        "BiteFoundry/teams",
        ["TEAMS_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
    )
}

fn build_http_client() -> Result<reqwest::Client> {
    crate::http::client_builder()?
        .timeout(Duration::from_secs(60))
        .build()
        .context("Failed to create HTTP client")
}

fn annotate_tls_error(err: anyhow::Error) -> anyhow::Error {
    for cause in err.chain() {
        if let Some(hint) = crate::http::tls_trust_hint(cause) {
            return err.context(hint);
        }
    }
    err
}

/// Checks GitHub Releases (`repo` = `"BiteFoundry/teams"`) for a newer version and optionally replaces the current binary.
pub async fn check_or_apply_update(
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    let cfg = updater_config();
    let client = build_http_client()?;
    shared::check_or_apply_update_with_client(&cfg, &client, repo, check_only, force)
        .await
        .map_err(annotate_tls_error)
}

/// Testable entry point allowing an overridden GitHub API base URL (e.g. mock `axum` server in E2E tests).
pub async fn check_or_apply_update_with_api_base(
    api_base_url: &str,
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    let cfg = updater_config();
    let client = build_http_client()?;
    shared::check_or_apply_update_with_api_base(
        &cfg,
        Some(&client),
        api_base_url,
        repo,
        check_only,
        force,
    )
    .await
    .map_err(annotate_tls_error)
}

#[cfg(test)]
async fn check_or_apply_update_at(
    api_base_url: &str,
    repo: &str,
    check_only: bool,
    force: bool,
    binary_path: &std::path::Path,
    token: Option<String>,
) -> Result<UpdateCheckResult> {
    let cfg = updater_config();
    let client = build_http_client()?;
    shared::check_or_apply_update_at(
        &cfg,
        Some(&client),
        api_base_url,
        repo,
        check_only,
        force,
        binary_path,
        token,
    )
    .await
    .map_err(annotate_tls_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::State,
        http::{header, HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
        Json, Router,
    };
    use bitefoundry_runtime::updater::{
        append_ext_suffix, replace_executable_at, resolve_target_executable, verify_sha256_sums,
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct MockReleaseState {
        base_url: String,
        tag_name: String,
        asset_name: String,
        asset_bytes: Arc<Vec<u8>>,
        sums_text: String,
        required_token: Option<String>,
    }

    async fn mock_latest_release(
        State(state): State<MockReleaseState>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        if let Some(expected_tok) = &state.required_token {
            let expected_hdr = format!("Bearer {expected_tok}");
            let got = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok());
            if got != Some(expected_hdr.as_str()) {
                return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
            }
        }
        let body = serde_json::json!({
            "tag_name": state.tag_name,
            "html_url": format!("{}/BiteFoundry/teams/releases/tag/{}", state.base_url, state.tag_name),
            "assets": [
                {
                    "name": state.asset_name,
                    "size": state.asset_bytes.len() as u64,
                    "url": format!("{}/assets/binary", state.base_url),
                    "browser_download_url": format!("{}/download/{}", state.base_url, state.asset_name)
                },
                {
                    "name": "SHA256SUMS.txt",
                    "size": state.sums_text.len() as u64,
                    "url": format!("{}/assets/sums", state.base_url),
                    "browser_download_url": format!("{}/download/SHA256SUMS.txt", state.base_url)
                }
            ]
        });
        Json(body).into_response()
    }

    async fn mock_binary_api(
        State(state): State<MockReleaseState>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        if headers.get(header::ACCEPT).and_then(|v| v.to_str().ok())
            != Some("application/octet-stream")
        {
            return (StatusCode::BAD_REQUEST, "missing octet-stream accept").into_response();
        }
        (StatusCode::OK, (*state.asset_bytes).clone()).into_response()
    }

    async fn mock_sums_api(State(state): State<MockReleaseState>) -> impl IntoResponse {
        (StatusCode::OK, state.sums_text.clone()).into_response()
    }

    async fn mock_binary_browser(State(state): State<MockReleaseState>) -> impl IntoResponse {
        (StatusCode::OK, (*state.asset_bytes).clone()).into_response()
    }

    #[test]
    fn test_sha256_verification_success_and_mismatch() {
        let payload = b"teams-binary-content-v0.9.0";
        let digest = crate::hex_encode(Sha256::digest(payload));
        let sums = format!("{digest}  teams.exe\n0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n");
        verify_sha256_sums(&sums, "teams.exe", payload).unwrap();

        let err = verify_sha256_sums(&sums, "teams.exe", b"tampered-bytes").unwrap_err();
        assert!(err.to_string().contains("SHA-256 verification failed"));

        let missing = verify_sha256_sums(&sums, "missing.zip", payload).unwrap_err();
        assert!(missing.to_string().contains("not found in SHA256SUMS.txt"));
    }

    #[tokio::test]
    async fn test_mock_github_release_check_and_atomic_old_replacement() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let new_binary = b"NEW-TEAMS-BINARY-V9.9.9".to_vec();
        let asset_name = if cfg!(windows) { "teams.exe" } else { "teams" }.to_string();
        let digest = crate::hex_encode(Sha256::digest(&new_binary));
        let sums_text = format!("{digest}  {asset_name}\n");

        let state = MockReleaseState {
            base_url: base_url.clone(),
            tag_name: "v9.9.9".to_string(),
            asset_name: asset_name.clone(),
            asset_bytes: Arc::new(new_binary.clone()),
            sums_text,
            required_token: Some("secret-gh-token".to_string()),
        };

        let app = Router::new()
            .route(
                "/repos/BiteFoundry/teams/releases/latest",
                get(mock_latest_release),
            )
            .route("/assets/binary", get(mock_binary_api))
            .route("/assets/sums", get(mock_sums_api))
            .route("/download/SHA256SUMS.txt", get(mock_sums_api))
            .route(&format!("/download/{asset_name}"), get(mock_binary_browser))
            .with_state(state);

        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let fake_exe = tmp.path().join(&asset_name);
        std::fs::write(&fake_exe, b"OLD-TEAMS-BINARY-V0.2.0").unwrap();

        // 1. check_only = true leaves binary untouched
        let check_res = check_or_apply_update_at(
            &base_url,
            "BiteFoundry/teams",
            true,
            false,
            &fake_exe,
            Some("secret-gh-token".to_string()),
        )
        .await
        .unwrap();
        assert!(check_res.update_available);
        assert!(!check_res.updated);
        assert_eq!(check_res.latest_version, "9.9.9");
        assert_eq!(
            std::fs::read(&fake_exe).unwrap(),
            b"OLD-TEAMS-BINARY-V0.2.0"
        );

        // 2. check_only = false downloads, verifies SHA-256, and atomically moves old -> .old
        let apply_res = check_or_apply_update_at(
            &base_url,
            "BiteFoundry/teams",
            false,
            false,
            &fake_exe,
            Some("secret-gh-token".to_string()),
        )
        .await
        .unwrap();
        assert!(apply_res.updated);
        assert_eq!(apply_res.asset_name.as_deref(), Some(asset_name.as_str()));
        assert_eq!(std::fs::read(&fake_exe).unwrap(), new_binary);
        let old_exe = append_ext_suffix(&fake_exe, ".old");
        if cfg!(unix) {
            assert!(!old_exe.exists());
        } else {
            assert_eq!(std::fs::read(&old_exe).unwrap(), b"OLD-TEAMS-BINARY-V0.2.0");
        }
        assert!(!append_ext_suffix(&fake_exe, ".new").exists());

        server.abort();
    }

    #[tokio::test]
    async fn test_mock_github_release_checksum_mismatch_aborts_before_replace() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let asset_name = if cfg!(windows) { "teams.exe" } else { "teams" }.to_string();
        let state = MockReleaseState {
            base_url: base_url.clone(),
            tag_name: "v9.9.9".to_string(),
            asset_name: asset_name.clone(),
            asset_bytes: Arc::new(b"CORRUPTED-BYTES".to_vec()),
            sums_text: format!(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  {asset_name}\n"
            ),
            required_token: None,
        };

        let app = Router::new()
            .route(
                "/repos/BiteFoundry/teams/releases/latest",
                get(mock_latest_release),
            )
            .route("/assets/binary", get(mock_binary_api))
            .route("/assets/sums", get(mock_sums_api))
            .route("/download/SHA256SUMS.txt", get(mock_sums_api))
            .route(&format!("/download/{asset_name}"), get(mock_binary_browser))
            .with_state(state);

        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let fake_exe = tmp.path().join(&asset_name);
        std::fs::write(&fake_exe, b"ORIGINAL-SAFE-BINARY").unwrap();

        let err = check_or_apply_update_at(
            &base_url,
            "BiteFoundry/teams",
            false,
            false,
            &fake_exe,
            None,
        )
        .await
        .unwrap_err();
        let err_chain = format!("{err:#}");
        assert!(
            err_chain.contains("SHA-256"),
            "unexpected error: {err_chain}"
        );
        assert_eq!(std::fs::read(&fake_exe).unwrap(), b"ORIGINAL-SAFE-BINARY");
        assert!(!append_ext_suffix(&fake_exe, ".old").exists());

        server.abort();
    }

    #[tokio::test]
    async fn test_apply_update_rejects_missing_sha256sums() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let asset_name = if cfg!(windows) { "teams.exe" } else { "teams" }.to_string();
        let asset_name_clone = asset_name.clone();
        let base_clone = base_url.clone();

        let app = Router::new().route(
            "/repos/BiteFoundry/teams/releases/latest",
            get(move || {
                let asset_name = asset_name_clone.clone();
                let base_url = base_clone.clone();
                async move {
                    Json(serde_json::json!({
                        "tag_name": "v9.9.9",
                        "html_url": format!("{base_url}/BiteFoundry/teams/releases/tag/v9.9.9"),
                        "assets": [
                            {
                                "name": asset_name,
                                "size": 10,
                                "url": format!("{base_url}/assets/binary"),
                                "browser_download_url": format!("{base_url}/download/{asset_name}")
                            }
                        ]
                    }))
                }
            }),
        );

        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let fake_exe = tmp.path().join(&asset_name);
        std::fs::write(&fake_exe, b"ORIGINAL-SAFE-BINARY").unwrap();

        let err = check_or_apply_update_at(
            &base_url,
            "BiteFoundry/teams",
            false,
            false,
            &fake_exe,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("missing SHA256SUMS.txt"),
            "unexpected error: {err}"
        );
        assert_eq!(std::fs::read(&fake_exe).unwrap(), b"ORIGINAL-SAFE-BINARY");

        server.abort();
    }

    #[test]
    fn test_resolve_target_executable_preserves_symlink_and_refuses_new_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real_dir = tmp.path().join("cellar");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let real_exe = real_dir.join(if cfg!(windows) { "teams.exe" } else { "teams" });
        std::fs::write(&real_exe, b"OLD-BIN").unwrap();
        assert_eq!(resolve_target_executable(&real_exe), real_exe);

        let link_exe = bin_dir.join(if cfg!(windows) { "teams.exe" } else { "teams" });
        let symlink_created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&real_exe, &link_exe).unwrap();
                true
            }
            #[cfg(windows)]
            {
                match std::os::windows::fs::symlink_file(&real_exe, &link_exe) {
                    Ok(()) => true,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::PermissionDenied
                            || err.raw_os_error() == Some(1314) =>
                    {
                        false
                    }
                    Err(err) => panic!("unexpected symlink_file error: {err}"),
                }
            }
        };
        if !symlink_created {
            return;
        }

        let resolved = resolve_target_executable(&link_exe);
        assert_eq!(resolved, std::fs::canonicalize(&real_exe).unwrap());

        replace_executable_at(&resolved, b"NEW-BIN").unwrap();
        assert!(link_exe
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&real_exe).unwrap(), b"NEW-BIN");
        assert_eq!(std::fs::read(&link_exe).unwrap(), b"NEW-BIN");

        let decoy = tmp.path().join("decoy");
        std::fs::write(&decoy, b"DECOY").unwrap();
        let new_path = append_ext_suffix(&resolved, ".new");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&decoy, &new_path).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&decoy, &new_path).unwrap();

        let err = replace_executable_at(&resolved, b"TAMPER").unwrap_err();
        assert!(
            err.to_string()
                .contains("Refusing to write update binary through symlink"),
            "{err}"
        );
        assert_eq!(std::fs::read(&decoy).unwrap(), b"DECOY");
    }
}
