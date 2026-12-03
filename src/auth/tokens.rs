//! Keyring/fallback token persistence, JWT scope diagnostics, Graph 403 explanations,
//! and external token parsing helpers backed by `bitefoundry-auth`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use bitefoundry_auth::{
    decode_jwt_claims_unverified, looks_like_graph_403, parse_external_token_payload,
    strip_bearer_prefix, ExternalTokenBroker, ExternalTokenConfig, ExternalTokenSource, JwtClaims,
    KeyringStoreConfig, KeyringTokenStore, M365AppSpec, M365AuthManager, M365Tokens,
    MemoryTokenStore, ResolvedExternalToken, TokenStore, INSUFFICIENT_PERMISSIONS_PREFIX,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{credential_fallback_path, AppConfig};

pub(super) const KEYRING_SERVICE: &str = "teams-cli";
/// Keyring account of the default profile. Other `TEAMS_CONFIG_DIR` profiles get their own,
/// see [`keyring_account`].
pub(super) const KEYRING_DEFAULT_ACCOUNT: &str = "default";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix epoch seconds when `access_token` expires.
    pub expires_at: i64,
    pub client_id: String,
    pub tenant_id: String,
    pub user_id: Option<String>,
    pub user_display_name: Option<String>,
    pub user_email: Option<String>,
    pub auth_mode: String,
}

impl std::fmt::Debug for StoredTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTokens")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at", &self.expires_at)
            .field("client_id", &self.client_id)
            .field("tenant_id", &self.tenant_id)
            .field("user_id", &self.user_id)
            .field("user_display_name", &self.user_display_name)
            .field("user_email", &self.user_email)
            .field("auth_mode", &self.auth_mode)
            .finish()
    }
}

impl StoredTokens {
    pub fn is_expired_soon(&self, skew_secs: i64) -> bool {
        let now = chrono::Utc::now().timestamp();
        self.expires_at <= now + skew_secs
    }

    pub(super) fn to_m365(&self) -> M365Tokens {
        M365Tokens {
            access_token: self.access_token.clone(),
            refresh_token: self.refresh_token.clone(),
            expires_at_unix: self.expires_at,
            scope: None,
            tenant_id: self.tenant_id.clone(),
            client_id: self.client_id.clone(),
            account_hint: self.user_email.clone(),
        }
    }

    pub(super) fn to_resolved_external(&self) -> ResolvedExternalToken {
        let source = match self.auth_mode.as_str() {
            "env_token" => ExternalTokenSource::Env,
            "refresh_cmd" => ExternalTokenSource::RefreshCmd,
            _ => ExternalTokenSource::TokenFile(PathBuf::new()),
        };
        ResolvedExternalToken {
            access_token: self.access_token.clone(),
            refresh_token: self.refresh_token.clone(),
            expires_at_unix: Some(self.expires_at),
            client_id: Some(self.client_id.clone()),
            tenant_id: Some(self.tenant_id.clone()),
            source,
        }
    }
}

/// Builds the BiteFoundry M365 application specification for `teams-cli`.
pub fn m365_app_spec(config: &AppConfig) -> M365AppSpec {
    M365AppSpec {
        app_name: "Microsoft Teams CLI".to_string(),
        default_client_id: config.client_id.clone(),
        default_tenant_id: config.tenant_id.clone(),
        scopes: config.effective_scopes(),
        keyring_service: KEYRING_SERVICE.to_string(),
        fallback_path: credential_fallback_path(),
        extra_ca_env: "TEAMS_EXTRA_CA_PEM".to_string(),
        external_env_prefix: "TEAMS".to_string(),
    }
}

pub(super) fn build_external_broker(config: &AppConfig) -> ExternalTokenBroker {
    let refresh_override =
        (!config.token_refresh_cmd.trim().is_empty()).then(|| config.token_refresh_cmd.clone());
    ExternalTokenBroker::new(ExternalTokenConfig::from_prefix("TEAMS"))
        .with_token_file_override(config.resolved_token_file())
        .with_refresh_cmd_override(refresh_override)
}

pub(super) fn build_m365_manager(
    config: &AppConfig,
    external: ExternalTokenBroker,
) -> Result<M365AuthManager> {
    let store: Arc<dyn TokenStore<M365Tokens>> = Arc::new(MemoryTokenStore::new());
    Ok(M365AuthManager::with_store(m365_app_spec(config), store)?
        .with_auth_base_url(config.auth_base_url.clone())
        .with_external_broker(external))
}

