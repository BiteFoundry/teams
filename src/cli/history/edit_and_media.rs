use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::Utc;

use super::reader::hydrate_message_attachments;
use crate::{
    cli::format::truncate_single_line,
    graph::GraphClient,
    models::{
        ConversationKind, ConversationSummary, ConversationTarget, DownloadedFile,
        InlineImageUpload, MentionInfo, MessageItem, QuotedReply,
    },
    parser,
    storage::Storage,
};

pub(crate) enum MessageEdit<'a> {
    Markdown(&'a str),
    Text { find: &'a str, replace: &'a str },
    Subject(&'a str),
}

impl<'a> MessageEdit<'a> {
    pub(crate) fn from_args(
        markdown: Option<&'a str>,
        find: Option<&'a str>,
        replace: Option<&'a str>,
        subject: Option<&'a str>,
    ) -> Result<Self> {
        if let Some(subject) = subject {
            if markdown.is_some() || find.is_some() || replace.is_some() {
                bail!("Subject edits must be requested on their own.");
            }
            let subject = subject.trim();
            if subject.is_empty() || subject.contains('\0') {
                bail!("Subject must be non-empty text without NUL characters.");
            }
            return Ok(Self::Subject(subject));
        }
        match (markdown, find, replace) {
            (Some(markdown), None, None) if !markdown.trim().is_empty() => {
                Ok(Self::Markdown(markdown))
            }
            (Some(_), None, None) => bail!("Edited message body is empty."),
            (None, Some(find), Some(replace)) if !find.is_empty() => {
                if find.contains('\0') || replace.contains('\0') {
                    bail!("Find and replacement text must be free of NUL characters.");
                }
                Ok(Self::Text { find, replace })
            }
            (None, Some(_), Some(_)) => bail!("Find text is empty."),
            _ => bail!("Choose a full Markdown body, both find and replace text, or a subject."),
        }
    }
}

pub(crate) async fn edit_sent_message(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
    msg_id: &str,
    parent_msg_id: Option<&str>,
    edit: MessageEdit<'_>,
) -> Result<()> {
    let parent_msg_id = parent_msg_id.filter(|id| !id.trim().is_empty());
    let saved = match edit {
        MessageEdit::Markdown(markdown) => {
            let compiled =
                parser::compile_outgoing_markdown(markdown, None, vec![], vec![], vec![], None);
            graph
                .edit_message(&conv.target, msg_id, parent_msg_id, &compiled.body_html)
                .await?;
            let _ = storage.apply_local_edit(
                &conv.conv_key,
                msg_id,
                &compiled.body_html,
                &Utc::now().to_rfc3339(),
            );
            return Ok(());
        }
        MessageEdit::Text { find, replace } => {
            graph
                .replace_message_text(&conv.target, msg_id, parent_msg_id, find, replace)
                .await?
        }
        MessageEdit::Subject(subject) => {
            if parent_msg_id.is_some() {
                bail!("Subject edits require a channel root post.");
            }
            graph
                .edit_channel_post_subject(&conv.target, msg_id, subject)
                .await?
        }
    };
    storage
        .upsert_messages(&[saved])
        .context("Graph returned the edited message, but updating the local cache failed")?;
    Ok(())
}

pub(crate) fn parse_mentions_cli(values: &[String]) -> Result<Vec<MentionInfo>> {
    values
        .iter()
        .enumerate()
        .map(|(idx, raw)| parse_mention_spec(raw, idx as i32))
        .collect()
}

pub(crate) fn parse_mention_spec(spec: &str, id: i32) -> Result<MentionInfo> {
    let Some((uid, name)) = spec.split_once(':') else {
        bail!("Invalid mention format: '{spec}' (expected user_id:DisplayName)");
    };
    let user_id = uid.trim();
    let display_name = name.trim();
    if user_id.is_empty() || display_name.is_empty() {
        bail!("Mention user_id and DisplayName cannot be empty: '{spec}'");
    }
    Ok(MentionInfo {
        id,
        user_id: user_id.to_string(),
        display_name: display_name.to_string(),
    })
}

pub(crate) fn ensure_mentions_used(requested: &[MentionInfo], used: &[MentionInfo]) -> Result<()> {
    let missing: Vec<&MentionInfo> = requested
        .iter()
        .filter(|req| !used.iter().any(|u| u.user_id == req.user_id))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let list = missing
        .iter()
        .map(|m| format!("@{} ({})", m.display_name, m.user_id))
        .collect::<Vec<_>>()
        .join(", ");
    let tokens = missing
        .iter()
        .map(|m| format!("@{}", m.display_name))
        .collect::<Vec<_>>()
        .join(", ");
    bail!(
        "Mention not found in message body: {list}. Write {tokens} in the text where the mention should appear."
    );
}

pub(crate) fn normalize_reaction(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Reaction name is empty.");
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "like" | "heart" | "laugh" | "surprised" | "sad" | "angry" => Ok(lower),
        _ if !trimmed.is_ascii() => Ok(trimmed.to_string()),
        _ => bail!(
            "Unsupported reaction: '{trimmed}' (use like, heart, laugh, surprised, sad, angry, or an emoji)"
        ),
    }
}

