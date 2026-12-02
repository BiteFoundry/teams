use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::json;

use crate::{
    auth::{diagnose_access_token_scopes, AuthManager, StoredTokens, TokenScopeDiagnostics},
    cli::format::{format_unix_ts, wrap_graph_permission_error},
    config::{self, AppConfig, Persona},
    daemon::DaemonStatus,
    graph::GraphClient,
    img_preview::{self, TerminalGraphicsCaps},
    storage::Storage,
};

struct DoctorProbeResult {
    me: Option<serde_json::Value>,
    presence: Option<serde_json::Value>,
    error: Option<String>,
}

struct DoctorReport {
    logged_in: bool,
    token_diag: TokenScopeDiagnostics,
    cfg_path: PathBuf,
    cred_path: PathBuf,
    drafts: PathBuf,
    db: PathBuf,
    db_on_network_fs: bool,
    dl_dir: PathBuf,
    configured_scopes: Vec<String>,
    token_file: Option<PathBuf>,
    token_refresh_cmd_configured: bool,
    auth_mode: Option<String>,
    token_expires_at: Option<String>,
    keyring_status: String,
    cache_counts: Result<(usize, usize), String>,
    daemon_status: DaemonStatus,
    graphics_caps: TerminalGraphicsCaps,
    extra_ca: Vec<serde_json::Value>,
    probe: Option<DoctorProbeResult>,
}

fn collect_cache_counts(db: &Path) -> Result<(usize, usize)> {
    if !db.try_exists()? {
        return Ok((0, 0));
    }
    let storage = Storage::open_readonly(db)?;
    Ok((
        storage.list_conversations()?.len(),
        storage.list_teams()?.len(),
    ))
}

fn collect_extra_ca_reports() -> Vec<serde_json::Value> {
    // Extra trust roots on top of the bundled and OS stores (corporate TLS-inspecting proxies).
    match crate::http::inspect_ca_sources() {
        Ok(reports) => reports
            .into_iter()
            .map(|r| {
                if r.loaded_certs > 0 {
                    json!({ "var": r.env_var, "path": r.source, "certificates": r.loaded_certs })
                } else {
                    json!({
                        "var": r.env_var,
                        "path": r.source,
                        "error": r.warnings.first().cloned().unwrap_or_else(|| "no certificates loaded".to_string()),
                    })
                }
            })
            .collect(),
        Err(err) => vec![json!({
            "var": crate::http::EXTRA_CA_ENV,
            "path": std::env::var(crate::http::EXTRA_CA_ENV).unwrap_or_default(),
            "error": err,
        })],
    }
}

async fn run_doctor_probe(
    cfg: &AppConfig,
    auth: &AuthManager,
    user_id: Option<&str>,
) -> Result<DoctorProbeResult> {
    let mut graph = GraphClient::new(cfg.clone(), auth.clone())?;
    if let Some(uid) = user_id {
        graph = graph.with_my_user_id(uid);
    }
    let (me_res, presence_res) = tokio::join!(graph.get_me(), graph.get_my_presence());
    let mut probe_me = None;
    let mut probe_presence = None;
    let mut probe_error = None;
    match me_res {
        Ok(me) => {
            probe_me = Some(serde_json::to_value(&me)?);
            match presence_res {
                Ok(p) => probe_presence = Some(serde_json::to_value(&p)?),
                Err(err) => {
                    let wrapped = wrap_graph_permission_error(&graph, err).await;
                    probe_error = Some(format!("presence probe failed: {wrapped:#}"));
                }
            }
        }
        Err(err) => {
            let wrapped = wrap_graph_permission_error(&graph, err).await;
            probe_error = Some(format!("get_me probe failed: {wrapped:#}"));
        }
    }
    Ok(DoctorProbeResult {
        me: probe_me,
        presence: probe_presence,
        error: probe_error,
    })
}

