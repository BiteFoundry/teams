use anyhow::Result;
use bitefoundry_theme::TerminalColorTier;
use bitefoundry_tui_chrome::print_lines_with_pager;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use serde_json::json;

use super::{
    json_shape::{read_messages_json, thread_json},
    pagination::{clamp_limit, Page},
};
use crate::{
    cli::history::ReadMessagesResult,
    config::{self, AppConfig, Persona},
    models::{
        ConversationKind, ConversationSummary, MessageItem, TeamChannelError, TeamSummary,
        ThreadCoverage, ThreadView,
    },
    parser,
    safe_text::{sanitize_terminal_inline, sanitize_terminal_text},
    ui::{
        chat_view::{self, ChatRender},
        theme::Theme,
        thread_view,
    },
};

pub(in crate::cli) fn print_chats_output(
    chats: &[ConversationSummary],
    json_out: bool,
) -> Result<()> {
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "chats": chats }))?
        );
    } else if chats.is_empty() {
        println!("No chats to display.");
    } else {
        for c in chats {
            let unread = if c.unread_count > 0 {
                format!(" [unread:{}]", c.unread_count)
            } else {
                String::new()
            };
            let preview = c.last_msg_preview.as_deref().unwrap_or("");
            println!(
                "{}  [{}] {}{}  {}",
                c.conv_key,
                c.kind.as_str(),
                sanitize_terminal_inline(&c.title),
                unread,
                truncate_single_line(preview, 60)
            );
        }
    }
    Ok(())
}

pub(in crate::cli) fn print_teams_output(
    page: &Page<TeamSummary>,
    channel_errors: Option<&[TeamChannelError]>,
    json_out: bool,
) -> Result<()> {
    if json_out {
        let mut obj = json!({
            "teams": page.items,
            "returned": page.items.len(),
            "has_more": page.has_more,
            "next_cursor": page.next_cursor,
            "total": page.total,
        });
        if let Some(errors) = channel_errors {
            obj["channel_errors"] = json!(errors);
        }
        println!("{}", serde_json::to_string_pretty(&obj)?);
    } else if page.items.is_empty() {
        println!("No joined teams found.");
    } else {
        for team in &page.items {
            println!(
                "{} ({})",
                sanitize_terminal_inline(&team.display_name),
                team.id
            );
            for ch in &team.channels {
                println!(
                    "  - {} [{}] ({})",
                    sanitize_terminal_inline(&ch.display_name),
                    sanitize_terminal_inline(&ch.membership_type),
                    ch.conv_key()
                );
            }
        }
        if let Some(ref next) = page.next_cursor {
            println!(
                "(Showing {} of {} teams. Next page: --cursor {next})",
                page.items.len(),
                page.total
            );
        }
    }
    Ok(())
}

pub(in crate::cli) fn print_channels_output(
    team: &TeamSummary,
    page: &Page<crate::models::ChannelSummary>,
    json_out: bool,
) -> Result<()> {
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "team": { "id": team.id, "display_name": team.display_name },
                "channels": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
                "total": page.total,
            }))?
        );
    } else {
        println!(
            "# {} ({})",
            sanitize_terminal_inline(&team.display_name),
            team.id
        );
        for ch in &page.items {
            println!(
                "  {}  [{}]  {}",
                ch.conv_key(),
                sanitize_terminal_inline(&ch.membership_type),
                sanitize_terminal_inline(&ch.display_name)
            );
        }
        if let Some(ref next) = page.next_cursor {
            println!(
                "(Showing {} of {} channels. Next page: --cursor {next})",
                page.items.len(),
                page.total
            );
        }
    }
    Ok(())
}

pub(in crate::cli) struct ReadOutput {
    pub(in crate::cli) json: bool,
    pub(in crate::cli) compact: bool,
    /// Arguments to repeat in the --full hint, e.g. " --limit 30 --before c-msg-3 --offline".
    pub(in crate::cli) full_args: String,
    pub(in crate::cli) print_ansi: bool,
    pub(in crate::cli) use_pager: bool,
    pub(in crate::cli) theme_override: Option<String>,
}

pub(in crate::cli) struct PostOutput {
    pub(in crate::cli) json: bool,
    pub(in crate::cli) full: bool,
}

fn resolve_print_theme_and_tier(theme_override: Option<&str>) -> (Theme, TerminalColorTier) {
    let cfg = AppConfig::load();
    let cfg_dir = config::config_dir();
    let theme = Theme::resolve_theme(
        cfg.theme,
        cfg.theme_name.as_deref(),
        theme_override,
        &cfg_dir,
    );
    let tier = if theme.no_color {
        TerminalColorTier::NoColor
    } else {
        bitefoundry_theme::detect_terminal_tier()
    };
    (theme, tier)
}

fn detect_print_width() -> usize {
    ratatui::crossterm::terminal::size()
        .map(|(w, _)| usize::from(w))
        .unwrap_or(100)
        .clamp(40, 140)
}