pub(crate) fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

pub(crate) async fn build_quote_reply(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
    msg_id: &str,
) -> Option<QuotedReply> {
    if conv.kind == ConversationKind::Channel {
        return None;
    }
    let msg = match storage.get_message(&conv.conv_key, msg_id).ok().flatten() {
        Some(m) => Some(m),
        None => match graph.get_message(&conv.target, msg_id, None).await {
            Ok(m) => {
                let _ = storage.upsert_messages(std::slice::from_ref(&m));
                Some(m)
            }
            Err(_) => None,
        },
    };
    msg.map(|m| QuotedReply {
        msg_id: m.msg_id,
        author_name: m.author_name,
        preview_plain: truncate_single_line(&m.body_plain, 120),
    })
}

pub(crate) async fn send_file_or_inline(
    graph: &GraphClient,
    storage: &Storage,
    conv: &ConversationSummary,
    path: &Path,
    caption: Option<&str>,
    thread_root_id: Option<&str>,
    inline: bool,
) -> Result<MessageItem> {
    if !path.exists() || !path.is_file() {
        bail!("File not found: {}", path.display());
    }

    let mut sent = if inline {
        let mime_type = image_mime_for_path(path).with_context(|| {
            format!(
                "--inline only supports image files (png/jpg/jpeg/gif/webp/bmp): {}",
                path.display()
            )
        })?;
        let bytes = std::fs::read(path)
            .with_context(|| format!("Failed to read image file: {}", path.display()))?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string);
        let temp_id = "1".to_string();
        let inline_upload = InlineImageUpload {
            temp_id: temp_id.clone(),
            mime_type: mime_type.to_string(),
            bytes,
            file_name: file_name.clone(),
        };
        let mut outgoing = parser::compile_outgoing_markdown(
            caption.unwrap_or(""),
            None,
            vec![],
            vec![],
            vec![inline_upload],
            None,
        );
        let marker = format!("hostedContents/{temp_id}/$value");
        if !outgoing.body_html.contains(&marker) {
            let alt = file_name.as_deref().unwrap_or("image");
            outgoing
                .body_html
                .push_str(&format!("<p><img src=\"../{marker}\" alt=\"{alt}\" /></p>"));
        }
        if let Some(root_id) = thread_root_id {
            graph
                .reply_message(&conv.target, root_id, &outgoing)
                .await?
        } else {
            graph.send_message(&conv.target, &outgoing).await?
        }
    } else {
        let caption_html = caption.map(str::trim).filter(|c| !c.is_empty()).map(|c| {
            parser::compile_outgoing_markdown(c, None, vec![], vec![], vec![], None).body_html
        });
        graph
            .send_file(&conv.target, path, caption_html.as_deref(), thread_root_id)
            .await?
    };

    let _ = storage.upsert_messages(std::slice::from_ref(&sent));
    hydrate_message_attachments(&mut sent);
    Ok(sent)
}

pub(crate) async fn find_message_with_fallback(
    graph: &GraphClient,
    storage: &Storage,
    conv: &ConversationSummary,
    msg_id: &str,
    thread_root_id: Option<&str>,
) -> Result<MessageItem> {
    if let Some(msg) = storage.get_message(&conv.conv_key, msg_id)? {
        return Ok(msg);
    }

    let parent_id = match &conv.target {
        ConversationTarget::Channel { .. } => {
            thread_root_id.map(str::trim).filter(|s| !s.is_empty())
        }
        ConversationTarget::Chat { .. } => None,
    };
    let msg = graph.get_message(&conv.target, msg_id, parent_id).await?;
    let _ = storage.upsert_messages(std::slice::from_ref(&msg));
    Ok(msg)
}

pub(crate) async fn download_message_attachment(
    graph: &GraphClient,
    storage: &Storage,
    conv: &ConversationSummary,
    msg_id: &str,
    index: usize,
    thread_root_id: Option<&str>,
    dest_dir: &Path,
) -> Result<DownloadedFile> {
    let msg = find_message_with_fallback(graph, storage, conv, msg_id, thread_root_id).await?;
    let attachments = crate::parser::effective_attachments(&msg);
    if attachments.is_empty() {
        bail!("Message has no attachments: {msg_id}");
    }
    let att = attachments.get(index).with_context(|| {
        format!(
            "Attachment index {index} is out of range (total {})",
            attachments.len()
        )
    })?;
    graph.download_attachment(att, dest_dir).await
}
