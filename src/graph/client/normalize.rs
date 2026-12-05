use std::collections::HashMap;

use scraper::{Html, Selector};

use super::wire::{GraphAttachment, GraphChatMessage, GraphMention, GraphReaction};
use crate::models::{AttachmentInfo, MentionInfo, MessageItem, ReactionSummary};

struct QuoteMetadata {
    reply_to_id: Option<String>,
    reply_to_author: Option<String>,
    reply_to_preview: Option<String>,
}

fn escape_plain_text_to_html_preserving_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("<br>");
            }
            '\n' => out.push_str("<br>"),
            _ => out.push(ch),
        }
    }
    out
}

fn normalize_attachments(
    raw_attachments: Vec<GraphAttachment>,
    quote: &mut QuoteMetadata,
) -> Vec<AttachmentInfo> {
    let mut attachments = Vec::with_capacity(raw_attachments.len());
    for att in raw_attachments {
        let content_type = att.content_type.unwrap_or_default();
        let content_json = att.content.map(|v| match v {
            serde_json::Value::String(s) => s,
            other => other.to_string(),
        });

        if content_type == "messageReference" && quote.reply_to_id.is_none() {
            if let Some(ref cj) = content_json {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(cj) {
                    quote.reply_to_id = parsed
                        .get("messageId")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| att.id.clone());
                    quote.reply_to_author = parsed
                        .pointer("/messageSender/user/displayName")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    quote.reply_to_preview = parsed
                        .get("messagePreview")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
            }
            if quote.reply_to_id.is_none() {
                quote.reply_to_id = att.id.clone();
            }
        }

        attachments.push(AttachmentInfo {
            id: att.id.unwrap_or_default(),
            content_type,
            content_url: att.content_url,
            name: att.name,
            content_json,
            thumbnail_url: att.thumbnail_url,
        });
    }
    attachments
}

fn normalize_mentions(raw_mentions: Vec<GraphMention>) -> Vec<MentionInfo> {
    raw_mentions
        .into_iter()
        .map(|m| {
            let user_id = m
                .mentioned
                .as_ref()
                .and_then(|set| set.primary_id())
                .unwrap_or_default()
                .to_string();
            let display_name = m
                .mention_text
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    m.mentioned
                        .as_ref()
                        .and_then(|set| set.primary_name())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            MentionInfo {
                id: m.id,
                user_id,
                display_name,
            }
        })
        .collect()
}

