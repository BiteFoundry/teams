use anyhow::{bail, Result};
use serde_json::json;

use crate::{
    auth::{diagnose_access_token_scopes, AuthManager, StoredTokens, TokenScopeDiagnostics},
    cli::format::{format_unix_ts, DetailedError},
    config::{AppConfig, Persona},
    graph::GraphClient,
    safe_text::sanitize_terminal_inline,
};

struct WhoamiIdentity {
    user_id: Option<String>,
    display_name: Option<String>,
    email: Option<String>,
}

async fn load_tokens_or_sign_in_error(
    cfg: &AppConfig,
    auth: &AuthManager,
    persona: Persona,
) -> Result<StoredTokens> {
    if let Some(t) = auth.current_tokens().await {
        return Ok(t);
    }
    if let Some(ref tf) = cfg.resolved_token_file() {
        if !tf.exists() {
            bail!(
                "Sign-in required. Run `{} login` or set `TEAMS_TOKEN_FILE` / `TEAMS_ACCESS_TOKEN`. (Configured TEAMS_TOKEN_FILE not found: {})",
                persona.bin_name(),
                tf.display()
            );
        }
        bail!(
            "Sign-in required. Run `{} login` or set a valid `TEAMS_TOKEN_FILE` ({}) / `TEAMS_ACCESS_TOKEN`.",
            persona.bin_name(),
            tf.display()
        );
    }
    bail!(
        "Sign-in required. Run `{} login` or set `TEAMS_TOKEN_FILE` / `TEAMS_ACCESS_TOKEN`.",
        persona.bin_name()
    );
}

async fn maybe_refresh_tokens(
    auth: &AuthManager,
    mut tokens: StoredTokens,
    refresh_skew_secs: i64,
) -> (StoredTokens, Option<anyhow::Error>) {
    let mut refresh_failure: Option<anyhow::Error> = None;
    if tokens.is_expired_soon(refresh_skew_secs) && auth.is_refreshable().await {
        match auth.refresh_now().await {
            Ok(refreshed) => {
                tokens = refreshed;
            }
            Err(refresh_err) => {
                if tokens.is_expired_soon(0) {
                    refresh_failure = Some(refresh_err);
                } else {
                    eprintln!(
                        "Warning: automatic token refresh failed ({refresh_err}); continuing with existing token (expires: {}).",
                        format_unix_ts(tokens.expires_at)
                    );
                }
            }
        }
    }
    (tokens, refresh_failure)
}

fn expired_token_error(
    persona: Persona,
    tokens: &StoredTokens,
    scope_diag: &TokenScopeDiagnostics,
    refresh_failure: Option<&anyhow::Error>,
    json_out: bool,
) -> anyhow::Error {
    let err_detail = match refresh_failure {
        Some(err) => format!(
            "Token expired (exp: {}, auth_mode={}) — automatic refresh failed: {err:#}",
            format_unix_ts(tokens.expires_at),
            tokens.auth_mode
        ),
        None => format!(
            "Token expired (exp: {}, auth_mode={}) — refresh the token and retry.",
            format_unix_ts(tokens.expires_at),
            tokens.auth_mode
        ),
    };
    if json_out {
        let details = json!({
            "persona": persona,
            "user_id": tokens.user_id,
            "display_name": tokens.user_display_name,
            "email": tokens.user_email,
            "client_id": tokens.client_id,
            "tenant_id": tokens.tenant_id,
            "auth_mode": tokens.auth_mode,
            "expires_at": tokens.expires_at,
            "expires_at_human": format_unix_ts(tokens.expires_at),
            "expired": true,
            "expiring_soon": true,
            "status": "expired",
            "scopes": scope_diag.scopes,
            "roles": scope_diag.roles,
            "scope_warnings": scope_diag.warnings,
            "error": format!("Token expired (exp: {}) — refresh and retry", format_unix_ts(tokens.expires_at)),
        });
        return DetailedError {
            message: format!(
                "Token expired (exp: {}) — refresh the token and retry.",
                format_unix_ts(tokens.expires_at)
            ),
            details,
        }
        .into();
    }
    anyhow::anyhow!("{err_detail}")
}

