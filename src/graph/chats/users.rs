use std::collections::HashSet;

use anyhow::{bail, Context, Result};

use super::mapping::{
    map_graph_chat, map_graph_chat_detailed, ChatsListResult, GraphChat, GraphConversationMember,
};
use crate::{
    graph::client::{
        extract_graph_http_status, GraphClient, GraphListPage, GraphUser, GRAPH_API_ERROR_PREFIX,
    },
    models::{ConversationSummary, MemberInfo, UserProfile},
};

impl GraphClient {
    pub async fn search_users(&self, query: &str, limit: usize) -> Result<Vec<UserProfile>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let q = query.trim();
        if q.is_empty() {
            let page: GraphListPage<GraphUser> = self
                .get_json(&format!(
                    "/users?$top={limit}&$select=id,displayName,mail,userPrincipalName"
                ))
                .await?;
            return Ok(page.value.into_iter().map(Into::into).collect());
        }

        if !self
            .users_filter_unsupported
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let escaped = q.replace('\'', "''");
            let filter =
                format!("startswith(displayName,'{escaped}') or startswith(mail,'{escaped}')");
            let path = format!(
                "/users?$filter={}&$top={limit}&$select=id,displayName,mail,userPrincipalName",
                urlencoding::encode(&filter)
            );
            match self.get_json::<GraphListPage<GraphUser>>(&path).await {
                Ok(page) => return Ok(page.value.into_iter().map(Into::into).collect()),
                Err(err) if is_users_filter_unsupported(&err) => {
                    self.users_filter_unsupported
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Err(err) => return Err(err),
            }
        }