pub(crate) fn normalize_chat_message(
    conv_key: &str,
    parent_msg_id: Option<String>,
    my_user_id: Option<&str>,
    raw: GraphChatMessage,
) -> MessageItem {
    let msg_id = raw.id;
    let msg_key = MessageItem::make_msg_key(conv_key, &msg_id);
    let deleted = raw.deleted_date_time.is_some() || raw.removed.is_some();
    let message_type = raw
        .message_type
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "message".to_string());

    let author_id = raw
        .from
        .as_ref()
        .and_then(|f| f.primary_id())
        .map(str::to_string);
    let author_name = raw
        .from
        .as_ref()
        .and_then(|f| f.primary_name())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if message_type == "systemEventMessage" {
                "System".to_string()
            } else {
                "Unknown".to_string()
            }
        });
    let is_me = match (author_id.as_deref(), my_user_id) {
        (Some(aid), Some(me)) => aid == me,
        _ => false,
    };

    let is_plain_text_body = raw
        .body
        .as_ref()
        .and_then(|b| b.content_type.as_deref())
        .is_some_and(|ct| ct.eq_ignore_ascii_case("text"));
    let raw_body_content = raw
        .body
        .as_ref()
        .and_then(|b| b.content.clone())
        .unwrap_or_default();
    let body_html = if is_plain_text_body
        && (raw_body_content.contains('<') || raw_body_content.contains('&'))
    {
        escape_plain_text_to_html_preserving_newlines(&raw_body_content)
    } else {
        raw_body_content
    };

    let (reply_to_id, reply_to_author, reply_to_preview) = extract_quote_from_html(&body_html);
    let mut quote = QuoteMetadata {
        reply_to_id,
        reply_to_author,
        reply_to_preview,
    };

    let mut attachments = normalize_attachments(raw.attachments, &mut quote);
    let extra_inline = crate::parser::extract_inline_image_attachments(
        &body_html,
        &attachments,
        conv_key,
        &msg_id,
        parent_msg_id.as_deref(),
    );
    attachments.extend(extra_inline);

    let mentions = normalize_mentions(raw.mentions);
    let reactions = aggregate_reactions(&raw.reactions, my_user_id);

    let mut body_plain = crate::parser::html_and_cards_to_plain(&body_html, &attachments);
    if deleted && body_plain.trim().is_empty() {
        body_plain = "(deleted message)".to_string();
    } else if message_type == "systemEventMessage"
        && (body_plain.trim().is_empty() || body_html.trim() == "<systemEventMessage/>")
    {
        if let Some(summary) = format_system_event(raw.event_detail.as_ref()) {
            body_plain = summary;
        } else if body_html.trim() == "<systemEventMessage/>" {
            body_plain.clear();
        }
    }

    let subject = raw.subject.filter(|s| !s.trim().is_empty());
    let reply_count = raw.replies.map(|r| r.len()).unwrap_or(0);

    MessageItem {
        msg_key,
        conv_key: conv_key.to_string(),
        msg_id,
        parent_msg_id,
        reply_to_id: quote.reply_to_id,
        reply_to_author: quote.reply_to_author,
        reply_to_preview: quote.reply_to_preview,
        subject,
        author_id,
        author_name,
        is_me,
        created_at: raw.created_date_time.unwrap_or_default(),
        last_modified_at: raw.last_modified_date_time,
        deleted,
        importance: raw
            .importance
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "normal".to_string()),
        message_type,
        body_html,
        body_plain,
        attachments,
        mentions,
        reactions,
        reply_count,
        web_url: raw.web_url,
        etag: raw.etag,
    }
}

pub(crate) fn aggregate_reactions(
    reactions: &[GraphReaction],
    my_user_id: Option<&str>,
) -> Vec<ReactionSummary> {
    let mut out: Vec<ReactionSummary> = Vec::new();
    let mut idx_map: HashMap<String, usize> = HashMap::new();

    for r in reactions {
        let rt = r.reaction_type.trim();
        if rt.is_empty() {
            continue;
        }
        let uid = r.user.as_ref().and_then(|u| u.primary_id());
        let uname = r
            .user
            .as_ref()
            .and_then(|u| u.primary_name())
            .or(uid)
            .map(str::to_string);
        let is_me = matches!((uid, my_user_id), (Some(u), Some(me)) if u == me);

        if let Some(&pos) = idx_map.get(rt) {
            let entry = &mut out[pos];
            entry.count += 1;
            entry.me_reacted |= is_me;
            if let Some(name) = uname {
                if !entry.users.contains(&name) {
                    entry.users.push(name);
                }
            }
        } else {
            let pos = out.len();
            idx_map.insert(rt.to_string(), pos);
            let users = uname.into_iter().collect();
            out.push(ReactionSummary {
                reaction_type: rt.to_string(),
                count: 1,
                me_reacted: is_me,
                users,
            });
        }
    }

    out
}

pub(crate) fn is_pure_system_noise(msg: &MessageItem) -> bool {
    msg.message_type != "message"
        && !msg.deleted
        && msg.body_plain.trim().is_empty()
        && msg.attachments.is_empty()
}

