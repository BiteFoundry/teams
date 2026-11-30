//! Rich block/span rendering, wrapping, mention matching, reactions, and date/time formatting.

use chrono::{DateTime, Datelike, Local};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    models::{AttachmentInfo, MentionInfo, RichBlock, RichSpan},
    ui::{hitmap::HitTarget, theme::Theme},
};

use super::{
    selection::{apply_selection_to_lines, line_display_width},
    RenderedLine,
};

/// Shared `RichBlock` renderer used by Teams chat and thread views.
#[allow(clippy::too_many_arguments)]
pub fn render_rich_blocks(
    out: &mut Vec<RenderedLine>,
    blocks: &[RichBlock],
    indent: &str,
    selected: bool,
    target: Option<HitTarget>,
    theme: &Theme,
    width: usize,
    _hyperlinks: bool,
) {
    let start = out.len();
    render_rich_blocks_inner(
        out,
        blocks,
        indent,
        target,
        theme,
        width,
        "",
        None,
        &[],
        false,
    );
    if selected && out.len() > start {
        if let Some(HitTarget::Message { scope, msg_index }) = target {
            apply_selection_to_lines(&mut out[start..], scope, msg_index, width, theme, false);
        } else if !theme.no_color && theme.bg_selected != Color::Reset {
            for r in &mut out[start..] {
                for s in &mut r.line.spans {
                    if s.style.bg.is_none() || s.style.bg == Some(Color::Reset) {
                        s.style = s.style.bg(theme.bg_selected);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_rich_blocks_inner(
    out: &mut Vec<RenderedLine>,
    blocks: &[RichBlock],
    indent: &str,
    target: Option<HitTarget>,
    theme: &Theme,
    width: usize,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
    show_hrefs: bool,
) {
    let indent_w = UnicodeWidthStr::width(indent);
    let body_w = width.saturating_sub(indent_w).max(6);
    let mut push_line = |line: Line<'static>| {
        if let Some(t) = target {
            out.push(RenderedLine::clickable(line, t));
        } else {
            out.push(RenderedLine::plain(line));
        }
    };

    for block in blocks {
        match block {
            RichBlock::Paragraph(spans) => {
                let wrapped = wrap_rich_spans(
                    spans,
                    body_w,
                    theme,
                    my_user_id,
                    my_display_name,
                    mentions,
                    show_hrefs,
                );
                for line_spans in wrapped {
                    let mut full = if indent.is_empty() {
                        Vec::new()
                    } else {
                        vec![Span::raw(indent.to_string())]
                    };
                    full.extend(line_spans);
                    push_line(Line::from(full));
                }
            }
            RichBlock::Heading { level, spans } => {
                let prefix = match level {
                    1 => "# ",
                    2 => "## ",
                    _ => "### ",
                };
                let wrapped = wrap_rich_spans(
                    spans,
                    body_w.saturating_sub(prefix.len()),
                    theme,
                    my_user_id,
                    my_display_name,
                    mentions,
                    show_hrefs,
                );
                for (i, line_spans) in wrapped.into_iter().enumerate() {
                    let mut full = vec![Span::styled(
                        if i == 0 {
                            format!("{indent}{prefix}")
                        } else {
                            format!("{indent}{}", " ".repeat(prefix.len()))
                        },
                        theme.accent_style().add_modifier(Modifier::BOLD),
                    )];
                    for s in line_spans {
                        full.push(Span::styled(
                            s.content.into_owned(),
                            s.style.add_modifier(Modifier::BOLD),
                        ));
                    }
                    push_line(Line::from(full));
                }
            }
            RichBlock::Quote(spans) => {
                let wrapped = wrap_rich_spans(
                    spans,
                    body_w.saturating_sub(2),
                    theme,
                    my_user_id,
                    my_display_name,
                    mentions,
                    show_hrefs,
                );
                for line_spans in wrapped {
                    let mut full = Vec::new();
                    if !indent.is_empty() {
                        full.push(Span::raw(indent.to_string()));
                    }
                    full.push(Span::styled("│ ", theme.quote_style()));
                    for s in line_spans {
                        full.push(Span::styled(s.content.into_owned(), theme.quote_style()));
                    }
                    push_line(Line::from(full));
                }
            }
            RichBlock::CodeBlock { lang, code } => {
                let code_bg = if theme.no_color || theme.bg_code == Color::Reset {
                    None
                } else {
                    Some(theme.bg_code)
                };
                let header_text = match lang.as_deref().filter(|l| !l.is_empty()) {
                    Some(l) => format!("┌─ {l}"),
                    None => "┌─ code".to_string(),
                };
                let header_trunc = truncate(&header_text, body_w);
                let header_style = match code_bg {
                    Some(bg) => Style::default().fg(theme.fg_muted).bg(bg),
                    None => theme.muted_style(),
                };
                let mut top_spans = Vec::new();
                if !indent.is_empty() {
                    top_spans.push(Span::raw(indent.to_string()));
                }
                top_spans.push(Span::styled(header_trunc.clone(), header_style));
                if let Some(bg) = code_bg {
                    let used = UnicodeWidthStr::width(header_trunc.as_str());
                    if used < body_w {
                        top_spans.push(Span::styled(
                            " ".repeat(body_w - used),
                            Style::default().bg(bg),
                        ));
                    }
                }
                push_line(Line::from(top_spans));

                let code_prefix = [Span::styled("│ ", header_style)];
                let code_style = theme.code_style();
                for raw_line in code.lines() {
                    let wrapped = bitefoundry_html::layout::wrap_styled_spans(
                        &[Span::styled(raw_line.to_string(), code_style)],
                        body_w,
                        bitefoundry_html::layout::WrapPrefix {
                            first: &code_prefix,
                            cont: &code_prefix,
                        },
                    );
                    for line in wrapped {
                        let used = line_display_width(&line);
                        let mut code_spans = Vec::new();
                        if !indent.is_empty() {
                            code_spans.push(Span::raw(indent.to_string()));
                        }
                        code_spans.extend(line.spans);
                        if let Some(bg) = code_bg {
                            if used < body_w {
                                code_spans.push(Span::styled(
                                    " ".repeat(body_w - used),
                                    Style::default().bg(bg),
                                ));
                            }
                        }
                        push_line(Line::from(code_spans));
                    }
                }

                let mut bot_spans = Vec::new();
                if !indent.is_empty() {
                    bot_spans.push(Span::raw(indent.to_string()));
                }
                bot_spans.push(Span::styled("└─", header_style));
                if let Some(bg) = code_bg {
                    if body_w > 2 {
                        bot_spans.push(Span::styled(
                            " ".repeat(body_w - 2),
                            Style::default().bg(bg),
                        ));
                    }
                }
                push_line(Line::from(bot_spans));
            }
            RichBlock::BulletList(items) => {
                for item in items {
                    let wrapped = wrap_rich_spans(
                        item,
                        body_w.saturating_sub(2),
                        theme,
                        my_user_id,
                        my_display_name,
                        mentions,
                        show_hrefs,
                    );
                    for (i, line_spans) in wrapped.into_iter().enumerate() {
                        let mut full = Vec::new();
                        if !indent.is_empty() {
                            full.push(Span::raw(indent.to_string()));
                        }
                        full.push(Span::styled(
                            if i == 0 { "• " } else { "  " },
                            theme.accent_style(),
                        ));
                        full.extend(line_spans);
                        push_line(Line::from(full));
                    }
                }
            }
            RichBlock::Card {
                title,
                subtitle,
                facts,
                body_lines,
                actions,
            } => {
                let card_bg = if theme.no_color || theme.bg_card == Color::Reset {
                    None
                } else {
                    Some(theme.bg_card)
                };
                let bar_style = match card_bg {
                    Some(bg) => Style::default().fg(theme.accent).bg(bg),
                    None => theme.accent_style(),
                };
                let bar_prefix = [Span::styled("┃ ", bar_style)];
                let push_card_spans =
                    |push: &mut dyn FnMut(Line<'static>), styled_spans: &[Span<'static>]| {
                        let wrapped = bitefoundry_html::wrap_styled_spans(
                            styled_spans,
                            body_w,
                            bitefoundry_html::WrapPrefix {
                                first: &bar_prefix,
                                cont: &bar_prefix,
                            },
                        );
                        for line in wrapped {
                            let used: usize = line
                                .spans
                                .iter()
                                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                                .sum();
                            let mut spans = Vec::new();
                            if !indent.is_empty() {
                                spans.push(Span::raw(indent.to_string()));
                            }
                            spans.extend(line.spans);
                            if let Some(bg) = card_bg {
                                if used < body_w {
                                    spans.push(Span::styled(
                                        " ".repeat(body_w - used),
                                        Style::default().bg(bg),
                                    ));
                                }
                            }
                            push(Line::from(spans));
                        }
                    };

                let card_title = title.as_deref().unwrap_or("Adaptive Card");
                let mut t_style = Style::default().add_modifier(Modifier::BOLD);
                if let Some(bg) = card_bg {
                    t_style = t_style.fg(theme.fg_primary).bg(bg);
                }
                let title_rich = crate::parser::card_in::parse_card_markdown_spans(card_title);
                let title_spans = if title_rich.is_empty() {
                    vec![Span::styled(card_title.to_string(), t_style)]
                } else {
                    card_rich_to_spans(&title_rich, t_style, card_bg, theme, show_hrefs)
                };
                push_card_spans(&mut push_line, &title_spans);

                if let Some(sub) = subtitle {
                    let s_style = match card_bg {
                        Some(bg) => Style::default().fg(theme.fg_muted).bg(bg),
                        None => theme.muted_style(),
                    };
                    let sub_rich = crate::parser::card_in::parse_card_markdown_spans(sub);
                    let sub_spans = if sub_rich.is_empty() {
                        vec![Span::styled(sub.clone(), s_style)]
                    } else {
                        card_rich_to_spans(&sub_rich, s_style, card_bg, theme, show_hrefs)
                    };
                    push_card_spans(&mut push_line, &sub_spans);
                }
                for (k, v) in facts {
                    let f_style = match card_bg {
                        Some(bg) => Style::default().fg(theme.fg_secondary).bg(bg),
                        None => Style::default(),
                    };
                    let key_style = f_style.add_modifier(Modifier::BOLD);
                    let mut fact_spans: Vec<Span<'static>> = Vec::new();
                    if !k.trim().is_empty() {
                        let k_rich = crate::parser::card_in::parse_card_markdown_spans(k);
                        if k_rich.is_empty() {
                            fact_spans.push(Span::styled(k.clone(), key_style));
                        } else {
                            fact_spans.extend(card_rich_to_spans(
                                &k_rich, key_style, card_bg, theme, show_hrefs,
                            ));
                        }
                        fact_spans.push(Span::styled(": ", f_style));
                    }
                    let v_rich = crate::parser::card_in::parse_card_markdown_spans(v);
                    if v_rich.is_empty() {
                        fact_spans.push(Span::styled(v.clone(), f_style));
                    } else {
                        fact_spans.extend(card_rich_to_spans(
                            &v_rich, f_style, card_bg, theme, show_hrefs,
                        ));
                    }
                    push_card_spans(&mut push_line, &fact_spans);
                }
                for bl in body_lines {
                    let b_style = match card_bg {
                        Some(bg) => Style::default().fg(theme.fg_primary).bg(bg),
                        None => Style::default(),
                    };
                    let bl_rich = crate::parser::card_in::parse_card_markdown_spans(bl);
                    let bl_spans = if bl_rich.is_empty() {
                        vec![Span::styled(bl.clone(), b_style)]
                    } else {
                        card_rich_to_spans(&bl_rich, b_style, card_bg, theme, show_hrefs)
                    };
                    push_card_spans(&mut push_line, &bl_spans);
                }
                for (label, url) in actions {
                    let link_label =
                        if show_hrefs && !url.trim().is_empty() && !label.contains(url.trim()) {
                            format!("[{label}] ({})", url.trim())
                        } else {
                            format!("[{label}]")
                        };
                    let a_style = match card_bg {
                        Some(bg) => Style::default()
                            .fg(theme.accent)
                            .bg(bg)
                            .add_modifier(Modifier::UNDERLINED),
                        None => theme.accent_style().add_modifier(Modifier::UNDERLINED),
                    };
                    push_card_spans(&mut push_line, &[Span::styled(link_label, a_style)]);
                }
            }
            RichBlock::AttachmentChip { .. } | RichBlock::InlineImageChip { .. } => {}
        }
    }
}

pub(super) fn extract_hosted_content_id(src: &str) -> Option<&str> {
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

pub(super) fn resolve_attachment_index(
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

pub(super) fn is_mention_for_me(
    mention_text: &str,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
) -> bool {
    let bare = mention_text.trim().trim_start_matches('@').trim();
    if bare.is_empty() {
        return false;
    }
    if !my_user_id.is_empty()
        && mentions
            .iter()
            .any(|m| m.user_id == my_user_id && m.display_name.trim().eq_ignore_ascii_case(bare))
    {
        return true;
    }
    if let Some(dn) = my_display_name.map(str::trim).filter(|s| !s.is_empty()) {
        if dn.eq_ignore_ascii_case(bare) {
            return true;
        }
    }
    false
}

pub(super) fn card_rich_to_spans(
    rich: &[RichSpan],
    base_style: Style,
    card_bg: Option<Color>,
    theme: &Theme,
    show_hrefs: bool,
) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(rich.len());
    for piece in rich {
        let mut style = base_style;
        if piece.style.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if piece.style.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if piece.style.strike {
            style = style.add_modifier(Modifier::CROSSED_OUT);
        }
        if piece.style.underline {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        if piece.style.code {
            style = theme.code_style();
            if style.bg.is_none() || style.bg == Some(Color::Reset) {
                if let Some(bg) = card_bg {
                    style = style.bg(bg);
                }
            }
        }
        if piece.style.link_url.is_some() {
            style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
        }
        out.push(Span::styled(piece.text.clone(), style));
        if show_hrefs {
            if let Some(url) = piece
                .style
                .link_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                let label_trimmed = piece.text.trim();
                if !label_trimmed.eq_ignore_ascii_case(url) && !label_trimmed.contains(url) {
                    let muted = match card_bg {
                        Some(bg) => theme.muted_style().bg(bg),
                        None => theme.muted_style(),
                    };
                    out.push(Span::styled(format!(" ({url})"), muted));
                }
            }
        }
    }
    out
}

pub(super) fn span_style(
    s: &RichSpan,
    theme: &Theme,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
) -> Style {
    let mut style = Style::default();
    if s.style.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if s.style.italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if s.style.strike {
        style = style.add_modifier(Modifier::CROSSED_OUT);
    }
    if s.style.underline {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if s.style.code {
        style = theme.code_style();
    }
    if s.style.mention {
        if is_mention_for_me(&s.text, my_user_id, my_display_name, mentions) {
            style = if theme.no_color {
                style.add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                style
                    .fg(theme.fg_mention_me)
                    .bg(theme.bg_mention_me)
                    .add_modifier(Modifier::BOLD)
            };
        } else {
            style = style.fg(theme.unread).add_modifier(Modifier::BOLD);
        }
    }
    if s.style.link_url.is_some() {
        style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
    }
    style
}

pub(super) fn wrap_rich_spans(
    rich: &[RichSpan],
    width: usize,
    theme: &Theme,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
    show_hrefs: bool,
) -> Vec<Vec<Span<'static>>> {
    let limit = width.max(1);
    let mut styled: Vec<Span<'static>> = Vec::with_capacity(rich.len());
    for piece in rich {
        let style = span_style(piece, theme, my_user_id, my_display_name, mentions);
        styled.push(Span::styled(piece.text.clone(), style));

        if show_hrefs {
            if let Some(url) = piece
                .style
                .link_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                let label_trimmed = piece.text.trim();
                if !label_trimmed.eq_ignore_ascii_case(url) && !label_trimmed.contains(url) {
                    styled.push(Span::styled(format!(" ({url})"), theme.muted_style()));
                }
            }
        }
    }

    bitefoundry_html::layout::wrap_styled_spans(
        &styled,
        limit,
        bitefoundry_html::layout::WrapPrefix::empty(),
    )
    .into_iter()
    .map(|line| line.spans)
    .collect()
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
