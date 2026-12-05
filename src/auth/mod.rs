//! OAuth 2.0 authentication (PKCE loopback, Device Code Flow, Client Credentials, external
//! token brokers) and OS keyring / `0600` file fallback backed by `bitefoundry-auth`.

#[cfg(test)]
use std::path::PathBuf;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::{anyhow, bail, Result};
#[cfg(test)]
use bitefoundry_auth::decode_jwt_claims_unverified;
use bitefoundry_auth::{
    strip_bearer_prefix, ExternalTokenBroker, ExternalTokenSource, M365AuthManager,
    M365LoginOptions, M365Tokens, MemoryTokenStore,
};
use tokio::sync::RwLock;

use crate::config::AppConfig;

#[cfg(test)]
mod tests;
mod tokens;

pub use bitefoundry_auth::{compute_pkce_s256, INSUFFICIENT_PERMISSIONS_PREFIX};
pub use tokens::{
    delete_stored_tokens, diagnose_access_token_scopes, explain_graph_permission_error,
    load_stored_tokens, m365_app_spec, read_external_token_file, save_stored_tokens, StoredTokens,
    TokenScopeDiagnostics,
};

use tokens::{
    build_external_broker, build_m365_manager, env_client_secret, format_local_exp,
    m365_to_stored_tokens, resolved_external_to_stored, should_skip_keyring_on_init,
    stored_tokens_from_jwt,
};
#[cfg(test)]
pub(crate) use tokens::{delete_tokens_at_path, load_tokens_from_path, save_tokens_to_path};
#[cfg(test)]
use tokens::{env_access_token_from_str, keyring_account_for, KEYRING_DEFAULT_ACCOUNT};

pub(crate) fn has_env_client_secret() -> bool {
    env_client_secret().is_some()
}

const LOGIN_CALLBACK_TIMEOUT_SECS: u64 = 300;

/// Emits the approaching-expiry warning for static external tokens at most once per process.
static EXPIRY_SOON_WARNED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Default)]
pub struct LoginOptions {
    pub client_id: Option<String>,
    pub tenant_id: Option<String>,
    pub device_code: bool,
    pub client_secret: Option<String>,
    pub access_token: Option<String>,
    pub port: Option<u16>,
}

#[derive(Clone)]
pub struct AuthManager {
    config: AppConfig,
    m365: M365AuthManager,
    external: ExternalTokenBroker,
    tokens: Arc<RwLock<Option<StoredTokens>>>,
    refresh_mutex: Arc<tokio::sync::Mutex<()>>,
    /// Set by `login`: saved credentials belong to the account being replaced and must never
    /// stand in for a candidate that Graph rejected.
    staged_login: Arc<AtomicBool>,
    #[cfg(test)]
    token_path_override: Option<PathBuf>,
}

impl AuthManager {
    pub fn new(config: AppConfig) -> Result<Self> {
        let external = build_external_broker(&config);
        let loaded = if should_skip_keyring_on_init(&config) {
            None
        } else {
            load_stored_tokens()?
        };
        let m365 = build_m365_manager(&config, external.clone())?;
        Ok(Self {
            config,
            m365,
            external,
            tokens: Arc::new(RwLock::new(loaded)),
            refresh_mutex: Arc::new(tokio::sync::Mutex::new(())),
            staged_login: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            token_path_override: None,
        })
    }

