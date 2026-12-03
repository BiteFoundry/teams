use std::collections::HashSet;

use anyhow::Result;

use crate::{
    graph::client::{
        is_pure_system_noise, normalize_chat_message, sort_messages_chronologically,
        truncate_to_newest, BatchSubRequest, BatchSubResponse, GraphChatMessage, GraphClient,
        GraphListPage,
    },
    models::{ConversationTarget, MessageItem},
};

impl GraphClient {
    /// Fetches a single page of chat messages (oldest-first within the batch), automatically advancing
    /// up to 5 consecutive pages if a non-empty raw Graph page contains only system noise.
    pub async fn list_chat_messages_page(
        &self,
        chat_id: &str,
        top: usize,
        next_link: Option<&str>,
    ) -> Result<(Vec<MessageItem>, Option<String>)> {
        let my_id = self.resolve_my_user_id().await;
        let conv_key = ConversationTarget::Chat {
            chat_id: chat_id.to_string(),
        }
        .conv_key();

        let page_top = top.clamp(1, 50);
        let mut url = next_link
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "/chats/{}/messages?$top={page_top}",
                    urlencoding::encode(chat_id)
                )
            });

        let mut msgs = Vec::new();
        let mut current_next_link;
        let mut empty_noise_pages = 0usize;

        loop {
            let page: GraphListPage<GraphChatMessage> = self.get_json(&url).await?;
            let raw_non_empty = !page.value.is_empty();
            for raw in page.value {
                let normalized = normalize_chat_message(&conv_key, None, my_id.as_deref(), raw);
                if !is_pure_system_noise(&normalized) {
                    msgs.push(normalized);
                }
            }
            current_next_link = page
                .next_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            if msgs.is_empty() && raw_non_empty && empty_noise_pages < 5 {
                if let Some(next_url) = current_next_link.take() {
                    empty_noise_pages += 1;
                    url = next_url;
                    continue;
                }
            }
            break;
        }

        sort_messages_chronologically(&mut msgs);
        Ok((msgs, current_next_link))
    }

    pub async fn list_chat_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<MessageItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut next_link: Option<String> = None;

        loop {
            let (page_msgs, next) = self
                .list_chat_messages_page(chat_id, limit.min(50), next_link.as_deref())
                .await?;
            for msg in page_msgs {
                if seen_ids.insert(msg.msg_id.clone()) {
                    items.push(msg);
                }
            }
            if items.len() >= limit || next.is_none() {
                break;
            }
            next_link = next;
        }

        sort_messages_chronologically(&mut items);
        truncate_to_newest(&mut items, limit);
        Ok(items)
    }

    pub async fn mark_chat_read(&self, chat_id: &str) -> Result<()> {
        self.set_chat_read_state(chat_id, "markChatReadForUser", None)
            .await
    }

    pub async fn mark_chat_unread(
        &self,
        chat_id: &str,
        last_message_read_dt: Option<&str>,
    ) -> Result<()> {
        self.set_chat_read_state(chat_id, "markChatUnreadForUser", last_message_read_dt)
            .await
    }

    async fn set_chat_read_state(
        &self,
        chat_id: &str,
        action: &str,
        last_read: Option<&str>,
    ) -> Result<()> {
        let path = format!("/chats/{}/{action}", urlencoding::encode(chat_id));
        let mut body = serde_json::json!({
            "user": { "id": self.require_my_user_id().await?, "tenantId": self.tenant_guid().await? }
        });
        if let Some(timestamp) = last_read {
            body["lastMessageReadDateTime"] = timestamp.into();
        }
        self.post_json_empty(&path, &body).await
    }

    /// Fetches multiple chat message lists in a single `POST /$batch` call (chunked by 20).
    ///
    /// The messages are `None` for a chat whose sub-response is missing, not 2xx (throttled,
    /// forbidden, ...) or unparseable, so the caller can tell "no messages" from "not fetched".
    pub async fn batch_fetch_chat_messages(
        &self,
        chat_ids: &[String],
        limit_per_chat: usize,
    ) -> Result<Vec<(String, Option<Vec<MessageItem>>)>> {
        if chat_ids.is_empty() || limit_per_chat == 0 {
            return Ok(Vec::new());
        }
        let my_id = self.resolve_my_user_id().await;
        let top = limit_per_chat.min(50);

        let requests: Vec<BatchSubRequest> = chat_ids
            .iter()
            .enumerate()
            .map(|(idx, chat_id)| BatchSubRequest {
                id: idx.to_string(),
                method: "GET".to_string(),
                url: format!(
                    "/chats/{}/messages?$top={top}",
                    urlencoding::encode(chat_id)
                ),
                body: None,
                headers: None,
            })
            .collect();

        let responses = self.batch(&requests).await?;
        Ok(collect_batch_chat_messages(
            chat_ids,
            responses,
            my_id.as_deref(),
            limit_per_chat,
        ))
    }
}

/// Pairs each requested chat with its `$batch` sub-response, in request order.
pub(super) fn collect_batch_chat_messages(
    chat_ids: &[String],
    responses: Vec<BatchSubResponse>,
    my_id: Option<&str>,
    limit_per_chat: usize,
) -> Vec<(String, Option<Vec<MessageItem>>)> {
    let mut by_idx: std::collections::HashMap<usize, Vec<MessageItem>> =
        std::collections::HashMap::new();

    for resp in responses {
        let Ok(idx) = resp.id.parse::<usize>() else {
            continue;
        };
        let Some(chat_id) = chat_ids.get(idx) else {
            continue;
        };
        if !(200..300).contains(&resp.status) {
            continue;
        }
        let Ok(page) = serde_json::from_value::<GraphListPage<GraphChatMessage>>(resp.body) else {
            continue;
        };
        let conv_key = ConversationTarget::Chat {
            chat_id: chat_id.clone(),
        }
        .conv_key();
        let mut items: Vec<MessageItem> = page
            .value
            .into_iter()
            .map(|raw| normalize_chat_message(&conv_key, None, my_id, raw))
            .filter(|m| !is_pure_system_noise(m))
            .collect();
        sort_messages_chronologically(&mut items);
        truncate_to_newest(&mut items, limit_per_chat);
        by_idx.insert(idx, items);
    }

    chat_ids
        .iter()
        .enumerate()
        .map(|(idx, cid)| (cid.clone(), by_idx.remove(&idx)))
        .collect()
}