fn teams_keyring_store() -> KeyringTokenStore<StoredTokens> {
    let cfg = KeyringStoreConfig::new(KEYRING_SERVICE, credential_fallback_path())
        .with_account(keyring_account())
        .with_disable_keyring_env("TEAMS_DISABLE_KEYRING");
    KeyringTokenStore::new(cfg)
}

pub fn load_stored_tokens() -> Result<Option<StoredTokens>> {
    teams_keyring_store().load_preferring(|kr, fl| fl.expires_at > kr.expires_at)
}

pub fn save_stored_tokens(tokens: &StoredTokens) -> Result<()> {
    teams_keyring_store().save_mirrored(tokens).map(|_| ())
}

pub fn delete_stored_tokens() -> Result<()> {
    teams_keyring_store().clear()
}

#[cfg(test)]
pub(crate) fn load_tokens_from_path(path: &Path) -> Result<Option<StoredTokens>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read credential file: {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let parsed: StoredTokens = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse credential file: {}", path.display()))?;
    Ok(Some(parsed))
}

#[cfg(test)]
pub(crate) fn save_tokens_to_path(tokens: &StoredTokens, path: &Path) -> Result<()> {
    let json = serde_json::to_vec_pretty(tokens)?;
    bitefoundry_auth::write_atomic_0600(path, &json)
}

#[cfg(test)]
pub(crate) fn delete_tokens_at_path(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)
            .with_context(|| format!("Failed to delete credential file: {}", path.display()))?;
    }
    Ok(())
}

pub(super) fn build_auth_http_client() -> Result<reqwest::Client> {
    crate::http::client_builder()?
        .timeout(Duration::from_secs(30))
        .build()
        .context("Failed to initialize HTTP client")
}

/// Keyring account for the active profile. The default config directory keeps the historical
/// `"default"` account; any other `TEAMS_CONFIG_DIR` gets an account derived from its path.
fn keyring_account() -> String {
    keyring_account_for(
        &crate::config::config_dir(),
        &crate::config::default_config_dir(),
    )
}

pub(super) fn keyring_account_for(config_dir: &Path, default_config_dir: &Path) -> String {
    let dir = normalize_profile_dir(config_dir);
    if dir == normalize_profile_dir(default_config_dir) {
        return KEYRING_DEFAULT_ACCOUNT.to_string();
    }
    let digest = Sha256::digest(dir.as_bytes());
    format!("profile-{}", &crate::hex_encode(digest)[..16])
}

/// One spelling per directory: absolute, without trailing separators, and on Windows with
/// backslashes and in lowercase. The directory does not need to exist.
fn normalize_profile_dir(dir: &Path) -> String {
    let abs = crate::config::canonicalize_existing_ancestor(dir);
    #[allow(unused_mut)]
    let mut s = abs.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        s = s.replace('/', "\\").to_lowercase();
    }
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) && !s.ends_with(":\\") {
        s.pop();
    }
    s
}

