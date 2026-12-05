use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};

use crate::{
    graph::client::{normalize_chat_message, GraphChatMessage, GraphClient},
    models::{ConversationTarget, MessageItem, OutgoingMessage, QuotedReply},
};

impl GraphClient {
    /// Sends a root message to a Chat or Team Channel.
    pub async fn send_message(
        &self,
        target: &ConversationTarget,
        outgoing: &OutgoingMessage,
    ) -> Result<MessageItem> {
        let my_id = self.resolve_my_user_id().await;
        let quote_prefix = outgoing
            .quote_reply_to
            .as_ref()
            .map(build_quote_blockquote_html);
        let payload = build_chat_message_payload(outgoing, quote_prefix.as_deref());

        let path = match target {
            ConversationTarget::Chat { chat_id } => {
                format!("/chats/{}/messages", urlencoding::encode(chat_id))
            }
            ConversationTarget::Channel {
                team_id,
                channel_id,
            } => format!(
                "/teams/{}/channels/{}/messages",
                urlencoding::encode(team_id),
                urlencoding::encode(channel_id)
            ),
        };

        let created: GraphChatMessage = self.post_json(&path, &payload).await?;
        Ok(normalize_chat_message(
            &target.conv_key(),
            None,
            my_id.as_deref(),
            created,
        ))
    }

