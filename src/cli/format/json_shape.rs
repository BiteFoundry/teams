use serde_json::json;

use crate::{
    cli::history::ReadMessagesResult,
    models::{
        ConversationKind, ConversationSummary, MessageItem, ThreadCoverage, ThreadView, UserProfile,
    },
};

pub(in crate::cli) const COMPACT_OMITTED_FIELDS: &[&str] = &[
    "msg_key",
    "conv_key",
    "reply_to_author",
    "reply_to_preview",
    "is_me",
    "body_html",
    "web_url",
    "attachments.content_url",
    "attachments.content_json",
    "attachments.thumbnail_url",
    "conversation.target",
    "conversation.kind",
    "conversation.team_id",
    "conversation.team_name",
    "conversation.topic",
    "conversation.unread_count",
    "conversation.last_read_at",
    "conversation.last_msg_id",
    "conversation.last_msg_author",
    "conversation.last_msg_preview",
    "conversation.last_updated_at",
    "conversation.pinned",
    "conversation.peer_user_id",
    "conversation.web_url",
];

pub(in crate::cli) fn compact_attachment(att: &crate::models::AttachmentInfo) -> serde_json::Value {
    let mut stub = json!({ "id": att.id, "name": att.name });
    let content_type = att.content_type.trim();
    if !content_type.is_empty() {
        stub["content_type"] = json!(content_type);
    }
    stub
}

pub(in crate::cli) fn compact_conversation(conv: &ConversationSummary) -> serde_json::Value {
    json!({ "conv_key": conv.conv_key, "title": conv.title })
}

pub(in crate::cli) fn compact_message(msg: &MessageItem) -> serde_json::Value {
    let mut value = json!({
        "msg_id": msg.msg_id,
        "author_id": msg.author_id,
        "author_name": msg.author_name,
        "created_at": msg.created_at,
        "body_plain": msg.body_plain,
    });
    for (key, value_if_present) in [
        ("last_modified_at", &msg.last_modified_at),
        ("parent_msg_id", &msg.parent_msg_id),
        ("reply_to_id", &msg.reply_to_id),
        ("etag", &msg.etag),
    ] {
        if let Some(text) = value_if_present {
            value[key] = json!(text);
        }
    }
    if let Some(subj) = msg.subject.as_deref().filter(|s| !s.trim().is_empty()) {
        value["subject"] = json!(subj);
    }
    if msg.deleted {
        value["deleted"] = json!(true);
    }
    if msg.message_type != "message" {
        value["message_type"] = json!(msg.message_type);
    }
    if !msg.importance.eq_ignore_ascii_case("normal") {
        value["importance"] = json!(msg.importance);
    }
    if msg.reply_count > 0 {
        value["reply_count"] = json!(msg.reply_count);
    }
    let attachments: Vec<serde_json::Value> = msg
        .attachments
        .iter()
        .filter(|att| !att.is_message_reference())
        .map(compact_attachment)
        .collect();
    if !attachments.is_empty() {
        value["attachments"] = serde_json::Value::Array(attachments);
    }
    let links: Vec<serde_json::Value> =
        crate::parser::links::extract_links_from_text(&msg.body_html, "")
            .into_iter()
            .filter(|link| !msg.body_plain.contains(&link.url))
            .map(|link| json!({ "text": link.label, "url": link.url }))
            .collect();
    if !links.is_empty() {
        value["links"] = serde_json::Value::Array(links);
    }
    if !msg.mentions.is_empty() || !msg.reactions.is_empty() {
        value["omitted"] = json!({
            "mentions": msg.mentions.len(),
            "reactions": msg.reactions.len(),
        });
    }
    value
}

pub(crate) fn sent_ack_json(conv: &ConversationSummary, msg: &MessageItem) -> serde_json::Value {
    let mut conv_val = json!({
        "conv_key": conv.conv_key,
        "title": conv.title,
    });
    if conv.kind == ConversationKind::Channel {
        if let Some(team) = conv.team_name.as_deref().filter(|t| !t.is_empty()) {
            conv_val["team_name"] = json!(team);
        }
    }
    let mut msg_val = json!({
        "msg_id": msg.msg_id,
        "created_at": msg.created_at,
    });
    if !msg.mentions.is_empty() {
        msg_val["mentions"] = json!(msg.mentions.len());
    }
    let attachments: Vec<serde_json::Value> = msg
        .attachments
        .iter()
        .filter(|att| !att.is_message_reference())
        .map(compact_attachment)
        .collect();
    if !attachments.is_empty() {
        msg_val["attachments"] = serde_json::Value::Array(attachments);
    }
    json!({
        "ok": true,
        "conversation": conv_val,
        "message": msg_val,
    })
}

pub(crate) fn users_search_json(users: &[UserProfile]) -> serde_json::Value {
    let items: Vec<serde_json::Value> = users
        .iter()
        .map(|u| {
            json!({
                "user_id": u.id,
                "display_name": u.display_name,
                "email": u.mail,
                "user_principal_name": u.user_principal_name,
            })
        })
        .collect();
    let returned = items.len();
    json!({
        "users": items,
        "returned": returned,
    })
}

pub(crate) fn finish_thread_value(
    mut thread: serde_json::Value,
    returned: usize,
    coverage: ThreadCoverage,
) -> serde_json::Value {
    thread["root"]["reply_count"] = json!(coverage.reply_total);
    thread["returned"] = json!(returned);
    thread["has_more"] = json!(coverage.has_more);
    thread
}

pub(crate) fn read_messages_json(
    conv: &ConversationSummary,
    res: &ReadMessagesResult,
    hint: Option<&str>,
) -> serde_json::Value {
    if let Some(hint) = hint {
        let omitted_mentions: usize = res.messages.iter().map(|m| m.mentions.len()).sum();
        let omitted_reactions: usize = res.messages.iter().map(|m| m.reactions.len()).sum();
        json!({
            "conversation": compact_conversation(conv),
            "messages": serde_json::Value::Array(res.messages.iter().map(compact_message).collect()),
            "has_more": res.has_more,
            "next_before": res.next_before,
            "omitted": {
                "mentions": omitted_mentions,
                "reactions": omitted_reactions,
                "fields": COMPACT_OMITTED_FIELDS,
            },
            "hint": hint,
        })
    } else {
        json!({
            "conversation": conv,
            "messages": res.messages,
            "has_more": res.has_more,
            "next_before": res.next_before,
        })
    }
}

pub(crate) fn thread_json(
    conv: &ConversationSummary,
    thread: &ThreadView,
    coverage: ThreadCoverage,
    hint: Option<&str>,
) -> serde_json::Value {
    if let Some(hint) = hint {
        let omitted_mentions: usize = std::iter::once(&thread.root)
            .chain(&thread.replies)
            .map(|m| m.mentions.len())
            .sum();
        let omitted_reactions: usize = std::iter::once(&thread.root)
            .chain(&thread.replies)
            .map(|m| m.reactions.len())
            .sum();
        let replies: Vec<_> = thread.replies.iter().map(compact_message).collect();
        let thread_val = finish_thread_value(
            json!({ "root": compact_message(&thread.root), "replies": replies }),
            thread.replies.len(),
            coverage,
        );
        json!({
            "conversation": compact_conversation(conv),
            "thread": thread_val,
            "omitted": {
                "mentions": omitted_mentions,
                "reactions": omitted_reactions,
                "fields": COMPACT_OMITTED_FIELDS,
            },
            "hint": hint,
        })
    } else {
        let thread_val = finish_thread_value(json!(thread), thread.replies.len(), coverage);
        json!({ "conversation": conv, "thread": thread_val })
    }
}
