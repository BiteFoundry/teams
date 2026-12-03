//! Core HTTP transport, resilience (401 refresh-retry, 429/503 Retry-After backoff),
//! `$batch` execution, and shared Graph `chatMessage` wire normalization.

mod batch;
mod normalize;
mod transport;
mod wire;

#[cfg(test)]
mod tests;

use std::{
    sync::{atomic::AtomicBool, Arc, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result};

use crate::{auth::AuthManager, config::AppConfig, models::UserProfile};

pub use self::batch::{BatchSubRequest, BatchSubResponse};
pub(crate) use self::normalize::{
    compare_rfc3339_gt, is_pure_system_noise, normalize_chat_message,
    sort_messages_chronologically, truncate_to_newest,
};
pub use self::transport::GRAPH_API_ERROR_PREFIX;
pub(crate) use self::transport::{
    extract_graph_http_status, should_send_bearer, GraphDeltaPage, GraphListPage,
};
pub(crate) use self::wire::{GraphChatMessage, GraphIdentitySet, GraphItemBody, GraphUser};

#[derive(Clone)]
pub struct GraphClient {
    auth: AuthManager,
    pub(super) config: AppConfig,
    http: reqwest::Client,
    my_user_id: Option<String>,
    cached_my_user_id: Arc<OnceLock<String>>,
    pub(super) chats_orderby_unsupported: Arc<AtomicBool>,
    pub(super) users_filter_unsupported: Arc<AtomicBool>,
    organization_id: Arc<tokio::sync::OnceCell<String>>,
    resolve_user_mutex: Arc<tokio::sync::Mutex<()>>,
}

impl GraphClient {
    pub fn new(config: AppConfig, auth: AuthManager) -> Result<Self> {
        let http = crate::http::client_builder()?
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .tcp_nodelay(true)
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            auth,
            config,
            http,
            my_user_id: None,
            cached_my_user_id: Arc::new(OnceLock::new()),
            chats_orderby_unsupported: Arc::new(AtomicBool::new(false)),
            users_filter_unsupported: Arc::new(AtomicBool::new(false)),
            organization_id: Arc::default(),
            resolve_user_mutex: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn with_my_user_id(mut self, user_id: impl Into<String>) -> Self {
        let uid = user_id.into();
        let lock = OnceLock::new();
        let _ = lock.set(uid.clone());
        self.cached_my_user_id = Arc::new(lock);
        self.my_user_id = Some(uid);
        self
    }

    pub fn my_user_id(&self) -> Option<&str> {
        self.my_user_id
            .as_deref()
            .or_else(|| self.cached_my_user_id.get().map(String::as_str))
    }

    pub fn auth(&self) -> &AuthManager {
        &self.auth
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn resolve_url(&self, path_or_url: &str) -> String {
        if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            return path_or_url.to_string();
        }
        format!(
            "{}/{}",
            self.config.graph_base_url.trim_end_matches('/'),
            path_or_url.trim_start_matches('/')
        )
    }

    async fn resolve_my_user_id_inner(&self) -> Result<String> {
        if let Some(id) = self.my_user_id.as_deref().filter(|s| !s.trim().is_empty()) {
            return Ok(id.to_string());
        }
        if let Some(id) = self
            .cached_my_user_id
            .get()
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(id.to_string());
        }
        let _guard = self.resolve_user_mutex.lock().await;
        if let Some(id) = self
            .cached_my_user_id
            .get()
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(id.to_string());
        }
        if let Some(tok) = self.auth.current_tokens().await {
            if let Some(id) = tok.user_id.filter(|s| !s.trim().is_empty()) {
                let _ = self.cached_my_user_id.set(id.clone());
                return Ok(id);
            }
        }
        let me = self
            .get_me()
            .await
            .context("Failed to determine current user ID (/me).")?;
        if !me.id.trim().is_empty() {
            let _ = self.cached_my_user_id.set(me.id.clone());
        }
        let _ = self
            .auth
            .update_identity(
                me.id.clone(),
                me.display_name.clone(),
                me.mail.clone().or(me.user_principal_name.clone()),
            )
            .await;
        Ok(me.id)
    }

    /// Resolves current user's Entra object ID using cached field, shared OnceLock, stored tokens, or `/me`.
    pub(crate) async fn resolve_my_user_id(&self) -> Option<String> {
        self.resolve_my_user_id_inner().await.ok()
    }

    pub(crate) async fn require_my_user_id(&self) -> Result<String> {
        self.resolve_my_user_id_inner().await
    }

    pub(crate) async fn tenant_guid(&self) -> Result<String> {
        fn guid(value: &str) -> Option<String> {
            uuid::Uuid::parse_str(value)
                .ok()
                .map(|id| id.hyphenated().to_string())
        }
        if let Some(token) = self.auth.current_tokens().await {
            let claim = bitefoundry_auth::decode_jwt_claims_unverified(&token.access_token)
                .and_then(|claims| claims.tid);
            if let Some(id) = claim
                .as_deref()
                .and_then(guid)
                .or_else(|| guid(&token.tenant_id))
            {
                return Ok(id);
            }
        }
        if let Some(id) = guid(&self.config.tenant_id) {
            return Ok(id);
        }
        self.organization_id
            .get_or_try_init(|| async {
                #[derive(serde::Deserialize)]
                struct Organization {
                    id: String,
                }
                let page: GraphListPage<Organization> =
                    self.get_json("/organization?$select=id").await?;
                page.value
                    .first()
                    .and_then(|org| guid(&org.id))
                    .context("Graph returned no organization GUID")
            })
            .await
            .cloned()
    }

    pub async fn get_me(&self) -> Result<UserProfile> {
        let user: GraphUser = self
            .get_json("/me?$select=id,displayName,mail,userPrincipalName")
            .await?;
        if !user.id.trim().is_empty() {
            let _ = self.cached_my_user_id.set(user.id.clone());
        }
        Ok(user.into())
    }
}