pub(super) fn env_client_secret() -> Option<String> {
    std::env::var("TEAMS_CLIENT_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn should_skip_keyring_on_init(config: &AppConfig) -> bool {
    build_external_broker(config).has_external_source()
}

#[cfg(test)]
pub(super) fn env_access_token_from_str(raw: &str, config: &AppConfig) -> Option<StoredTokens> {
    let trimmed = strip_bearer_prefix(raw);
    if trimmed.is_empty() {
        return None;
    }
    Some(stored_tokens_from_jwt(
        trimmed,
        None,
        None,
        &config.client_id,
        &config.tenant_id,
        "env_token",
    ))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenScopeDiagnostics {
    pub scopes: Vec<String>,
    pub roles: Vec<String>,
    pub has_scope_claims: bool,
    pub can_read_chats: bool,
    pub chat_read_basic_only: bool,
    pub can_send_chats: bool,
    pub can_read_channels: bool,
    pub warnings: Vec<String>,
}

/// Inspects JWT `scp` / `roles` claims on an access token to detect missing or restricted Teams Graph permissions.
pub fn diagnose_access_token_scopes(access_token: &str) -> TokenScopeDiagnostics {
    let Some(claims) = decode_jwt_claims_unverified(access_token) else {
        return TokenScopeDiagnostics::default();
    };
    let has_scope_claims = !claims.scp.is_empty() || !claims.roles.is_empty();
    let can_read_chats = claims.has_any_scope(&[
        "Chat.Read",
        "Chat.ReadWrite",
        "Chat.Read.All",
        "Chat.ReadWrite.All",
    ]);
    let has_chat_basic = claims.has_any_scope(&["Chat.ReadBasic", "Chat.ReadBasic.All"]);
    let chat_read_basic_only = has_chat_basic && !can_read_chats;
    let can_send_chats =
        claims.has_any_scope(&["Chat.ReadWrite", "Chat.ReadWrite.All", "ChatMessage.Send"]);
    let can_read_channels =
        claims.has_any_scope(&["ChannelMessage.Read.All", "ChannelMessage.ReadWrite"]);

    let mut warnings = Vec::new();
    if has_scope_claims {
        if chat_read_basic_only {
            warnings.push(
                "Current token only has `Chat.ReadBasic` without `Chat.Read` / `Chat.ReadWrite`; reading message bodies and older history is restricted.".to_string(),
            );
        } else if !can_read_chats {
            warnings.push(
                "Current token lacks `Chat.Read` or `Chat.ReadWrite`; reading 1:1 or group chat messages may be denied.".to_string(),
            );
        }
        if !claims.has_any_scope(&["Presence.Read.All"]) {
            warnings.push(
                "Current token lacks `Presence.Read.All`; refresh consent to show peer presence."
                    .to_string(),
            );
        }
        if !can_read_channels {
            warnings.push(
                "Current token lacks `ChannelMessage.Read.All`; reading channel messages and history may be restricted.".to_string(),
            );
        }
    }

    TokenScopeDiagnostics {
        scopes: claims.scp,
        roles: claims.roles,
        has_scope_claims,
        can_read_chats,
        chat_read_basic_only,
        can_send_chats,
        can_read_channels,
        warnings,
    }
}

/// Converts a raw Graph 403 / insufficient-privileges error into an actionable English explanation with token scope context.
pub fn explain_graph_permission_error(err_msg: &str, access_token: Option<&str>) -> Option<String> {
    if !looks_like_graph_403(err_msg) {
        return None;
    }
    let write_method = err_msg
        .find(crate::graph::GRAPH_API_ERROR_PREFIX)
        .and_then(|pos| {
            err_msg[pos + crate::graph::GRAPH_API_ERROR_PREFIX.len()..]
                .split_whitespace()
                .next()
        })
        .filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase()) && *m != "GET");
    if write_method.is_some() {
        return Some(format!(
            "{INSUFFICIENT_PERMISSIONS_PREFIX} Graph denied this write. Sending needs `ChatMessage.Send` or `Chat.ReadWrite` (chats) / `ChannelMessage.Send` (channels); editing channel messages needs `ChannelMessage.ReadWrite`; or Teams policy restricts this conversation."
        ));
    }
    if let Some(tok) = access_token {
        let diag = diagnose_access_token_scopes(tok);
        if let Some(first) = diag.warnings.first() {
            return Some(format!("{INSUFFICIENT_PERMISSIONS_PREFIX} {first}"));
        }
    }
    Some(format!(
        "{INSUFFICIENT_PERMISSIONS_PREFIX} current token lacks message read scopes (`Chat.Read` / `ChannelMessage.Read.All`) or access to this conversation is restricted."
    ))
}

pub(super) fn m365_to_stored_tokens(
    tok: M365Tokens,
    auth_mode: &str,
    previous: Option<&StoredTokens>,
) -> StoredTokens {
    let claims = decode_jwt_claims_unverified(&tok.access_token).unwrap_or_default();
    StoredTokens {
        access_token: tok.access_token,
        refresh_token: tok
            .refresh_token
            .or_else(|| previous.and_then(|p| p.refresh_token.clone())),
        expires_at: tok.expires_at_unix,
        client_id: tok.client_id,
        tenant_id: tok.tenant_id,
        user_id: previous
            .and_then(|p| p.user_id.clone())
            .or(claims.oid)
            .or(claims.sub),
        user_display_name: previous
            .and_then(|p| p.user_display_name.clone())
            .or(claims.name),
        user_email: previous
            .and_then(|p| p.user_email.clone())
            .or(claims.upn)
            .or(claims.preferred_username)
            .or(claims.email)
            .or(tok.account_hint),
        auth_mode: auth_mode.to_string(),
    }
}

