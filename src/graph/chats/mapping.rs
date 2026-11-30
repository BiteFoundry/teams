use std::collections::HashSet;

use serde::Deserialize;

use crate::{
    graph::client::{compare_rfc3339_gt, GraphIdentitySet, GraphItemBody},
    models::{ConversationKind, ConversationSummary, ConversationTarget, MemberInfo},
};

#[derive(Debug, Default, Deserialize)]
pub(crate) struct GraphConversationMember {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

impl From<GraphConversationMember> for MemberInfo {
    fn from(m: GraphConversationMember) -> Self {
        let uid = m.user_id.unwrap_or_default();
        let name = m
            .display_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| m.email.clone())
            .unwrap_or_else(|| uid.clone());
        Self {
            user_id: uid,
            member_id: m.id,
            display_name: name,
            email: m.email,
            roles: m.roles,
            presence: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GraphChatMessagePreview {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(rename = "createdDateTime", default)]
    pub(super) created_date_time: Option<String>,
    #[serde(rename = "isDeleted", default)]
    pub(super) is_deleted: Option<bool>,
    #[serde(default)]
    pub(super) from: Option<GraphIdentitySet>,
    #[serde(default)]
    pub(super) body: Option<GraphItemBody>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GraphChatViewpoint {
    #[serde(rename = "lastMessageReadDateTime", default)]
    pub(super) last_message_read_date_time: Option<String>,
}

fn deserialize_explicit_opt_string<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GraphChat {
    pub(super) id: String,
    #[serde(rename = "chatType", default)]
    pub(super) chat_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_explicit_opt_string")]
    pub(super) topic: Option<Option<String>>,
    #[serde(rename = "lastUpdatedDateTime", default)]
    pub(super) last_updated_date_time: Option<String>,
    #[serde(rename = "webUrl", default)]
    pub(super) web_url: Option<String>,
    #[serde(rename = "lastMessagePreview", default)]
    pub(super) last_message_preview: Option<GraphChatMessagePreview>,
    #[serde(default)]
    pub(super) members: Vec<GraphConversationMember>,
    #[serde(default)]
    pub(super) viewpoint: Option<GraphChatViewpoint>,
}

#[derive(Debug, Default)]
pub(crate) struct ChatsListResult {
    pub chats: Vec<ConversationSummary>,
    pub next_link: Option<String>,
    pub eof: bool,
    pub explicit_null_topic_keys: HashSet<String>,
}

struct ParsedMessagePreview {
    id: Option<String>,
    author: Option<String>,
    preview_text: Option<String>,
    created_at: Option<String>,
    sender_id: Option<String>,
}

fn derive_chat_title(
    kind: ConversationKind,
    topic: Option<&str>,
    non_self_members: &[&GraphConversationMember],
    all_members: &[GraphConversationMember],
) -> String {
    if let Some(t) = topic {
        return t.to_string();
    }
    if kind == ConversationKind::OneOnOne {
        return non_self_members
            .first()
            .and_then(|m| m.display_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                all_members
                    .first()
                    .and_then(|m| m.display_name.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("Direct Message")
            .to_string();
    }
    let names: Vec<String> = non_self_members
        .iter()
        .filter_map(|m| m.display_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(4)
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        if kind == ConversationKind::Meeting {
            "Meeting Chat".to_string()
        } else {
            "Group Chat".to_string()
        }
    } else {
        names.join(", ")
    }
}

fn extract_last_message_preview(preview: Option<GraphChatMessagePreview>) -> ParsedMessagePreview {
    let Some(preview) = preview else {
        return ParsedMessagePreview {
            id: None,
            author: None,
            preview_text: None,
            created_at: None,
            sender_id: None,
        };
    };
    let preview_text = if preview.is_deleted == Some(true) {
        Some("(deleted message)".to_string())
    } else {
        let raw_html = preview
            .body
            .as_ref()
            .and_then(|b| b.content.as_deref())
            .unwrap_or("");
        let plain = crate::parser::html_and_cards_to_plain(raw_html, &[]);
        let trimmed = plain.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    };
    let author = preview
        .from
        .as_ref()
        .and_then(|f| f.primary_name())
        .map(str::to_string);
    let sender_id = preview
        .from
        .as_ref()
        .and_then(|f| f.primary_id())
        .map(str::to_string);
    ParsedMessagePreview {
        id: preview.id,
        author,
        preview_text,
        created_at: preview.created_date_time,
        sender_id,
    }
}

pub(super) fn map_graph_chat(chat: GraphChat, my_user_id: Option<&str>) -> ConversationSummary {
    map_graph_chat_detailed(chat, my_user_id).0
}

pub(super) fn map_graph_chat_detailed(
    chat: GraphChat,
    my_user_id: Option<&str>,
) -> (ConversationSummary, bool) {
    let topic_present = chat.topic.is_some();
    let kind = match chat.chat_type.as_deref() {
        Some("oneOnOne") => ConversationKind::OneOnOne,
        Some("meeting") => ConversationKind::Meeting,
        _ => ConversationKind::Group,
    };

    let target = ConversationTarget::Chat {
        chat_id: chat.id.clone(),
    };
    let conv_key = target.conv_key();

    let non_self_members: Vec<&GraphConversationMember> = chat
        .members
        .iter()
        .filter(|m| match (m.user_id.as_deref(), my_user_id) {
            (Some(uid), Some(me)) => uid != me,
            _ => true,
        })
        .collect();

    let peer_user_id = if kind == ConversationKind::OneOnOne {
        non_self_members
            .first()
            .and_then(|m| m.user_id.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                chat.members
                    .first()
                    .and_then(|m| m.user_id.clone())
                    .filter(|s| !s.trim().is_empty())
            })
    } else {
        None
    };

    let topic = chat
        .topic
        .flatten()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let title = derive_chat_title(kind, topic.as_deref(), &non_self_members, &chat.members);

    let last_read_at = chat
        .viewpoint
        .and_then(|v| v.last_message_read_date_time)
        .filter(|s| !s.trim().is_empty());

    let preview = extract_last_message_preview(chat.last_message_preview);

    let is_unread_timestamp =
        compare_rfc3339_gt(preview.created_at.as_deref(), last_read_at.as_deref());
    let sent_by_me = match (preview.sender_id.as_deref(), my_user_id) {
        (Some(sid), Some(me)) => sid == me,
        _ => false,
    };
    let unread_count = if is_unread_timestamp && !sent_by_me {
        1
    } else {
        0
    };

    let last_updated_at = match (
        preview.created_at.as_deref(),
        chat.last_updated_date_time.as_deref(),
    ) {
        (Some(msg_ts), Some(chat_ts)) => {
            if compare_rfc3339_gt(Some(chat_ts), Some(msg_ts)) {
                chat.last_updated_date_time
            } else {
                preview.created_at
            }
        }
        (Some(_), None) => preview.created_at,
        (None, Some(_)) => chat.last_updated_date_time,
        (None, None) => None,
    };

    (
        ConversationSummary {
            conv_key,
            target,
            kind,
            team_id: None,
            team_name: None,
            title,
            topic,
            unread_count,
            last_read_at,
            last_msg_id: preview.id,
            last_msg_author: preview.author,
            last_msg_preview: preview.preview_text,
            last_updated_at,
            pinned: false,
            peer_user_id,
            web_url: chat.web_url,
        },
        topic_present,
    )
}