fn print_whoami_output(
    persona: Persona,
    tokens: &StoredTokens,
    identity: &WhoamiIdentity,
    scope_diag: &TokenScopeDiagnostics,
    expiring_soon: bool,
    json_out: bool,
) -> Result<()> {
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "persona": persona,
                "user_id": identity.user_id,
                "display_name": identity.display_name,
                "email": identity.email,
                "client_id": tokens.client_id,
                "tenant_id": tokens.tenant_id,
                "auth_mode": tokens.auth_mode,
                "expires_at": tokens.expires_at,
                "expires_at_human": format_unix_ts(tokens.expires_at),
                "expired": false,
                "expiring_soon": expiring_soon,
                "status": if expiring_soon { "expiring_soon" } else { "valid" },
                "scopes": scope_diag.scopes,
                "roles": scope_diag.roles,
                "scope_warnings": scope_diag.warnings,
            }))?
        );
    } else {
        println!("persona: {}", persona.bin_name());
        println!(
            "user: {} ({})",
            sanitize_terminal_inline(identity.display_name.as_deref().unwrap_or("-")),
            sanitize_terminal_inline(identity.email.as_deref().unwrap_or("-"))
        );
        println!("user_id: {}", identity.user_id.as_deref().unwrap_or("-"));
        println!("client_id: {}", tokens.client_id);
        println!("tenant_id: {}", tokens.tenant_id);
        println!("auth_mode: {}", tokens.auth_mode);
        println!(
            "token_expires: {} ({})",
            format_unix_ts(tokens.expires_at),
            if expiring_soon {
                "expiring soon — refresh recommended"
            } else {
                "valid"
            }
        );
        if !scope_diag.scopes.is_empty() {
            println!("token_scopes (scp): {}", scope_diag.scopes.join(" "));
        } else if !scope_diag.has_scope_claims {
            println!("token_scopes (scp): (no JWT claims)");
        }
        if !scope_diag.roles.is_empty() {
            println!("token_roles: {}", scope_diag.roles.join(" "));
        }
        for warning in &scope_diag.warnings {
            println!("scope_warning: {warning}");
        }
    }
    Ok(())
}

pub(in crate::cli) async fn cmd_whoami(
    cfg: &AppConfig,
    persona: Persona,
    json_out: bool,
) -> Result<()> {
    let auth = AuthManager::new(cfg.clone())?;
    let tokens = load_tokens_or_sign_in_error(cfg, &auth, persona).await?;

    let refresh_skew_secs = (cfg.token_refresh_mins.max(1) * 60) as i64;
    let (tokens, refresh_failure) = maybe_refresh_tokens(&auth, tokens, refresh_skew_secs).await;
    let scope_diag = diagnose_access_token_scopes(&tokens.access_token);

    if tokens.is_expired_soon(0) {
        return Err(expired_token_error(
            persona,
            &tokens,
            &scope_diag,
            refresh_failure.as_ref(),
            json_out,
        ));
    }

    let graph = GraphClient::new(cfg.clone(), auth.clone())?;
    let mut profile_err: Option<anyhow::Error> = None;
    let live_profile = if tokens.user_id.is_none() || tokens.user_display_name.is_none() {
        match graph.get_me().await {
            Ok(p) => Some(p),
            Err(e) => {
                profile_err = Some(e);
                None
            }
        }
    } else {
        None
    };

    let identity = WhoamiIdentity {
        user_id: tokens
            .user_id
            .clone()
            .or_else(|| live_profile.as_ref().map(|p| p.id.clone())),
        display_name: tokens
            .user_display_name
            .clone()
            .or_else(|| live_profile.as_ref().map(|p| p.display_name.clone())),
        email: tokens.user_email.clone().or_else(|| {
            live_profile
                .as_ref()
                .and_then(|p| p.mail.clone().or_else(|| p.user_principal_name.clone()))
        }),
    };

    if identity.display_name.is_none() && identity.user_id.is_none() {
        if let Some(err) = profile_err {
            bail!(
                "Failed to fetch profile (/me) (auth_mode={}, expires: {}): {err:#}",
                tokens.auth_mode,
                format_unix_ts(tokens.expires_at)
            );
        }
    }

    let expiring_soon = !tokens.is_expired_soon(0) && tokens.is_expired_soon(refresh_skew_secs);
    print_whoami_output(
        persona,
        &tokens,
        &identity,
        &scope_diag,
        expiring_soon,
        json_out,
    )
}