pub(super) fn resolved_external_to_stored(
    ext: ResolvedExternalToken,
    config: &AppConfig,
) -> StoredTokens {
    let auth_mode = match ext.source {
        ExternalTokenSource::Env => "env_token",
        ExternalTokenSource::TokenFile(_) => "token_file",
        ExternalTokenSource::RefreshCmd => "refresh_cmd",
    };
    let claims = decode_jwt_claims_unverified(&ext.access_token).unwrap_or_default();
    let mut tok = stored_tokens_from_jwt_with_claims(
        ext.access_token,
        claims,
        ext.refresh_token,
        ext.expires_at_unix,
        &config.client_id,
        &config.tenant_id,
        auth_mode,
    );
    if let Some(cid) = ext.client_id {
        tok.client_id = cid;
    }
    if let Some(tid) = ext.tenant_id {
        tok.tenant_id = tid;
    }
    tok
}

fn stored_tokens_from_jwt_with_claims(
    token: String,
    claims: JwtClaims,
    refresh_token: Option<String>,
    expires_at_override: Option<i64>,
    fallback_client_id: &str,
    fallback_tenant_id: &str,
    auth_mode: &str,
) -> StoredTokens {
    let expires_at = expires_at_override
        .or(claims.exp)
        .unwrap_or_else(|| chrono::Utc::now().timestamp() + 3600);
    StoredTokens {
        access_token: token,
        refresh_token,
        expires_at,
        client_id: claims
            .appid
            .unwrap_or_else(|| fallback_client_id.to_string()),
        tenant_id: claims.tid.unwrap_or_else(|| fallback_tenant_id.to_string()),
        user_id: claims.oid.or(claims.sub),
        user_display_name: claims.name,
        user_email: claims.upn.or(claims.preferred_username).or(claims.email),
        auth_mode: auth_mode.to_string(),
    }
}

pub(super) fn stored_tokens_from_jwt(
    raw_token: &str,
    refresh_token: Option<String>,
    expires_at_override: Option<i64>,
    fallback_client_id: &str,
    fallback_tenant_id: &str,
    auth_mode: &str,
) -> StoredTokens {
    let token = strip_bearer_prefix(raw_token).to_string();
    let claims = decode_jwt_claims_unverified(&token).unwrap_or_default();
    stored_tokens_from_jwt_with_claims(
        token,
        claims,
        refresh_token,
        expires_at_override,
        fallback_client_id,
        fallback_tenant_id,
        auth_mode,
    )
}

/// Reads an external access token (raw JWT or JSON from `tc-auth` / Azure CLI / `StoredTokens`)
/// from `path`, normalizing BOM, optional `Bearer ` prefix, and JWT claims.
pub fn read_external_token_file(path: &Path, config: &AppConfig) -> Result<StoredTokens> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read external token file: {}", path.display()))?;
    if raw.trim_start_matches('\u{feff}').trim().is_empty() {
        bail!("Token file is empty: {}", path.display());
    }
    let resolved =
        parse_external_token_payload(&raw, ExternalTokenSource::TokenFile(path.to_path_buf()))?;
    let mut tok = resolved_external_to_stored(resolved, config);
    // Preserve optional Teams-specific JSON fields (user_id / user_display_name / user_email) when absent from JWT.
    if raw
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('{')
    {
        if let Ok(val) =
            serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}'))
        {
            let pick = |keys: &[&str]| {
                keys.iter().find_map(|k| {
                    val.get(*k)
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
            };
            if tok.user_id.is_none() {
                tok.user_id = pick(&["user_id", "userId"]);
            }
            if tok.user_display_name.is_none() {
                tok.user_display_name = pick(&["user_display_name", "userDisplayName"]);
            }
            if tok.user_email.is_none() {
                tok.user_email = pick(&["user_email", "userEmail"]);
            }
        }
    }
    Ok(tok)
}

pub(super) fn format_local_exp(ts: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => ts.to_string(),
    }
}
