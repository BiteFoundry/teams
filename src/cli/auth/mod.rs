//! Authentication, diagnostics (`whoami`, `doctor`), TUI launch, and self-update commands.

mod doctor;
mod whoami;

use std::io::IsTerminal;

use anyhow::{bail, Result};
use serde_json::json;

use crate::{
    auth::{has_env_client_secret, AuthManager, LoginOptions},
    cli::{format::format_unix_ts, runtime::open_runtime},
    config::{AppConfig, Persona},
    graph::GraphClient,
    tui, updater,
};

pub(super) use self::doctor::cmd_doctor;
pub(super) use self::whoami::cmd_whoami;

fn is_interactive_tty() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub(in crate::cli) fn login_uses_interactive_browser(
    opts: &LoginOptions,
    has_env_secret: bool,
) -> bool {
    let has_access_token = opts
        .access_token
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_client_secret = opts
        .client_secret
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || has_env_secret;
    !has_access_token && !has_client_secret && !opts.device_code
}

pub(in crate::cli) fn can_launch_browser_login(is_tty: bool, json_out: bool) -> bool {
    is_tty && !json_out
}

pub(super) async fn cmd_tui(
    cfg: &mut AppConfig,
    persona: Persona,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    let auth = AuthManager::new(cfg.clone())?;
    if auth.current_tokens().await.is_none() {
        if !can_launch_browser_login(is_interactive_tty(), false) {
            bail!(
                "Not authenticated. Run `{} login` in an interactive terminal or set `TEAMS_TOKEN_FILE` / `TEAMS_ACCESS_TOKEN`.",
                persona.bin_name()
            );
        }
        println!("No stored sign-in credentials found. Starting Microsoft account sign-in.");
        println!(
            "(To use a custom Azure App: {} login --client-id <APP_ID> --tenant-id <TENANT_ID>)",
            persona.bin_name()
        );
        cmd_login(cfg, LoginOptions::default(), false).await?;
        println!();
    }

    let (auth, graph, storage) = open_runtime(cfg, true).await?;
    tui::run_with_options(
        cfg.clone(),
        auth,
        graph,
        storage,
        theme_override,
        no_nerd_fonts,
    )
    .await
}

pub(super) async fn cmd_login(
    cfg: &mut AppConfig,
    opts: LoginOptions,
    json_out: bool,
) -> Result<()> {
    if login_uses_interactive_browser(&opts, has_env_client_secret())
        && !can_launch_browser_login(is_interactive_tty(), json_out)
    {
        bail!(
            "Not authenticated. Interactive browser login requires a TTY (pass `--device-code`, `--token`, `--client-secret`, or run `{} login` interactively).",
            Persona::detect().bin_name()
        );
    }
    let mut config_changed = false;
    if let Some(ref cid) = opts.client_id {
        let trimmed = cid.trim();
        if !trimmed.is_empty() && cfg.client_id != trimmed {
            cfg.client_id = trimmed.to_string();
            config_changed = true;
        }
    }
    if let Some(ref tid) = opts.tenant_id {
        let trimmed = tid.trim();
        if !trimmed.is_empty() && cfg.tenant_id != trimmed {
            cfg.tenant_id = trimmed.to_string();
            config_changed = true;
        }
    }

    let auth = AuthManager::new(cfg.clone())?;
    let tokens = auth.login(&opts).await?;
    let graph = GraphClient::new(cfg.clone(), auth.clone())?;
    let me = graph.get_me().await?;
    // Nothing is saved until the candidate token passes `/me`, so a failed sign-in keeps the
    // previous config and credentials; `update_identity` persists the new tokens.
    if config_changed {
        cfg.save()?;
    }
    let email = me.mail.clone().or_else(|| me.user_principal_name.clone());
    auth.update_identity(me.id.clone(), me.display_name.clone(), email.clone())
        .await?;

    let updated = auth.current_tokens().await.unwrap_or(tokens);
    // A daemon still signed in as the previous account would keep syncing it.
    if let Err(err) = crate::daemon::stop_daemon_if_other_user(cfg, &me.id).await {
        eprintln!("warning: could not stop the background daemon of the previous account: {err:#}");
    }

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "user": me,
                "client_id": updated.client_id,
                "tenant_id": updated.tenant_id,
                "auth_mode": updated.auth_mode,
                "expires_at": updated.expires_at,
            }))?
        );
    } else {
        println!(
            "Signed in as: {} ({}) [id={}]",
            me.display_name,
            email.as_deref().unwrap_or("-"),
            me.id
        );
        println!(
            "Auth mode: {} · tenant={} · expires: {}",
            updated.auth_mode,
            updated.tenant_id,
            format_unix_ts(updated.expires_at)
        );
    }
    Ok(())
}

pub(super) async fn cmd_logout(cfg: &AppConfig, json_out: bool) -> Result<()> {
    // The daemon holds its own copy of the tokens: stop it so it does not sync on as the
    // account that just signed out. Logout itself never fails because of it.
    if let Err(err) = crate::daemon::stop_daemon(cfg).await {
        eprintln!("warning: could not stop the background daemon: {err:#}");
    }
    let auth = AuthManager::new(cfg.clone())?;
    auth.logout().await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&json!({ "ok": true }))?);
    } else {
        println!("Signed out and removed stored tokens.");
    }
    Ok(())
}

pub(super) async fn cmd_update(
    cfg: &AppConfig,
    check: bool,
    force: bool,
    repo_override: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let repo = repo_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.github_repo);
    let result = updater::check_or_apply_update(repo, check, force).await?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("Repository: {repo}");
        println!("Current version: v{}", result.current_version);
        println!("Latest version: v{}", result.latest_version);
        if result.updated {
            println!(
                "Update complete: {} ({})",
                result.binary_path.display(),
                result.asset_name.as_deref().unwrap_or("-")
            );
        } else if result.update_available {
            println!("New version available: {}", result.release_url);
            if check {
                println!("Running in --check mode; binary was not replaced.");
            }
        } else {
            println!("Already up to date.");
        }
    }
    Ok(())
}