        // Fallback when `$filter` is unsupported or restricted in the tenant
        let q_lower = q.to_lowercase();
        let fetch_top = limit.max(100);
        let page: GraphListPage<GraphUser> = self
            .get_json(&format!(
                "/users?$top={fetch_top}&$select=id,displayName,mail,userPrincipalName"
            ))
            .await?;
        let mut matches: Vec<UserProfile> = page
            .value
            .into_iter()
            .map(UserProfile::from)
            .filter(|u| {
                u.display_name.to_lowercase().contains(&q_lower)
                    || u.mail
                        .as_deref()
                        .map(|m| m.to_lowercase().contains(&q_lower))
                        .unwrap_or(false)
                    || u.user_principal_name
                        .as_deref()
                        .map(|p| p.to_lowercase().contains(&q_lower))
                        .unwrap_or(false)
            })
            .collect();
        matches.truncate(limit);
        Ok(matches)
    }

    /// Fetches a single page of `/me/chats` (preferring `$orderby=lastMessagePreview/createdDateTime desc`
    /// with transparent fallback when `$orderby` is unsupported) and returns `(chats, next_link)`.
    pub async fn list_chats_page(
        &self,
        top: usize,
        next_link: Option<&str>,
    ) -> Result<(Vec<ConversationSummary>, Option<String>)> {
        let res = self.list_chats_page_detailed(top, next_link).await?;
        Ok((res.chats, res.next_link))
    }

    pub(crate) async fn list_chats_page_detailed(
        &self,
        top: usize,
        next_link: Option<&str>,
    ) -> Result<ChatsListResult> {
        let my_id = self.resolve_my_user_id().await;
        let page: GraphListPage<GraphChat> = match next_link
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(url) => self.get_json(url).await?,
            None => {
                let page_top = top.clamp(1, 50);
                let fallback_url =
                    format!("/me/chats?$expand=members,lastMessagePreview&$top={page_top}");
                if self
                    .chats_orderby_unsupported
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    self.get_json(&fallback_url).await?
                } else {
                    let ordered_url = format!(
                        "/me/chats?$expand=members,lastMessagePreview&$orderby=lastMessagePreview/createdDateTime%20desc&$top={page_top}"
                    );
                    match self.get_json(&ordered_url).await {
                        Ok(p) => p,
                        Err(err) if is_chats_orderby_unsupported(&err) => {
                            self.chats_orderby_unsupported
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                            self.get_json(&fallback_url).await?
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
        };

        let mut chats = Vec::with_capacity(page.value.len());
        let mut explicit_null_topic_keys = HashSet::new();
        for chat in page.value {
            let (summary, topic_present) = map_graph_chat_detailed(chat, my_id.as_deref());
            if topic_present && summary.topic.is_none() {
                explicit_null_topic_keys.insert(summary.conv_key.clone());
            }
            chats.push(summary);
        }
        let next = page
            .next_link
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let eof = next.is_none();
        Ok(ChatsListResult {
            chats,
            next_link: next,
            eof,
            explicit_null_topic_keys,
        })
    }

    pub async fn list_chats(&self, limit: usize) -> Result<Vec<ConversationSummary>> {
        Ok(self.list_chats_with_cursor(limit).await?.chats)
    }

    pub(crate) async fn list_chats_with_cursor(&self, limit: usize) -> Result<ChatsListResult> {
        if limit == 0 {
            return Ok(ChatsListResult::default());
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut explicit_null_topic_keys = HashSet::new();
        let mut next_link: Option<String> = None;
        let mut truncated_page = false;

        loop {
            let remaining = limit.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            // Later pages inherit the first page's `$top` through the nextLink, so a page can
            // hold more rows than `remaining`. Remember the link that fetched it.
            let page_link_used = next_link.clone();
            let page = self
                .list_chats_page_detailed(remaining.min(50), next_link.as_deref())
                .await?;
            for chat in page.chats {
                if seen.insert(chat.conv_key.clone()) {
                    if out.len() >= limit {
                        truncated_page = true;
                        break;
                    }
                    if page.explicit_null_topic_keys.contains(&chat.conv_key) {
                        explicit_null_topic_keys.insert(chat.conv_key.clone());
                    }
                    out.push(chat);
                }
            }
            if truncated_page {
                // Rows of this page were left out: hand back the link to this same page, not
                // to the next one, so a caller following the cursor re-reads it instead of
                // skipping the rest (already-seen rows de-duplicate by `conv_key`). `None`
                // here (the first page over-returned) means "start over", never EOF.
                next_link = page_link_used;
                break;
            }
            next_link = page.next_link;
            if out.len() >= limit || next_link.is_none() {
                break;
            }
        }

        out.truncate(limit);
        let eof = next_link.is_none() && !truncated_page;
        Ok(ChatsListResult {
            chats: out,
            next_link,
            eof,
            explicit_null_topic_keys,
        })
    }

    /// Creates a `oneOnOne` (1 peer user ID/email) or `group` (2+ peers, optional topic) chat.
    pub async fn create_chat(
        &self,
        member_ids_or_emails: &[String],
        topic: Option<&str>,
    ) -> Result<ConversationSummary> {
        let peers: Vec<String> = member_ids_or_emails
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if peers.is_empty() {
            bail!("At least one recipient must be specified.");
        }

        let my_id = self.require_my_user_id().await?;
        let topic_clean = topic.map(str::trim).filter(|s| !s.is_empty());
        let is_one_on_one = peers.len() == 1 && topic_clean.is_none();
        let chat_type = if is_one_on_one { "oneOnOne" } else { "group" };

        let mut members_json = vec![serde_json::json!({
            "@odata.type": "#microsoft.graph.aadUserConversationMember",
            "roles": ["owner"],
            "user@odata.bind": user_bind_url(&my_id)
        })];

        for peer in &peers {
            if peer == &my_id && !is_one_on_one {
                continue;
            }
            members_json.push(serde_json::json!({
                "@odata.type": "#microsoft.graph.aadUserConversationMember",
                "roles": ["owner"],
                "user@odata.bind": user_bind_url(peer)
            }));
        }

        let mut body = serde_json::json!({
            "chatType": chat_type,
            "members": members_json,
        });
        if let (false, Some(t)) = (is_one_on_one, topic_clean) {
            body["topic"] = serde_json::Value::String(t.to_string());
        }

        let created: GraphChat = self.post_json("/chats", &body).await?;
        Ok(map_graph_chat(created, Some(&my_id)))
    }

    pub(crate) async fn update_group_chat_topic(
        &self,
        chat_id: &str,
        topic: &str,
    ) -> Result<ConversationSummary> {
        let path = format!("/chats/{}", urlencoding::encode(chat_id));
        let current: GraphChat = self.get_json(&path).await?;
        if current.id != chat_id || current.chat_type.as_deref() != Some("group") {
            bail!("Chat topic changes require an existing group chat.");
        }

        let payload = serde_json::json!({ "topic": topic });
        let updated: GraphChat = self
            .patch_json_with_headers(&path, &payload, &[])
            .await?
            .json()
            .await
            .context("Graph accepted the topic update, but its response could not be read")?;
        if updated.id != chat_id || updated.topic.as_ref().and_then(|o| o.as_deref()) != Some(topic)
        {
            bail!("Graph accepted the topic update, but its response did not confirm the requested chat ID and topic.");
        }
        Ok(map_graph_chat(updated, self.my_user_id()))
    }

    pub async fn list_chat_members(&self, chat_id: &str) -> Result<Vec<MemberInfo>> {
        let mut next_url = Some(format!("/chats/{}/members", urlencoding::encode(chat_id)));
        let mut members = Vec::new();
        while let Some(url) = next_url {
            let page: GraphListPage<GraphConversationMember> = self.get_json(&url).await?;
            members.extend(page.value.into_iter().map(MemberInfo::from));
            next_url = page.next_link;
        }
        Ok(members)
    }
}

fn is_chats_orderby_unsupported(err: &anyhow::Error) -> bool {
    let msg = err.to_string();
    let detail = msg
        .strip_prefix(GRAPH_API_ERROR_PREFIX)
        .and_then(|rest| rest.split_once("): ").map(|(_, d)| d))
        .unwrap_or(&msg);
    let lower = detail.to_ascii_lowercase();
    detail.contains("400")
        || lower.contains("bad request")
        || lower.contains("orderby")
        || detail.contains("501")
}

fn is_users_filter_unsupported(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    if matches!(extract_graph_http_status(&msg), Some(401 | 403)) {
        return false;
    }
    if matches!(extract_graph_http_status(&msg), Some(400 | 501)) {
        return true;
    }
    let lower = msg.to_ascii_lowercase();
    lower.contains("request_unsupportedquery")
        || lower.contains("unsupported")
        || lower.contains("not supported")
        || lower.contains("filter")
}

/// `user@odata.bind` URL for a chat member given as an object id or a UPN/email.
///
/// The key is an OData string literal inside a URL: a single quote is doubled (`'` → `''`)
/// and the characters that would end or re-shape the URL are percent-encoded, so
/// `o'brien@contoso.com` and guest UPNs (`user_ext.com#EXT#@tenant.onmicrosoft.com`) bind
/// correctly. GUIDs and ordinary addresses come out unchanged.
pub(crate) fn user_bind_url(id_or_upn: &str) -> String {
    let mut key = String::with_capacity(id_or_upn.len());
    for c in id_or_upn.chars() {
        match c {
            '\'' => key.push_str("''"),
            '%' => key.push_str("%25"),
            '#' => key.push_str("%23"),
            '?' => key.push_str("%3F"),
            '/' => key.push_str("%2F"),
            ' ' => key.push_str("%20"),
            other => key.push(other),
        }
    }
    format!("https://graph.microsoft.com/v1.0/users('{key}')")
}