/// Renders a conversation header and styled Ratatui message lines for `-p` / `--print` output.
pub(crate) fn render_conversation_print_lines(
    conv: &ConversationSummary,
    res: &ReadMessagesResult,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let header_title = sanitize_terminal_inline(&conv.title).into_owned();
    lines.push(Line::from(vec![
        Span::styled(
            format!("# {header_title}"),
            theme.accent_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" ({})", conv.conv_key), theme.muted_style()),
    ]));
    if res.messages.is_empty() {
        lines.push(Line::from(Span::styled(
            "(No messages)",
            theme.muted_style(),
        )));
    } else {
        let view = ChatRender {
            messages: &res.messages,
            is_channel: conv.kind == ConversationKind::Channel,
            selected_index: None,
        };
        let rendered = chat_view::build_lines_with_hyperlinks(&view, theme, width, false);
        lines.extend(rendered.into_iter().map(|rl| rl.line));
        if res.has_more {
            if let Some(ref next_before) = res.next_before {
                lines.push(Line::from(Span::styled(
                    format!(
                        "--- Load older messages: teams read \"{}\" --before {} ---",
                        conv.conv_key, next_before
                    ),
                    theme.muted_style(),
                )));
            }
        }
    }
    lines
}

/// Renders a channel thread header and styled Ratatui lines for `-p` / `--print` output.
pub(crate) fn render_thread_print_lines(
    conv: &ConversationSummary,
    thread: &ThreadView,
    coverage: ThreadCoverage,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let header_title = sanitize_terminal_inline(&conv.title).into_owned();
    lines.push(Line::from(vec![
        Span::styled(
            format!("# {header_title}"),
            theme.accent_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" ({}) — Thread {}", conv.conv_key, thread.root.msg_id),
            theme.muted_style(),
        ),
    ]));
    let rendered = thread_view::build_thread_lines(thread, None, theme, width, false);
    lines.extend(rendered.into_iter().map(|rl| rl.line));
    if coverage.has_more {
        let note = match coverage.reply_total {
            Some(total) => format!(
                "  (Showing the newest {} of {} replies. Raise --limit to read more.)",
                thread.replies.len(),
                total
            ),
            None => format!(
                "  (Showing the newest {} replies; more exist. Raise --limit, up to 1000, to read more.)",
                thread.replies.len()
            ),
        };
        lines.push(Line::from(Span::styled(note, theme.muted_style())));
    }
    lines
}

/// Formats a conversation to an ANSI SGR string quantized to `tier` (zero ESC bytes for `NoColor`).
#[cfg(test)]
pub(crate) fn format_conversation_ansi(
    conv: &ConversationSummary,
    res: &ReadMessagesResult,
    theme: &Theme,
    tier: TerminalColorTier,
    width: usize,
) -> String {
    let lines = render_conversation_print_lines(conv, res, theme, width);
    bitefoundry_tui_chrome::lines_to_ansi_string(&lines, tier)
}

pub(in crate::cli) fn format_full_args(
    limit: usize,
    before: Option<&str>,
    offline: bool,
) -> String {
    let mut out = format!(" --limit {}", clamp_limit(limit));
    if let Some(b) = before.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!(" --before {b}"));
    }
    if offline {
        out.push_str(" --offline");
    }
    out
}

pub(in crate::cli) fn print_read_output(
    conv: &ConversationSummary,
    res: &ReadMessagesResult,
    output: &ReadOutput,
) -> Result<()> {
    if output.json {
        let hint = output.compact.then(|| {
            format!(
                "{} read {} --json --full{}",
                Persona::detect().bin_name(),
                conv.conv_key,
                output.full_args
            )
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&read_messages_json(conv, res, hint.as_deref()))?
        );
    } else if output.print_ansi || output.use_pager {
        let (theme, tier) = resolve_print_theme_and_tier(output.theme_override.as_deref());
        let width = detect_print_width();
        let lines = render_conversation_print_lines(conv, res, &theme, width);
        print_lines_with_pager(&lines, tier, output.use_pager)?;
    } else {
        println!(
            "# {} ({})",
            sanitize_terminal_inline(&conv.title),
            conv.conv_key
        );
        if res.messages.is_empty() {
            println!("(No messages)");
        } else {
            for msg in &res.messages {
                print_message_line(msg, "");
            }
            if res.has_more {
                if let Some(ref next_before) = res.next_before {
                    println!(
                        "--- Load older messages: teams read \"{}\" --before {} ---",
                        conv.conv_key, next_before
                    );
                }
            }
        }
    }
    Ok(())
}