    /// Replies to a message:
    /// - For a Team Channel, posts a native thread reply under `root_or_target_msg_id` (`/messages/{id}/replies`).
    /// - For a 1:1 / Group Chat, sends a message quoting `root_or_target_msg_id`.
    pub async fn reply_message(
        &self,
        target: &ConversationTarget,
        root_or_target_msg_id: &str,
        outgoing: &OutgoingMessage,
    ) -> Result<MessageItem> {
        let my_id = self.resolve_my_user_id().await;
        match target {
            ConversationTarget::Channel {
                team_id,
                channel_id,
            } => {
                let quote_html = outgoing
                    .quote_reply_to
                    .as_ref()
                    .map(build_quote_blockquote_html);
                let payload = build_chat_message_payload(outgoing, quote_html.as_deref());
                let path = format!(
                    "/teams/{}/channels/{}/messages/{}/replies",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id),
                    urlencoding::encode(root_or_target_msg_id)
                );
                let created: GraphChatMessage = self.post_json(&path, &payload).await?;
                Ok(normalize_chat_message(
                    &target.conv_key(),
                    Some(root_or_target_msg_id.to_string()),
                    my_id.as_deref(),
                    created,
                ))
            }
            ConversationTarget::Chat { chat_id } => {
                let quote = if let Some(ref q) = outgoing.quote_reply_to {
                    q.clone()
                } else {
                    let msg_path = format!(
                        "/chats/{}/messages/{}",
                        urlencoding::encode(chat_id),
                        urlencoding::encode(root_or_target_msg_id)
                    );
                    let orig: GraphChatMessage = self
                        .get_json(&msg_path)
                        .await
                        .with_context(|| {
                            format!(
                                "Cannot reply: message {root_or_target_msg_id} was not found in this chat"
                            )
                        })?;
                    let norm =
                        normalize_chat_message(&target.conv_key(), None, my_id.as_deref(), orig);
                    QuotedReply {
                        msg_id: root_or_target_msg_id.to_string(),
                        author_name: norm.author_name,
                        preview_plain: norm.body_plain,
                    }
                };
                let quote_html = build_quote_blockquote_html(&quote);
                let payload = build_chat_message_payload(outgoing, Some(&quote_html));
                let path = format!("/chats/{}/messages", urlencoding::encode(chat_id));
                let created: GraphChatMessage = self.post_json(&path, &payload).await?;
                Ok(normalize_chat_message(
                    &target.conv_key(),
                    None,
                    my_id.as_deref(),
                    created,
                ))
            }
        }
    }

    pub async fn edit_message(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
        new_body_html: &str,
    ) -> Result<()> {
        let path = message_item_path(target, msg_id, parent_msg_id);
        let body = serde_json::json!({
            "body": {
                "contentType": "html",
                "content": new_body_html,
            }
        });
        self.patch_json(&path, &body).await
    }

    /// Edits one occurrence in the current Graph body and fetches the saved message.
    pub(crate) async fn replace_message_text(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
        find: &str,
        replacement: &str,
    ) -> Result<MessageItem> {
        use crate::parser::edit_text::{replace_html_text, unique_match};

        let path = message_item_path(target, msg_id, parent_msg_id);
        let original: GraphChatMessage = self.get_json(&path).await?;
        if original.id != msg_id
            || original.deleted_date_time.is_some()
            || original.removed.is_some()
        {
            bail!("The requested message does not have an editable body.");
        }
        let body = original.body.as_ref().context("Message has no body.")?;
        let content = body
            .content
            .as_deref()
            .context("Message has no body content.")?;
        let content_type = body.content_type.as_deref().unwrap_or("html");
        let edited = if content_type.eq_ignore_ascii_case("html") {
            replace_html_text(content, find, replacement)?
        } else if content_type.eq_ignore_ascii_case("text") {
            let span = unique_match(content, find)?;
            let mut edited = content.to_owned();
            edited.replace_range(span, replacement);
            edited
        } else {
            bail!("Unsupported Graph message body content type: {content_type}");
        };

        let saved = if edited == content {
            original
        } else {
            let payload = serde_json::json!({
                "body": { "contentType": content_type, "content": edited }
            });
            self.patch_message_and_read(&path, &original, &payload)
                .await?
        };
        let my_id = self.resolve_my_user_id().await;
        let parent = match target {
            ConversationTarget::Channel { .. } => parent_msg_id.map(str::to_owned),
            ConversationTarget::Chat { .. } => None,
        };
        Ok(normalize_chat_message(
            &target.conv_key(),
            parent,
            my_id.as_deref(),
            saved,
        ))
    }

    pub(crate) async fn edit_channel_post_subject(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        subject: &str,
    ) -> Result<MessageItem> {
        if !matches!(target, ConversationTarget::Channel { .. }) {
            bail!("Subject edits require a team channel root post.");
        }
        let path = message_item_path(target, msg_id, None);
        let (my_id, original) = tokio::try_join!(
            self.require_my_user_id(),
            self.get_json::<GraphChatMessage>(&path),
        )?;
        if original.id != msg_id
            || original.reply_to_id.is_some()
            || original.deleted_date_time.is_some()
            || original.removed.is_some()
            || original
                .message_type
                .as_deref()
                .is_some_and(|kind| kind != "message")
        {
            bail!("Subject edits require an existing team channel root post.");
        }
        let author_id = original
            .from
            .as_ref()
            .and_then(|from| from.user.as_ref())
            .and_then(|author| author.id.as_deref());
        if !author_id.is_some_and(|id| id.eq_ignore_ascii_case(&my_id)) {
            bail!("Only the author can edit the subject of this channel post.");
        }

        let payload = serde_json::json!({ "subject": subject });
        let saved = self
            .patch_message_and_read(&path, &original, &payload)
            .await?;
        if saved.subject.as_deref() != Some(subject) {
            bail!("Graph accepted the message edit, but the follow-up read did not confirm the requested subject.");
        }
        Ok(normalize_chat_message(
            &target.conv_key(),
            None,
            Some(&my_id),
            saved,
        ))
    }

    /// Fails without writing unless the message's current Graph `etag` equals `expected`.
    /// Graph documents no `If-Match` for chatMessage PATCH, so this reads and compares
    /// before the write; a change landing between that read and the write goes undetected.
    pub(crate) async fn ensure_message_etag(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
        expected: &str,
    ) -> Result<()> {
        let path = message_item_path(target, msg_id, parent_msg_id);
        let current: GraphChatMessage = self.get_json(&path).await?;
        let unquote = |tag: &str| tag.trim().trim_matches('"').to_owned();
        let current = current.etag.as_deref().map(unquote);
        if current.as_deref() != Some(unquote(expected).as_str()) {
            bail!(
                "{}: if_match {expected} does not match the current etag {}; nothing was written.",
                crate::graph::ETAG_CONFLICT,
                current.as_deref().unwrap_or("(none)")
            );
        }
        Ok(())
    }

    async fn patch_message_and_read(
        &self,
        path: &str,
        original: &GraphChatMessage,
        payload: &serde_json::Value,
    ) -> Result<GraphChatMessage> {
        let headers: Vec<_> = original
            .etag
            .as_deref()
            .filter(|etag| !etag.is_empty() && !etag.starts_with("W/"))
            .map(|etag| {
                let quoted = if etag.starts_with('"') {
                    etag.to_owned()
                } else {
                    format!("\"{etag}\"")
                };
                ("If-Match", quoted)
            })
            .into_iter()
            .collect();
        self.patch_json_with_headers(path, payload, &headers)
            .await?;
        let saved: GraphChatMessage = self
            .get_json(path)
            .await
            .context("Graph accepted the message edit, but the follow-up read failed")?;
        if saved.id != original.id {
            bail!("Graph accepted the message edit, but the follow-up read returned a different message ID.");
        }
        Ok(saved)
    }

    pub async fn delete_message(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
    ) -> Result<()> {
        let path = match target {
            ConversationTarget::Chat { chat_id } => {
                let me_id = self.require_my_user_id().await?;
                format!(
                    "/users/{}/chats/{}/messages/{}/softDelete",
                    urlencoding::encode(&me_id),
                    urlencoding::encode(chat_id),
                    urlencoding::encode(msg_id)
                )
            }
            ConversationTarget::Channel { .. } => {
                format!(
                    "{}/softDelete",
                    message_item_path(target, msg_id, parent_msg_id)
                )
            }
        };
        self.post_empty(&path).await
    }

    pub async fn set_reaction(
        &self,
        target: &ConversationTarget,
        msg_id: &str,
        parent_msg_id: Option<&str>,
        reaction_type: &str,
        enable: bool,
    ) -> Result<()> {
        let action = if enable {
            "setReaction"
        } else {
            "unsetReaction"
        };
        let path = format!(
            "{}/{}",
            message_item_path(target, msg_id, parent_msg_id),
            action
        );
        let body = serde_json::json!({ "reactionType": crate::models::normalize_reaction(reaction_type)? });
        self.post_json_empty(&path, &body).await
    }
}