pub(crate) fn sort_messages_chronologically(messages: &mut [MessageItem]) {
    messages.sort_by(|a, b| {
        let ta = chrono::DateTime::parse_from_rfc3339(&a.created_at)
            .map(|dt| dt.timestamp_nanos_opt().unwrap_or_default());
        let tb = chrono::DateTime::parse_from_rfc3339(&b.created_at)
            .map(|dt| dt.timestamp_nanos_opt().unwrap_or_default());
        match (ta, tb) {
            (Ok(na), Ok(nb)) => na.cmp(&nb).then_with(|| a.msg_id.cmp(&b.msg_id)),
            _ => a
                .created_at
                .cmp(&b.created_at)
                .then_with(|| a.msg_id.cmp(&b.msg_id)),
        }
    });
}

pub(crate) fn truncate_to_newest(messages: &mut Vec<MessageItem>, limit: usize) {
    if limit > 0 && messages.len() > limit {
        let drop_count = messages.len() - limit;
        messages.drain(0..drop_count);
    }
}

fn format_system_event(detail: Option<&serde_json::Value>) -> Option<String> {
    let val = detail?;
    let odata_type = val
        .get("@odata.type")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let suffix = odata_type.rsplit('.').next().unwrap_or(odata_type);
    match suffix {
        "membersAddedEventMessageDetail" => Some("[System] Members added".to_string()),
        "membersDeletedEventMessageDetail" => {
            Some("[System] Members left or were removed".to_string())
        }
        "chatRenamedEventMessageDetail" => {
            let name = val
                .get("chatDisplayName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if name.is_empty() {
                Some("[System] Chat renamed".to_string())
            } else {
                Some(format!("[System] Chat renamed to '{name}'"))
            }
        }
        "channelRenamedEventMessageDetail" => {
            let name = val
                .get("channelDisplayName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if name.is_empty() {
                Some("[System] Channel renamed".to_string())
            } else {
                Some(format!("[System] Channel renamed to '{name}'"))
            }
        }
        "callStartedEventMessageDetail" => Some("[System] Call/meeting started".to_string()),
        "callEndedEventMessageDetail" => Some("[System] Call/meeting ended".to_string()),
        "teamRenamedEventMessageDetail" => Some("[System] Team renamed".to_string()),
        _ => None,
    }
}

fn extract_quote_from_html(html: &str) -> (Option<String>, Option<String>, Option<String>) {
    static BLOCKQUOTE_SEL: std::sync::LazyLock<Selector> = std::sync::LazyLock::new(|| {
        Selector::parse("blockquote[itemid]").expect("valid blockquote selector")
    });
    static STRONG_SEL: std::sync::LazyLock<Selector> =
        std::sync::LazyLock::new(|| Selector::parse("strong").expect("valid strong selector"));
    static P_SEL: std::sync::LazyLock<Selector> =
        std::sync::LazyLock::new(|| Selector::parse("p").expect("valid p selector"));

    if !html.contains("<blockquote") {
        return (None, None, None);
    }
    let frag = Html::parse_fragment(html);
    let Some(bq) = frag.select(&BLOCKQUOTE_SEL).next() else {
        return (None, None, None);
    };
    let item_id = bq
        .value()
        .attr("itemid")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let author = bq
        .select(&STRONG_SEL)
        .next()
        .map(|el| el.text().collect::<String>().trim().to_string())
        .filter(|s| !s.is_empty());

    let preview = bq
        .select(&P_SEL)
        .next()
        .map(|el| el.text().collect::<String>().trim().to_string())
        .filter(|s| !s.is_empty());

    (item_id, author, preview)
}

pub(crate) fn compare_rfc3339_gt(lhs: Option<&str>, rhs: Option<&str>) -> bool {
    let Some(l) = lhs.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let Some(r) = rhs.filter(|s| !s.trim().is_empty()) else {
        return true;
    };
    match (
        chrono::DateTime::parse_from_rfc3339(l),
        chrono::DateTime::parse_from_rfc3339(r),
    ) {
        (Ok(dl), Ok(dr)) => dl > dr,
        _ => l > r,
    }
}