pub(in crate::cli) fn print_thread_output(
    conv: &ConversationSummary,
    thread: &ThreadView,
    coverage: ThreadCoverage,
    output: &ReadOutput,
) -> Result<()> {
    if output.json {
        let hint = output.compact.then(|| {
            format!(
                "{} thread {} {} --json --full{}",
                Persona::detect().bin_name(),
                conv.conv_key,
                thread.root.msg_id,
                output.full_args
            )
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&thread_json(conv, thread, coverage, hint.as_deref()))?
        );
    } else if output.print_ansi || output.use_pager {
        let (theme, tier) = resolve_print_theme_and_tier(output.theme_override.as_deref());
        let width = detect_print_width();
        let lines = render_thread_print_lines(conv, thread, coverage, &theme, width);
        print_lines_with_pager(&lines, tier, output.use_pager)?;
    } else {
        println!(
            "# {} ({}) — Thread {}",
            sanitize_terminal_inline(&conv.title),
            conv.conv_key,
            thread.root.msg_id
        );
        let mut display_root = thread.root.clone();
        display_root.reply_count = coverage.reply_total.unwrap_or(0);
        print_message_line(&display_root, "");
        if thread.replies.is_empty() {
            println!("  (No replies)");
        } else {
            for reply in &thread.replies {
                print_message_line(reply, "  ↳ ");
            }
        }
        if coverage.has_more {
            match coverage.reply_total {
                Some(total) => println!(
                    "  (Showing the newest {} of {} replies. Raise --limit to read more.)",
                    thread.replies.len(),
                    total
                ),
                None => println!(
                    "  (Showing the newest {} replies; more exist. Raise --limit, up to 1000, to read more.)",
                    thread.replies.len()
                ),
            }
        }
    }
    Ok(())
}

pub(in crate::cli) fn format_message_line(msg: &MessageItem, indent: &str) -> String {
    let author = sanitize_terminal_inline(&msg.author_name);
    if msg.deleted {
        let tag_str = if msg.reply_count > 0 {
            format!(" [💬 {}]", msg.reply_count)
        } else {
            String::new()
        };
        return format!(
            "{indent}[{}] {} ({}){tag_str}: (deleted message)",
            msg.created_at, author, msg.msg_id
        );
    }

    let attachments = crate::parser::effective_attachments(msg);
    let mut tags = Vec::new();
    if let Some(ref subj) = msg.subject {
        if !subj.trim().is_empty() {
            tags.push(format!(
                "[Subject: {}]",
                sanitize_terminal_inline(subj.trim())
            ));
        }
    }
    if msg.importance.eq_ignore_ascii_case("high") || msg.importance.eq_ignore_ascii_case("urgent")
    {
        tags.push(format!(
            "[Importance:{}]",
            sanitize_terminal_inline(&msg.importance)
        ));
    }
    if msg.reply_count > 0 {
        tags.push(format!("[💬 {}]", msg.reply_count));
    }
    if !attachments.is_empty() {
        let names: Vec<String> = attachments
            .iter()
            .filter(|a| !a.is_message_reference())
            .map(|a| {
                let raw = a.name.as_deref().unwrap_or(a.content_type.as_str());
                sanitize_terminal_inline(raw).into_owned()
            })
            .collect();
        if !names.is_empty() {
            tags.push(format!("[📎 {}]", names.join(", ")));
        }
    }
    if !msg.reactions.is_empty() {
        let reacts: Vec<String> = msg
            .reactions
            .iter()
            .map(|r| {
                format!(
                    "{} {}",
                    sanitize_terminal_inline(reaction_symbol(&r.reaction_type)),
                    r.count
                )
            })
            .collect();
        tags.push(format!("[{}]", reacts.join(" ")));
    }

    let raw_body = if msg.deleted {
        "(deleted message)".to_string()
    } else if !msg.body_plain.trim().is_empty() {
        msg.body_plain.trim().to_string()
    } else {
        parser::html_and_cards_to_plain(&msg.body_html, &attachments)
            .trim()
            .to_string()
    };
    let body = sanitize_terminal_text(&raw_body);

    let quote = match (&msg.reply_to_author, &msg.reply_to_preview) {
        (Some(quote_author), Some(prev)) => format!(
            " ↩ {}: {}",
            sanitize_terminal_inline(quote_author),
            truncate_single_line(prev, 40)
        ),
        _ => String::new(),
    };

    let tag_str = if tags.is_empty() {
        String::new()
    } else {
        format!(" {}", tags.join(" "))
    };

    format!(
        "{indent}[{}] {} ({}){quote}{tag_str}: {}",
        msg.created_at, author, msg.msg_id, body
    )
}

pub(in crate::cli) fn print_message_line(msg: &MessageItem, indent: &str) {
    println!("{}", format_message_line(msg, indent));
}

pub(in crate::cli) fn reaction_symbol(reaction_type: &str) -> &str {
    match reaction_type {
        "like" => "👍",
        "heart" => "❤️",
        "laugh" => "😄",
        "surprised" => "😮",
        "sad" => "😢",
        "angry" => "😡",
        other => other,
    }
}

pub(in crate::cli) fn format_unix_ts(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| ts.to_string())
}

pub(in crate::cli) fn truncate_single_line(input: &str, max_chars: usize) -> String {
    let sanitized = sanitize_terminal_inline(input);
    let trimmed = sanitized.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}