pub(super) fn message_item_path(
    target: &ConversationTarget,
    msg_id: &str,
    parent_msg_id: Option<&str>,
) -> String {
    match target {
        ConversationTarget::Chat { chat_id } => format!(
            "/chats/{}/messages/{}",
            urlencoding::encode(chat_id),
            urlencoding::encode(msg_id)
        ),
        ConversationTarget::Channel {
            team_id,
            channel_id,
        } => {
            if let Some(pid) = parent_msg_id.filter(|s| !s.trim().is_empty()) {
                format!(
                    "/teams/{}/channels/{}/messages/{}/replies/{}",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id),
                    urlencoding::encode(pid),
                    urlencoding::encode(msg_id)
                )
            } else {
                format!(
                    "/teams/{}/channels/{}/messages/{}",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id),
                    urlencoding::encode(msg_id)
                )
            }
        }
    }
}

fn build_quote_blockquote_html(quote: &QuotedReply) -> String {
    let id_esc = escape_html(&quote.msg_id);
    let author_esc = escape_html(&quote.author_name);
    let preview_esc = escape_html(&quote.preview_plain);
    format!(
        "<blockquote itemtype=\"http://schema.skype.com/Reply\" itemid=\"{id_esc}\"><strong itemid=\"{id_esc}\">{author_esc}</strong><p>{preview_esc}</p></blockquote>"
    )
}

pub(crate) fn build_chat_message_payload(
    outgoing: &OutgoingMessage,
    quote_prefix_html: Option<&str>,
) -> serde_json::Value {
    let mut html = String::new();
    if let Some(prefix) = quote_prefix_html {
        html.push_str(prefix);
    }
    html.push_str(&outgoing.body_html);

    for att in &outgoing.attachments {
        let double_q = format!("id=\"{}\"", att.id);
        let single_q = format!("id='{}'", att.id);
        if !html.contains(&double_q) && !html.contains(&single_q) {
            html.push_str(&format!(
                "<attachment id=\"{}\"></attachment>",
                escape_html(&att.id)
            ));
        }
    }

    for img in &outgoing.inline_images {
        let src_marker = format!("../hostedContents/{}/$value", img.temp_id);
        if !html.contains(&src_marker) {
            let alt = escape_html(img.file_name.as_deref().unwrap_or("image"));
            html.push_str(&format!("<p><img src=\"{src_marker}\" alt=\"{alt}\"></p>"));
        }
    }

    let mut payload = serde_json::json!({
        "body": {
            "contentType": "html",
            "content": html,
        }
    });

    if let Some(subject) = outgoing
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["subject"] = serde_json::Value::String(subject.to_string());
    }

    if let Some(importance) = outgoing
        .importance
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["importance"] = serde_json::Value::String(importance.to_string());
    }

    if !outgoing.mentions.is_empty() {
        let mentions: Vec<serde_json::Value> = outgoing
            .mentions
            .iter()
            .map(|m| {
                serde_json::json!({
                    "id": m.id,
                    "mentionText": m.display_name,
                    "mentioned": {
                        "user": {
                            "id": m.user_id,
                            "displayName": m.display_name,
                            "userIdentityType": "aadUser"
                        }
                    }
                })
            })
            .collect();
        payload["mentions"] = serde_json::Value::Array(mentions);
    }

    if !outgoing.attachments.is_empty() {
        let attachments: Vec<serde_json::Value> = outgoing
            .attachments
            .iter()
            .map(|att| {
                serde_json::json!({
                    "id": att.id,
                    "contentType": "reference",
                    "contentUrl": att.content_url,
                    "name": att.name,
                })
            })
            .collect();
        payload["attachments"] = serde_json::Value::Array(attachments);
    }

    if !outgoing.inline_images.is_empty() {
        let hosted: Vec<serde_json::Value> = outgoing
            .inline_images
            .iter()
            .map(|img| {
                serde_json::json!({
                    "@microsoft.graph.temporaryId": img.temp_id,
                    "contentBytes": BASE64_STANDARD.encode(&img.bytes),
                    "contentType": img.mime_type,
                })
            })
            .collect();
        payload["hostedContents"] = serde_json::Value::Array(hosted);
    }

    payload
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