async fn collect_doctor_report(cfg: &AppConfig, probe: bool) -> Result<DoctorReport> {
    let auth = AuthManager::new(cfg.clone())?;
    let tokens = auth.current_tokens().await;
    let user_id = tokens.as_ref().and_then(|t| t.user_id.as_deref());
    let token_diag = tokens
        .as_ref()
        .map(|t| diagnose_access_token_scopes(&t.access_token))
        .unwrap_or_default();

    let cfg_path = config::config_file_path();
    let cred_path = config::credential_fallback_path();
    let drafts = config::drafts_path();
    let db = config::db_path(user_id);
    let dl_dir = cfg.resolved_download_dir();
    let configured_scopes = cfg.effective_scopes();
    let token_file = cfg.resolved_token_file();
    let token_refresh_cmd_configured = !cfg.token_refresh_cmd.trim().is_empty();
    let auth_mode = tokens.as_ref().map(|t| t.auth_mode.clone());
    let token_expires_at = tokens.as_ref().map(|t| format_unix_ts(t.expires_at));
    let keyring_status = describe_keyring_status(tokens.as_ref(), &cred_path);
    let db_on_network_fs = bitefoundry_sqlite::is_network_filesystem(&db);
    let cache_counts = collect_cache_counts(&db).map_err(|err| format!("{err:#}"));
    let daemon_status = crate::daemon::query_daemon_status(cfg)
        .await
        .unwrap_or_default();
    let graphics_caps = img_preview::detect_graphics_caps(cfg.image_protocol);
    let extra_ca = collect_extra_ca_reports();
    let probe_result = if probe {
        Some(run_doctor_probe(cfg, &auth, user_id).await?)
    } else {
        None
    };

    Ok(DoctorReport {
        logged_in: tokens.is_some(),
        token_diag,
        cfg_path,
        cred_path,
        drafts,
        db,
        db_on_network_fs,
        dl_dir,
        configured_scopes,
        token_file,
        token_refresh_cmd_configured,
        auth_mode,
        token_expires_at,
        keyring_status,
        cache_counts,
        daemon_status,
        graphics_caps,
        extra_ca,
        probe: probe_result,
    })
}

fn print_doctor_json(cfg: &AppConfig, persona: Persona, report: &DoctorReport) -> Result<()> {
    let probe_val = report.probe.as_ref().map(|p| {
        json!({
            "ok": p.error.is_none(),
            "me": p.me,
            "presence": p.presence,
            "error": p.error,
        })
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "persona": persona,
            "scopes": report.token_diag.scopes,
            "roles": report.token_diag.roles,
            "scope_warnings": report.token_diag.warnings,
            "configured_scopes": report.configured_scopes,
            "config_path": report.cfg_path,
            "config_exists": report.cfg_path.exists(),
            "credentials_fallback_path": report.cred_path,
            "credentials_fallback_exists": report.cred_path.exists(),
            "drafts_path": report.drafts,
            "db_path": report.db,
            "db_exists": report.db.exists(),
            "db_on_network_fs": report.db_on_network_fs,
            "db_error": report.cache_counts.as_ref().err(),
            "download_dir": report.dl_dir,
            "github_repo": cfg.github_repo,
            "client_id": cfg.client_id,
            "tenant_id": cfg.tenant_id,
            "graph_base_url": cfg.graph_base_url,
            "auth_base_url": cfg.auth_base_url,
            "keyring_status": report.keyring_status,
            "token_file": report.token_file,
            "token_file_exists": report.token_file.as_ref().map(|p| p.exists()),
            "token_refresh_cmd_configured": report.token_refresh_cmd_configured,
            "token_refresh_mins": cfg.token_refresh_mins,
            "auth_mode": report.auth_mode,
            "token_expires_at": report.token_expires_at,
            "logged_in": report.logged_in,
            "cache_counts": report.cache_counts.as_ref().ok().map(|(conversations, teams)| {
                json!({ "conversations": conversations, "teams": teams })
            }),
            "daemon": {
                "running": report.daemon_status.running,
                "pid": report.daemon_status.pid,
                "transport": report.daemon_status.transport,
                "endpoint": report.daemon_status.endpoint,
                "attached_clients": report.daemon_status.attached_clients,
                "auto_daemon": cfg.auto_daemon,
            },
            "image_protocol": report.graphics_caps.protocol.as_str(),
            "image_protocol_preference": cfg.image_protocol.as_str(),
            "cell_px": [report.graphics_caps.cell_px.0, report.graphics_caps.cell_px.1],
            "tls": {
                "roots": ["bundled", "os"],
                "extra_ca": report.extra_ca,
            },
            "probe": probe_val,
        }))?
    );
    Ok(())
}

