use std::collections::{HashMap, HashSet};

use anyhow::Result;

use super::mutations::message_item_path;
use crate::{
    graph::client::{
        is_pure_system_noise, normalize_chat_message, sort_messages_chronologically,
        truncate_to_newest, GraphChatMessage, GraphClient, GraphDeltaPage, GraphListPage,
    },
    models::{ConversationTarget, MessageItem, ThreadView},
};

impl GraphClient {
    /// Fetches a single page of channel root posts (with inline expanded replies), automatically
    /// advancing up to 5 consecutive pages if a non-empty raw Graph page contains only system noise.
    pub async fn list_channel_messages_page(
        &self,
        team_id: &str,
        channel_id: &str,
        top: usize,
        next_link: Option<&str>,
    ) -> Result<(Vec<MessageItem>, Option<String>)> {
        let my_id = self.resolve_my_user_id().await;
        let conv_key = ConversationTarget::Channel {
            team_id: team_id.to_string(),
            channel_id: channel_id.to_string(),
        }
        .conv_key();

        let page_top = top.clamp(1, 50);
        let mut url = next_link
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "/teams/{}/channels/{}/messages?$expand=replies&$top={page_top}",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id)
                )
            });

        let mut items = Vec::new();
        let mut current_next_link;
        let mut empty_noise_pages = 0usize;

        loop {
            let page: GraphListPage<GraphChatMessage> = self.get_json(&url).await?;
            let raw_non_empty = !page.value.is_empty();

            for raw in page.value {
                let root_id = raw.id.clone();
                let inline_replies: Vec<GraphChatMessage> = raw
                    .replies
                    .as_deref()
                    .into_iter()
                    .flatten()
                    .filter_map(|val| serde_json::from_value::<GraphChatMessage>(val.clone()).ok())
                    .filter(is_expanded_reply_payload)
                    .collect();

                let normalized_root =
                    normalize_chat_message(&conv_key, None, my_id.as_deref(), raw);
                if !is_pure_system_noise(&normalized_root) {
                    items.push(normalized_root);
                }

                for raw_reply in inline_replies {
                    let normalized_reply = normalize_chat_message(
                        &conv_key,
                        Some(root_id.clone()),
                        my_id.as_deref(),
                        raw_reply,
                    );
                    if !is_pure_system_noise(&normalized_reply) {
                        items.push(normalized_reply);
                    }
                }
            }

            current_next_link = page
                .next_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            if items.is_empty() && raw_non_empty && empty_noise_pages < 5 {
                if let Some(next_url) = current_next_link.take() {
                    empty_noise_pages += 1;
                    url = next_url;
                    continue;
                }
            }
            break;
        }

        sort_messages_chronologically(&mut items);
        Ok((items, current_next_link))
    }

    pub async fn list_channel_messages(
        &self,
        team_id: &str,
        channel_id: &str,
        limit: usize,
    ) -> Result<Vec<MessageItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut root_count = 0usize;
        let mut next_link: Option<String> = None;

        loop {
            let (page_items, next) = self
                .list_channel_messages_page(
                    team_id,
                    channel_id,
                    limit.min(50),
                    next_link.as_deref(),
                )
                .await?;
            for item in page_items {
                if seen_ids.insert(item.msg_id.clone()) {
                    if item.parent_msg_id.is_none() {
                        root_count += 1;
                    }
                    items.push(item);
                }
            }
            if root_count >= limit || next.is_none() {
                break;
            }
            next_link = next;
        }

        sort_messages_chronologically(&mut items);
        if root_count > limit {
            let mut roots: Vec<MessageItem> = items
                .iter()
                .filter(|m| m.parent_msg_id.is_none())
                .cloned()
                .collect();
            truncate_to_newest(&mut roots, limit);
            let kept_root_ids: HashSet<String> = roots.iter().map(|r| r.msg_id.clone()).collect();
            items.retain(|m| match m.parent_msg_id.as_deref() {
                None => kept_root_ids.contains(&m.msg_id),
                Some(pid) => kept_root_ids.contains(pid),
            });
        }
        Ok(items)
    }

    /// Incremental channel sync using `/teams/{id}/channels/{id}/messages/delta`.
    /// Returns `(changed_messages, new_delta_link)`.
    pub async fn sync_channel_messages_delta(
        &self,
        team_id: &str,
        channel_id: &str,
        delta_link: Option<&str>,
    ) -> Result<(Vec<MessageItem>, Option<String>)> {
        let my_id = self.resolve_my_user_id().await;
        let conv_key = ConversationTarget::Channel {
            team_id: team_id.to_string(),
            channel_id: channel_id.to_string(),
        }
        .conv_key();

        let mut url = delta_link
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "/teams/{}/channels/{}/messages/delta?$top=50",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id)
                )
            });

        let mut all_changed: Vec<MessageItem> = Vec::new();
        let mut msg_pos_by_id: HashMap<String, usize> = HashMap::new();
        let mut final_delta_link = None;

        loop {
            let page: GraphDeltaPage<GraphChatMessage> = self.get_json(&url).await?;
            for raw in page.value {
                let parent_id = raw
                    .reply_to_id
                    .as_deref()
                    .filter(|rid| !rid.is_empty() && *rid != raw.id)
                    .map(str::to_string);
                let mut normalized =
                    normalize_chat_message(&conv_key, parent_id, my_id.as_deref(), raw);
                if !is_pure_system_noise(&normalized) {
                    if let Some(&pos) = msg_pos_by_id.get(&normalized.msg_id) {
                        let prev = &all_changed[pos];
                        if normalized.deleted && normalized.created_at.is_empty() {
                            normalized.created_at = prev.created_at.clone();
                        }
                        if normalized.deleted && normalized.author_name == "Unknown" {
                            normalized.author_name = prev.author_name.clone();
                            normalized.author_id = prev.author_id.clone();
                            normalized.is_me = prev.is_me;
                        }
                        all_changed[pos] = normalized;
                    } else {
                        let idx = all_changed.len();
                        msg_pos_by_id.insert(normalized.msg_id.clone(), idx);
                        all_changed.push(normalized);
                    }
                }
            }
            if let Some(dl) = page
                .delta_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                final_delta_link = Some(dl);
                break;
            }
            if let Some(nl) = page
                .next_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                url = nl;
            } else {
                break;
            }
        }

        sort_messages_chronologically(&mut all_changed);
        Ok((all_changed, final_delta_link))
    }

    pub async fn list_thread_replies(
        &self,
        team_id: &str,
        channel_id: &str,
        root_msg_id: &str,
        limit: usize,
    ) -> Result<Vec<MessageItem>> {
        let (replies, _) = self
            .fetch_thread_replies(team_id, channel_id, root_msg_id, limit)
            .await?;
        Ok(replies)
    }

    async fn fetch_thread_replies(
        &self,
        team_id: &str,
        channel_id: &str,
        root_msg_id: &str,
        limit: usize,
    ) -> Result<(Vec<MessageItem>, bool)> {
        if limit == 0 {
            return Ok((Vec::new(), false));
        }
        let my_id = self.resolve_my_user_id().await;
        let conv_key = ConversationTarget::Channel {
            team_id: team_id.to_string(),
            channel_id: channel_id.to_string(),
        }
        .conv_key();

        const MAX_THREAD_REPLY_PAGES: usize = 20;
        let top = 50usize;
        let mut next_url = Some(format!(
            "/teams/{}/channels/{}/messages/{}/replies?$top={top}",
            urlencoding::encode(team_id),
            urlencoding::encode(channel_id),
            urlencoding::encode(root_msg_id)
        ));
        let mut replies = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut pages_fetched = 0usize;
        let max_pages = limit
            .saturating_add(49)
            .div_ceil(50)
            .max(MAX_THREAD_REPLY_PAGES);

        while let Some(url) = next_url.take() {
            pages_fetched += 1;
            let page: GraphListPage<GraphChatMessage> = self.get_json(&url).await?;
            for raw in page.value {
                let normalized = normalize_chat_message(
                    &conv_key,
                    Some(root_msg_id.to_string()),
                    my_id.as_deref(),
                    raw,
                );
                if !is_pure_system_noise(&normalized) && seen_ids.insert(normalized.msg_id.clone())
                {
                    replies.push(normalized);
                }
            }
            next_url = page
                .next_link
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if pages_fetched >= max_pages {
                break;
            }
        }

        let complete = next_url.is_none() && replies.len() <= limit;
        sort_messages_chronologically(&mut replies);
        truncate_to_newest(&mut replies, limit);
        Ok((replies, complete))
    }

    pub async fn get_thread(
        &self,
        team_id: &str,
        channel_id: &str,
        root_msg_id: &str,
        limit: usize,
    ) -> Result<ThreadView> {
        let (thread, _) = self
            .get_thread_with_coverage(team_id, channel_id, root_msg_id, limit)
            .await?;
        Ok(thread)
    }

    /// The flag indicates that the returned replies cover the whole thread.
    pub(crate) async fn get_thread_with_coverage(
        &self,
        team_id: &str,
        channel_id: &str,
        root_msg_id: &str,
        limit: usize,
    ) -> Result<(ThreadView, bool)> {
        let my_id = self.resolve_my_user_id().await;
        let conv_key = ConversationTarget::Channel {
            team_id: team_id.to_string(),
            channel_id: channel_id.to_string(),
        }
        .conv_key();

        let root_path = format!(
            "/teams/{}/channels/{}/messages/{}",
            urlencoding::encode(team_id),
            urlencoding::encode(channel_id),
            urlencoding::encode(root_msg_id)
        );
        let (root_raw, (replies, complete)) = tokio::try_join!(
            self.get_json::<GraphChatMessage>(&root_path),
            self.fetch_thread_replies(team_id, channel_id, root_msg_id, limit)
        )?;

        let mut root = normalize_chat_message(&conv_key, None, my_id.as_deref(), root_raw);
        root.reply_count = root.reply_count.max(replies.len());

        Ok((
            ThreadView {
                conv_key,
                root,
                replies,
            },
            complete,
        ))
    }

    /// Fetches a single message by ID from Graph:
    /// - Chat: `/chats/{chat_id}/messages/{msg_id}`
    /// - Channel root: `/teams/{team_id}/channels/{channel_id}/messages/{msg_id}`
    /// - Channel reply: `/teams/{team_id}/channels/{channel_id}/messages/{parent_msg_id}/replies/{msg_id}`
    pub async fn get_message(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
    ) -> Result<MessageItem> {
        let my_id = self.resolve_my_user_id().await;
        let parent_for_path = match target {
            ConversationTarget::Channel { .. } => {
                parent_msg_id.map(str::trim).filter(|s| !s.is_empty())
            }
            ConversationTarget::Chat { .. } => None,
        };
        let path = message_item_path(target, msg_id, parent_for_path);
        let raw: GraphChatMessage = self.get_json(&path).await?;
        Ok(normalize_chat_message(
            &target.conv_key(),
            parent_for_path.map(str::to_string),
            my_id.as_deref(),
            raw,
        ))
    }
}

fn is_expanded_reply_payload(raw: &GraphChatMessage) -> bool {
    !raw.id.trim().is_empty()
        && (raw.created_date_time.is_some()
            || raw.deleted_date_time.is_some()
            || raw.from.is_some()
            || raw.body.is_some()
            || !raw.attachments.is_empty())
}
