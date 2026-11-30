//! Hosted-content/attachment resolution, reaction emojis, date/time formatting, and truncation.

use chrono::{DateTime, Datelike, Local};
use unicode_width::UnicodeWidthChar;

use crate::models::AttachmentInfo;

fn extract_hosted_content_id(src: &str) -> Option<&str> {
    let idx = src.find("hostedContents/")?;
    if idx > 0 && src.as_bytes()[idx - 1] != b'/' {
        return None;
    }
    let rest = &src[idx + "hostedContents/".len()..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let seg = &rest[..end];
    if seg.is_empty() {
        None
    } else {
        Some(seg)
    }
}

pub(in crate::ui::chat_view) fn resolve_attachment_index(
    attachments: &[AttachmentInfo],
    id: Option<&str>,
    src: Option<&str>,
) -> Option<usize> {
    if let Some(id) = id {
        if let Some(pos) = attachments.iter().position(|a| a.id == id) {
            return Some(pos);
        }
    }
    if let Some(src) = src {
        if let Some(pos) = attachments
            .iter()
            .position(|a| a.content_url.as_deref() == Some(src))
        {
            return Some(pos);
        }
        if let Some(seg) = extract_hosted_content_id(src) {
            let hosted_id = format!("hosted:{seg}");
            if let Some(pos) = attachments.iter().position(|a| {
                a.id == hosted_id
                    || a.content_url.as_deref().and_then(extract_hosted_content_id) == Some(seg)
            }) {
                return Some(pos);
            }
        }
    }
    None
}

pub fn reaction_emoji(reaction_type: &str) -> &str {
    match reaction_type {
        "like" => "👍",
        "heart" => "❤️",
        "laugh" => "😆",
        "surprised" => "😮",
        "sad" => "😢",
        "angry" => "😡",
        other => other,
    }
}

pub fn hyperlinks_enabled() -> bool {
    match std::env::var("TEAMS_HYPERLINKS") {
        Ok(value) => {
            let value = value.trim().to_ascii_lowercase();
            !matches!(value.as_str(), "0" | "false" | "off" | "no")
        }
        Err(_) => true,
    }
}

pub fn format_date_key(iso: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
        return dt.with_timezone(&Local).format("%Y-%m-%d").to_string();
    }
    iso.get(..10).unwrap_or(iso).to_string()
}

pub fn format_date(iso: &str) -> String {
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
        let local = dt.with_timezone(&Local);
        let today = Local::now().date_naive();
        let date = local.date_naive();
        if date == today {
            return format!("Today · {}", local.format("%m-%d"));
        }
        if Some(date) == today.pred_opt() {
            return format!("Yesterday · {}", local.format("%m-%d"));
        }
        let wd = WEEKDAYS[local.weekday().num_days_from_monday() as usize];
        return format!("{} ({wd})", local.format("%Y-%m-%d"));
    }
    iso.get(..10).unwrap_or(iso).to_string()
}

pub fn format_time(iso: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
        return dt.with_timezone(&Local).format("%H:%M").to_string();
    }
    iso.get(11..16).unwrap_or("--:--").to_string()
}

pub fn truncate(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}