fn print_doctor_text(cfg: &AppConfig, persona: Persona, report: &DoctorReport) {
    println!(
        "{} v{} (persona={})",
        persona.bin_name(),
        env!("CARGO_PKG_VERSION"),
        persona.bin_name()
    );
    println!(
        "config.toml: {} (exists={})",
        report.cfg_path.display(),
        report.cfg_path.exists()
    );
    println!(
        "credentials.json: {} (exists={})",
        report.cred_path.display(),
        report.cred_path.exists()
    );
    println!("drafts.json: {}", report.drafts.display());
    print!(
        "cache.db: {} (exists={})",
        report.db.display(),
        report.db.exists()
    );
    if report.db_on_network_fs {
        print!(" [network filesystem: using SQLite DELETE journal mode]");
    }
    if let Err(error) = &report.cache_counts {
        print!(" [error: {error}]");
    }
    println!();
    if let Ok((conversations, teams)) = report.cache_counts {
        println!("cache_counts: conversations={conversations}, teams={teams}");
    }
    println!("download_dir: {}", report.dl_dir.display());
    println!("github_repo: {}", cfg.github_repo);
    println!(
        "configured_scopes ({}): {}",
        report.configured_scopes.len(),
        report.configured_scopes.join(", ")
    );
    if !report.token_diag.scopes.is_empty() {
        println!(
            "token_scopes ({}): {}",
            report.token_diag.scopes.len(),
            report.token_diag.scopes.join(" ")
        );
    } else if report.logged_in {
        println!("token_scopes: (no JWT scp claims)");
    }
    if !report.token_diag.roles.is_empty() {
        println!(
            "token_roles ({}): {}",
            report.token_diag.roles.len(),
            report.token_diag.roles.join(" ")
        );
    }
    for warning in &report.token_diag.warnings {
        println!("scope_warning: {warning}");
    }
    println!("client_id: {}", cfg.client_id);
    println!("tenant_id: {}", cfg.tenant_id);
    println!("graph_base_url: {}", cfg.graph_base_url);
    println!("auth_base_url: {}", cfg.auth_base_url);
    println!("keyring_status: {}", report.keyring_status);
    println!(
        "daemon: running={}, pid={}, endpoint={}, attached_clients={}, auto_daemon={}",
        report.daemon_status.running,
        report
            .daemon_status
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string()),
        report.daemon_status.endpoint.as_deref().unwrap_or("-"),
        report.daemon_status.attached_clients,
        cfg.auto_daemon,
    );
    println!(
        "token_file: {}",
        report
            .token_file
            .as_ref()
            .map(|p| format!("{} (exists={})", p.display(), p.exists()))
            .unwrap_or_else(|| "(unset)".to_string())
    );
    println!(
        "token_refresh_cmd_configured: {} (token_refresh_mins={})",
        report.token_refresh_cmd_configured, cfg.token_refresh_mins
    );
    println!("auth_mode: {}", report.auth_mode.as_deref().unwrap_or("-"));
    println!(
        "token_expires_at: {}",
        report.token_expires_at.as_deref().unwrap_or("-")
    );
    print_doctor_media_tls_and_probe(cfg, report);
}

fn print_doctor_media_tls_and_probe(cfg: &AppConfig, report: &DoctorReport) {
    let cell_suffix = if report.graphics_caps.cell_px_exact {
        ""
    } else {
        " est."
    };
    println!(
        "Image protocol: {} (preference: {}, cell: {}x{}px{})",
        report.graphics_caps.protocol.label(),
        cfg.image_protocol.as_str(),
        report.graphics_caps.cell_px.0,
        report.graphics_caps.cell_px.1,
        cell_suffix,
    );
    if report.extra_ca.is_empty() {
        println!("tls_extra_ca: (none; bundled + OS roots)");
    }
    for source in &report.extra_ca {
        let var = source["var"].as_str().unwrap_or("-");
        let path = source["path"].as_str().unwrap_or("-");
        match source.get("certificates") {
            Some(n) => println!("tls_extra_ca: {var}={path} ({n} certificates)"),
            None => println!(
                "tls_extra_ca: {var}={path} (not loaded: {})",
                source["error"].as_str().unwrap_or("-")
            ),
        }
    }
    if let Some(ref probe) = report.probe {
        if let Some(ref err) = probe.error {
            println!("probe: failed ({err})");
        } else {
            println!(
                "probe: ok (me={}, presence={})",
                probe
                    .me
                    .as_ref()
                    .and_then(|v| v.get("display_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("-"),
                probe
                    .presence
                    .as_ref()
                    .and_then(|v| v.get("availability"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("-"),
            );
        }
    }
}

pub(in crate::cli) async fn cmd_doctor(
    cfg: &AppConfig,
    persona: Persona,
    probe: bool,
    json_out: bool,
) -> Result<()> {
    let report = collect_doctor_report(cfg, probe).await?;
    if json_out {
        print_doctor_json(cfg, persona, &report)?;
    } else {
        print_doctor_text(cfg, persona, &report);
    }
    Ok(())
}

pub(in crate::cli) fn describe_keyring_status(
    tokens: Option<&StoredTokens>,
    fallback_path: &Path,
) -> String {
    match tokens {
        None => "not signed in (no stored token)".to_string(),
        Some(tok) if tok.auth_mode == "env_token" => {
            "env_token (using TEAMS_ACCESS_TOKEN)".to_string()
        }
        Some(tok) if tok.auth_mode == "token_file" => {
            "token_file (using TEAMS_TOKEN_FILE)".to_string()
        }
        Some(_) if fallback_path.exists() => "using credentials.json file fallback".to_string(),
        Some(_) => "OS keyring active (token loaded)".to_string(),
    }
}