    pub fn from_tokens(config: AppConfig, tokens: StoredTokens) -> Self {
        let external = build_external_broker(&config);
        let m365 = build_m365_manager(&config, external.clone()).unwrap_or_else(|_| {
            M365AuthManager::with_store(
                m365_app_spec(&config),
                Arc::new(MemoryTokenStore::<M365Tokens>::new()),
            )
            .expect("default M365AuthManager initialization")
        });
        Self {
            config,
            m365,
            external,
            tokens: Arc::new(RwLock::new(Some(tokens))),
            refresh_mutex: Arc::new(tokio::sync::Mutex::new(())),
            staged_login: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            token_path_override: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_token_path(mut self, path: PathBuf) -> Self {
        self.token_path_override = Some(path);
        self
    }

    fn persist_tokens(&self, tokens: &StoredTokens) -> Result<()> {
        #[cfg(test)]
        if let Some(ref path) = self.token_path_override {
            return save_tokens_to_path(tokens, path);
        }
        save_stored_tokens(tokens)
    }

    fn load_from_configured_source(&self) -> Result<Option<StoredTokens>> {
        if self.staged_login.load(Ordering::Relaxed) {
            return Ok(None);
        }
        #[cfg(test)]
        if let Some(ref path) = self.token_path_override {
            return load_tokens_from_path(path);
        }
        load_stored_tokens()
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    fn has_refresh_cmd(&self) -> bool {
        self.external.has_refresh_cmd()
    }

    fn external_refresh_skew_secs(&self) -> i64 {
        (self.config.token_refresh_mins.min(1440) * 60) as i64
    }

    fn cached_env_access_token(&self) -> Option<StoredTokens> {
        self.external
            .load_env_token()
            .map(|tok| resolved_external_to_stored(tok, &self.config))
    }

    fn cached_external_token_file(&self, path: &Path) -> Result<StoredTokens> {
        let resolved = self.external.load_token_file(path)?;
        Ok(resolved_external_to_stored(resolved, &self.config))
    }

    async fn resolve_current_tokens_raw(&self) -> Option<StoredTokens> {
        let mem_tok = self.tokens.read().await.clone();
        let env_tok = self.cached_env_access_token();
        let file_tok = self
            .config
            .resolved_token_file()
            .and_then(|path| self.cached_external_token_file(&path).ok());

        if let Some(ref mem) = mem_tok {
            if mem.auth_mode == "refresh_cmd" {
                let newer_than_env = match env_tok.as_ref() {
                    None => true,
                    Some(env) => {
                        mem.expires_at > env.expires_at
                            || (mem.expires_at == env.expires_at
                                && mem.access_token != env.access_token)
                    }
                };
                let newer_than_file = match file_tok.as_ref() {
                    None => true,
                    Some(file) => {
                        mem.expires_at > file.expires_at
                            || (mem.expires_at == file.expires_at
                                && mem.access_token != file.access_token)
                    }
                };
                if newer_than_env && newer_than_file {
                    return Some(mem.clone());
                }
            }
        }

        if let Some(env) = env_tok {
            return Some(env);
        }
        if let Some(file) = file_tok {
            return Some(file);
        }
        mem_tok
    }

    pub async fn current_tokens(&self) -> Option<StoredTokens> {
        if let Some(tok) = self.resolve_current_tokens_raw().await {
            return Some(tok);
        }
        if self.has_refresh_cmd() {
            return self.run_external_refresh_cmd(None, true).await.ok();
        }
        None
    }

    /// Returns a valid Bearer access token, hot-reloading external `credentials.json` / `token_file`
    /// updates, running `TEAMS_TOKEN_REFRESH_CMD`, or refreshing via OAuth `refresh_token` automatically.
    pub async fn valid_access_token(&self) -> Result<String> {
        let has_refresh_cmd = self.has_refresh_cmd();

        if let Some(tok) = self.resolve_current_tokens_raw().await {
            let is_external = matches!(
                tok.auth_mode.as_str(),
                "env_token" | "token_file" | "refresh_cmd"
            );
            if is_external {
                if has_refresh_cmd {
                    let skew_secs = self.external_refresh_skew_secs();
                    if !tok.is_expired_soon(skew_secs) {
                        return Ok(tok.access_token);
                    }
                    let refreshed = self.run_external_refresh_cmd(Some(&tok), true).await?;
                    return Ok(refreshed.access_token);
                }

                if tok.is_expired_soon(0) {
                    bail!(
                        "Token expired (exp: {}, auth_mode={}) — refresh your token and retry. (Auto-refresh supported via TEAMS_TOKEN_FILE + TEAMS_TOKEN_REFRESH_CMD)",
                        format_local_exp(tok.expires_at),
                        tok.auth_mode
                    );
                }
                if tok.is_expired_soon(300) && !EXPIRY_SOON_WARNED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "Warning: token expiring soon (exp: {}) — refresh recommended.",
                        format_local_exp(tok.expires_at)
                    );
                }
                return Ok(tok.access_token);
            }

            if !tok.is_expired_soon(90) {
                return Ok(tok.access_token);
            }
            if has_refresh_cmd {
                let refreshed = self.run_external_refresh_cmd(Some(&tok), true).await?;
                return Ok(refreshed.access_token);
            }
            if let Some(reloaded) = self
                .try_hot_reload_from_disk(&tok.access_token, tok.expires_at)
                .await
            {
                if !reloaded.is_expired_soon(30) {
                    return Ok(reloaded.access_token);
                }
            }
            if self.can_refresh_token(&tok) {
                let refreshed = self.refresh_oauth_serialized(None, Some(90)).await?;
                return Ok(refreshed.access_token);
            }
            return Ok(tok.access_token);
        }

        if has_refresh_cmd {
            let refreshed = self.run_external_refresh_cmd(None, true).await?;
            return Ok(refreshed.access_token);
        }

        if let Some(token_path) = self.config.resolved_token_file() {
            let tok = self.cached_external_token_file(&token_path)?;
            if tok.is_expired_soon(0) {
                bail!(
                    "Token expired (exp: {}, auth_mode={}) — refresh your token and retry. (Auto-refresh supported via TEAMS_TOKEN_FILE + TEAMS_TOKEN_REFRESH_CMD)",
                    format_local_exp(tok.expires_at),
                    tok.auth_mode
                );
            }
            return Ok(tok.access_token);
        }

        if let Ok(Some(reloaded)) = self.load_from_configured_source() {
            *self.tokens.write().await = Some(reloaded.clone());
            return Ok(reloaded.access_token);
        }
        bail!("Not logged in. Run 'teams login' first.")
    }

    async fn try_hot_reload_from_disk(
        &self,
        current_access_token: &str,
        current_expires_at: i64,
    ) -> Option<StoredTokens> {
        let disk_tok = self.load_from_configured_source().ok().flatten()?;
        if disk_tok.access_token != current_access_token
            && disk_tok.expires_at >= current_expires_at
        {
            *self.tokens.write().await = Some(disk_tok.clone());
            return Some(disk_tok);
        }
        None
    }

    /// Returns whether stored tokens can currently be refreshed (`token_refresh_cmd`, refresh token, or client secret).
    pub async fn is_refreshable(&self) -> bool {
        if self.has_refresh_cmd() {
            return true;
        }
        if self.cached_env_access_token().is_some() || self.config.resolved_token_file().is_some() {
            return false;
        }
        let guard = self.tokens.read().await;
        guard
            .as_ref()
            .map(|tok| self.can_refresh_token(tok))
            .unwrap_or(false)
    }

    fn can_refresh_token(&self, tok: &StoredTokens) -> bool {
        if tok
            .refresh_token
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        tok.auth_mode == "client_credentials" && env_client_secret().is_some()
    }

    pub async fn login(&self, opts: &LoginOptions) -> Result<StoredTokens> {
        let client_id = opts
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.config.client_id)
            .to_string();
        let tenant_id = opts
            .tenant_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.config.tenant_id)
            .to_string();

        // 1. Direct Access Token
        if let Some(raw_token) = opts
            .access_token
            .as_deref()
            .map(strip_bearer_prefix)
            .filter(|s| !s.is_empty())
        {
            let mut stored = stored_tokens_from_jwt(
                raw_token,
                None,
                None,
                &client_id,
                &tenant_id,
                "access_token",
            );
            if opts
                .client_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some()
            {
                stored.client_id = client_id;
            }
            if opts
                .tenant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some()
            {
                stored.tenant_id = tenant_id;
            }
            return self.stage_tokens(stored).await;
        }

        // 2. Client Credentials
        if let Some(secret) = opts
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let m365_tok = self
                .m365
                .login_client_credentials(Some(&client_id), Some(&tenant_id), secret)
                .await?;
            let stored = m365_to_stored_tokens(m365_tok, "client_credentials", None);
            return self.stage_tokens(stored).await;
        }

        if !opts.device_code {
            if let Some(secret) = env_client_secret() {
                let m365_tok = self
                    .m365
                    .login_client_credentials(Some(&client_id), Some(&tenant_id), &secret)
                    .await?;
                let stored = m365_to_stored_tokens(m365_tok, "client_credentials", None);
                return self.stage_tokens(stored).await;
            }
        }

        let m365_opts = M365LoginOptions {
            client_id: Some(client_id),
            tenant_id: Some(tenant_id),
            scopes: Some(self.config.effective_scopes()),
            loopback_port: opts.port,
            callback_timeout: Some(Duration::from_secs(LOGIN_CALLBACK_TIMEOUT_SECS)),
        };

        // 3. Device Code Flow
        if opts.device_code {
            let m365_tok = self
                .m365
                .login_device_code(&m365_opts, |prompt| {
                    eprintln!("\n[Microsoft Teams Login - Device Code]");
                    eprintln!("Open the following URL in your browser and enter the code:");
                    eprintln!("  URL : {}", prompt.verification_uri);
                    eprintln!("  Code: {}", prompt.user_code);
                    if let Some(msg) = prompt.message.as_deref().filter(|s| !s.trim().is_empty()) {
                        eprintln!("  {}", msg.trim());
                    }
                    eprintln!();
                })
                .await?;
            let stored = m365_to_stored_tokens(m365_tok, "device_code", None);
            return self.stage_tokens(stored).await;
        }

        // 4. Interactive Browser Flow (Authorization Code + PKCE)
        let m365_tok = self.m365.login_pkce_loopback(&m365_opts).await?;
        let stored = m365_to_stored_tokens(m365_tok, "pkce", None);
        self.stage_tokens(stored).await
    }

    pub async fn refresh_now(&self) -> Result<StoredTokens> {
        if self.has_refresh_cmd() {
            let current = self.resolve_current_tokens_raw().await;
            return self.run_external_refresh_cmd(current.as_ref(), true).await;
        }
        if self.cached_env_access_token().is_some() {
            bail!("TEAMS_ACCESS_TOKEN environment variable token cannot be auto-refreshed (TEAMS_TOKEN_REFRESH_CMD is not set).");
        }
        if let Some(path) = self.config.resolved_token_file() {
            return self.cached_external_token_file(&path);
        }
        self.refresh_oauth_serialized(None, None).await
    }

    /// Refreshes or hot-reloads the token only if it still matches `failed_access_token` (prevents thundering herd on 401).
    pub(crate) async fn refresh_for_failed_token(
        &self,
        failed_access_token: &str,
    ) -> Result<StoredTokens> {
        if self.has_refresh_cmd() {
            let current = self.resolve_current_tokens_raw().await;
            if let Some(ref cur) = current {
                if cur.access_token != failed_access_token && !cur.is_expired_soon(30) {
                    return Ok(cur.clone());
                }
            }
            let refreshed = self
                .run_external_refresh_cmd(current.as_ref(), false)
                .await?;
            if refreshed.access_token == failed_access_token {
                bail!("External token refresh returned the same rejected token.");
            }
            return Ok(refreshed);
        }
        if self.cached_env_access_token().is_some() {
            bail!("TEAMS_ACCESS_TOKEN environment variable token cannot be auto-refreshed.");
        }
        if let Some(path) = self.config.resolved_token_file() {
            if let Ok(disk_tok) = self.cached_external_token_file(&path) {
                if disk_tok.access_token != failed_access_token && !disk_tok.is_expired_soon(0) {
                    return Ok(disk_tok);
                }
            }
            bail!("External token file is expired or was rejected. Refresh your token or set TEAMS_TOKEN_REFRESH_CMD.");
        }
        self.refresh_oauth_serialized(Some(failed_access_token), None)
            .await
    }

    async fn run_external_refresh_cmd(
        &self,
        current: Option<&StoredTokens>,
        allow_cooldown: bool,
    ) -> Result<StoredTokens> {
        let cur_ext = current.map(StoredTokens::to_resolved_external);
        let refreshed = self
            .external
            .refresh_via_command(cur_ext.as_ref(), allow_cooldown)
            .await
            .map_err(|err| {
                let exp_str = current
                    .map(|c| format_local_exp(c.expires_at))
                    .unwrap_or_else(|| "none".to_string());
                anyhow!("External token refresh failed (exp: {exp_str}): {err}")
            })?;

        let is_stdout_refresh = matches!(refreshed.source, ExternalTokenSource::RefreshCmd);
        let stored = resolved_external_to_stored(refreshed, &self.config);
        if is_stdout_refresh {
            *self.tokens.write().await = Some(stored.clone());
        }
        Ok(stored)
    }

    /// Serializes OAuth refreshes via `refresh_mutex` and delegates HTTP token exchange to `bitefoundry-auth`.
    async fn refresh_oauth_serialized(
        &self,
        expected_failed_token: Option<&str>,
        min_valid_skew_secs: Option<i64>,
    ) -> Result<StoredTokens> {
        let _refresh_guard = self.refresh_mutex.lock().await;

        let current_opt = self.tokens.read().await.clone();
        if let Some(failed_tok) = expected_failed_token {
            if let Some(ref cur) = current_opt {
                if cur.access_token != failed_tok && !cur.is_expired_soon(30) {
                    return Ok(cur.clone());
                }
            }
            if let Ok(Some(disk_tok)) = self.load_from_configured_source() {
                if disk_tok.access_token != failed_tok && !disk_tok.is_expired_soon(10) {
                    *self.tokens.write().await = Some(disk_tok.clone());
                    return Ok(disk_tok);
                }
            }
        } else if let Some(skew_secs) = min_valid_skew_secs {
            if let Some(ref cur) = current_opt {
                if !cur.is_expired_soon(skew_secs) {
                    return Ok(cur.clone());
                }
            }
        }

        let current = current_opt
            .ok_or_else(|| anyhow!("No stored token found. Run 'teams login' first."))?;

        let m365_updated = if current
            .refresh_token
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            self.m365.store_tokens(current.to_m365()).await?;
            self.m365
                .refresh_tokens(Some(&self.config.effective_scopes()))
                .await?
        } else if current.auth_mode == "client_credentials" {
            let secret = env_client_secret().ok_or_else(|| {
                anyhow!("TEAMS_CLIENT_SECRET environment variable is required to refresh client_credentials token.")
            })?;
            self.m365
                .login_client_credentials(
                    Some(&current.client_id),
                    Some(&current.tenant_id),
                    &secret,
                )
                .await?
        } else {
            bail!("Cannot refresh token (no refresh_token). Run 'teams login' again.");
        };

        let updated = m365_to_stored_tokens(m365_updated, &current.auth_mode, Some(&current));
        let mut guard = self.tokens.write().await;
        self.persist_tokens(&updated)?;
        *guard = Some(updated.clone());
        Ok(updated)
    }

    /// Holds a fresh login in memory only: `teams login` persists it through
    /// `update_identity` once `/me` accepts it, so a failed sign-in keeps the old credentials.
    async fn stage_tokens(&self, tokens: StoredTokens) -> Result<StoredTokens> {
        self.staged_login.store(true, Ordering::Relaxed);
        *self.tokens.write().await = Some(tokens.clone());
        Ok(tokens)
    }

    pub async fn update_identity(
        &self,
        user_id: String,
        display_name: String,
        email: Option<String>,
    ) -> Result<()> {
        let mut guard = self.tokens.write().await;
        if let Some(ref mut tok) = *guard {
            tok.user_id = Some(user_id);
            tok.user_display_name = Some(display_name);
            tok.user_email = email;
            if !matches!(
                tok.auth_mode.as_str(),
                "env_token" | "token_file" | "refresh_cmd"
            ) {
                self.persist_tokens(tok)?;
            }
        }
        Ok(())
    }

    pub async fn logout(&self) -> Result<()> {
        let mut guard = self.tokens.write().await;
        *guard = None;
        delete_stored_tokens()
    }
}
