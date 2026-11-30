//! Per-message cozy and compact card/row rendering (headers, badges, reactions, thread pills).

use std::collections::HashMap;

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use smallvec::{smallvec, SmallVec};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    img_preview::RenderedTerminalImage,
    models::{MessageItem, PresenceStatus},
    ui::{
        hitmap::{HitTarget, MessageScope},
        theme::Theme,
    },
};

use super::{
    body::{render_message_body_and_attachments, BodyBlockCtx},
    rich_text::{format_time, reaction_emoji, truncate},
    selection::{apply_selection_to_lines, line_display_width},
    RenderedLine,
};

pub(crate) struct MessageRenderCtx<'a> {
    pub scope: MessageScope,
    pub is_channel: bool,
    pub density: DensityMode,
    pub is_grouped: bool,
    pub selected: bool,
    pub theme: &'a Theme,
    pub width: usize,
    pub my_user_id: &'a str,
    pub my_display_name: Option<&'a str>,
    pub presences: Option<&'a HashMap<String, PresenceStatus>>,
    pub my_presence: Option<&'a PresenceStatus>,
    pub image_cache: Option<&'a HashMap<String, RenderedTerminalImage>>,
    pub thumb_dims: (u16, u16),
    pub cell_px: (u16, u16),
    pub show_hrefs: bool,
}

/// Renders a single `MessageItem` into `RenderedLine`s. Shared by `chat_view` and `thread_view`.
pub(crate) fn render_message_item_with_ctx(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    ctx: &MessageRenderCtx<'_>,
) {
    let start_idx = out.len();
    match ctx.density {
        DensityMode::Cozy => render_message_cozy(out, msg, msg_index, ctx),
        DensityMode::Compact => render_message_compact(out, msg, msg_index, ctx),
    }

    if ctx.selected && out.len() > start_idx {
        let show_thread_action =
            ctx.is_channel && ctx.scope == MessageScope::Chat && msg.parent_msg_id.is_none();
        apply_selection_to_lines(
            &mut out[start_idx..],
            ctx.scope,
            msg_index,
            ctx.width,
            ctx.theme,
            show_thread_action,
        );
    }
}

pub(super) fn author_name_style(msg: &MessageItem, theme: &Theme) -> Style {
    if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else if msg.is_me {
        Style::default().fg(theme.own).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.author(&msg.author_name))
            .add_modifier(Modifier::BOLD)
    }
}

pub(super) fn resolve_author_presence<'a>(
    msg: &MessageItem,
    ctx: &'a MessageRenderCtx<'a>,
) -> Option<&'a str> {
    if msg.is_me {
        if let Some(p) = ctx.my_presence {
            return Some(p.availability.as_str());
        }
    }
    msg.author_id
        .as_deref()
        .and_then(|id| ctx.presences.and_then(|m| m.get(id)))
        .map(|p| p.availability.as_str())
}

pub(super) fn render_message_cozy(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    ctx: &MessageRenderCtx<'_>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let target = HitTarget::Message {
        scope: ctx.scope,
        msg_index,
    };

    // Group start header: <2-col gutter><presence/dot> <Author>  <HH:MM> [badges]
    if !ctx.is_grouped {
        let time = format_time(&msg.created_at);
        let author_style = author_name_style(msg, theme);
        let (dot, dot_color) = match resolve_author_presence(msg, ctx) {
            Some(avail) => theme.presence_indicator(Some(avail)),
            None => {
                let c = if msg.is_me {
                    theme.own
                } else {
                    theme.author(&msg.author_name)
                };
                ("●", c)
            }
        };
        let dot_prefix = format!("{dot} ");
        let dot_style = if theme.no_color {
            Style::default()
        } else {
            Style::default().fg(dot_color)
        };

        let mut suffix_spans = vec![Span::styled(format!("  {time}"), theme.muted_style())];
        if msg.importance.eq_ignore_ascii_case("urgent") {
            suffix_spans.push(Span::styled(
                " [URGENT]",
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD),
            ));
        } else if msg.importance.eq_ignore_ascii_case("high") {
            suffix_spans.push(Span::styled(
                " [IMPORTANT]",
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if msg.last_modified_at.is_some() && !msg.deleted {
            suffix_spans.push(Span::styled(" (edited)", theme.muted_style()));
        }

        let prefix_w = 2 + UnicodeWidthStr::width(dot_prefix.as_str());
        let suffix_w: usize = suffix_spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let author_budget = width.saturating_sub(prefix_w + suffix_w);
        let author_display = if UnicodeWidthStr::width(msg.author_name.as_str()) <= author_budget {
            msg.author_name.clone()
        } else if author_budget >= 2 {
            format!("{}…", truncate(&msg.author_name, author_budget - 1))
        } else {
            truncate(&msg.author_name, author_budget)
        };

        let mut header_spans = vec![
            Span::raw("  "),
            Span::styled(dot_prefix, dot_style),
            Span::styled(author_display, author_style),
        ];
        header_spans.extend(suffix_spans);
        out.push(RenderedLine::clickable(Line::from(header_spans), target));
    }

    // Channel root post subject renders BELOW the author header (indented 4 cols, wrapped losslessly)
    if let Some(subject) = msg.subject.as_deref().filter(|s| !s.trim().is_empty()) {
        let first_prefix = [Span::raw("  "), Span::styled("  ◆ ", theme.subject_style())];
        let cont_prefix = [Span::raw("  "), Span::raw("    ")];
        let wrapped = bitefoundry_html::layout::wrap_styled_spans(
            &[Span::styled(subject.to_string(), theme.subject_style())],
            width,
            bitefoundry_html::layout::WrapPrefix {
                first: &first_prefix,
                cont: &cont_prefix,
            },
        );
        for line in wrapped {
            out.push(RenderedLine::clickable(line, target));
        }
    }

    // Quoted reply banner (indented 4 cols)
    if msg.reply_to_author.is_some() || msg.reply_to_preview.is_some() {
        let author = msg.reply_to_author.as_deref().unwrap_or("Reply");
        let preview = msg
            .reply_to_preview
            .as_deref()
            .unwrap_or("")
            .replace(['\n', '\r'], " ");
        let prefix = format!("▎ {author}: \"");
        let prefix_w = UnicodeWidthStr::width(prefix.as_str());
        let avail = width.saturating_sub(4 + prefix_w + 1);
        let raw_banner = format!("  {prefix}{}\"", truncate(&preview, avail));
        let banner = truncate(&raw_banner, width.saturating_sub(2));
        out.push(RenderedLine::clickable(
            Line::from(vec![
                Span::raw("  "),
                Span::styled(banner, theme.quote_style()),
            ]),
            target,
        ));
    }

    if msg.deleted {
        out.push(RenderedLine::clickable(
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "  ⊘ Message deleted",
                    theme.muted_style().add_modifier(Modifier::ITALIC),
                ),
            ]),
            target,
        ));
        return;
    }

    let indent = "    ";
    let body_ctx = BodyBlockCtx {
        indent,
        indent_col: 4,
        theme,
        width,
        my_user_id: ctx.my_user_id,
        my_display_name: ctx.my_display_name,
        mentions: &msg.mentions,
        scope: ctx.scope,
        msg_index,
        target,
        image_cache: ctx.image_cache,
        thumb_dims: ctx.thumb_dims,
        cell_px: ctx.cell_px,
        show_hrefs: ctx.show_hrefs,
    };
    render_message_body_and_attachments(out, msg, &body_ctx);

    // Reaction badges row(s) (`    [👍 2] [❤️ 1]`) — flow-wrapped across lines
    if !msg.reactions.is_empty() {
        let mut spans = vec![Span::raw("    ")];
        let mut inline_targets: SmallVec<[(u16, u16, HitTarget); 2]> = SmallVec::new();
        let mut col = 4u16;
        for (r_idx, r) in msg.reactions.iter().enumerate() {
            let emoji = reaction_emoji(&r.reaction_type);
            let badge = format!("[{emoji} {}]", r.count);
            let badge_w = UnicodeWidthStr::width(badge.as_str()) as u16;
            let gap = if col > 4 { 1u16 } else { 0u16 };
            if col > 4 && (col as usize) + (gap as usize) + (badge_w as usize) > width {
                out.push(RenderedLine::with_inline(
                    Line::from(std::mem::replace(&mut spans, vec![Span::raw("    ")])),
                    Some(target),
                    std::mem::take(&mut inline_targets),
                ));
                col = 4;
            }
            if col > 4 {
                spans.push(Span::raw(" "));
                col += 1;
            }
            let max_badge_w = width.saturating_sub(col as usize);
            let fitted = if (badge_w as usize) > max_badge_w && max_badge_w > 0 {
                truncate(&badge, max_badge_w)
            } else {
                badge
            };
            let fitted_w = UnicodeWidthStr::width(fitted.as_str()) as u16;
            spans.push(Span::styled(fitted, theme.reaction_style(r.me_reacted)));
            inline_targets.push((
                col,
                fitted_w,
                HitTarget::Reaction {
                    scope: ctx.scope,
                    msg_index,
                    reaction_index: r_idx,
                },
            ));
            col += fitted_w;
        }
        if col > 4 {
            out.push(RenderedLine::with_inline(
                Line::from(spans),
                Some(target),
                inline_targets,
            ));
        }
    }

    // Quiet Thread Pill: render ONLY when reply_count > 0
    if ctx.is_channel
        && ctx.scope == MessageScope::Chat
        && msg.parent_msg_id.is_none()
        && msg.reply_count > 0
    {
        let label = if msg.reply_count == 1 {
            "    ↳ 1 reply · Enter to open".to_string()
        } else {
            format!("    ↳ {} replies · Enter to open", msg.reply_count)
        };
        let trunc = truncate(&label, width);
        let label_w = UnicodeWidthStr::width(trunc.trim_start()) as u16;
        out.push(RenderedLine::with_inline(
            Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    trunc.strip_prefix("    ").unwrap_or(&trunc).to_string(),
                    theme.accent_style(),
                ),
            ]),
            Some(target),
            smallvec![(4, label_w, HitTarget::OpenThread { msg_index })],
        ));
    }
}

pub(super) fn format_compact_author(name: &str, width: usize) -> String {
    let name_w = UnicodeWidthStr::width(name);
    if name_w <= width {
        format!("{}{name}", " ".repeat(width - name_w))
    } else if width >= 2 {
        let trunc = truncate(name, width - 1);
        let trunc_w = UnicodeWidthStr::width(trunc.as_str()) + 1;
        format!("{}{trunc}…", " ".repeat(width.saturating_sub(trunc_w)))
    } else {
        truncate(name, width)
    }
}

pub(super) fn render_message_compact(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    ctx: &MessageRenderCtx<'_>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let content_w = width.saturating_sub(22).max(6);
    let target = HitTarget::Message {
        scope: ctx.scope,
        msg_index,
    };

    let mut content_lines: Vec<RenderedLine> = Vec::new();
    let mut last_is_appendable = false;

    if msg.deleted {
        content_lines.push(RenderedLine::plain(Line::from(Span::styled(
            truncate("⊘ Message deleted", content_w),
            theme.muted_style().add_modifier(Modifier::ITALIC),
        ))));
    } else {
        if msg.importance.eq_ignore_ascii_case("urgent") {
            content_lines.push(RenderedLine::plain(Line::from(Span::styled(
                "[URGENT]",
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD),
            ))));
        } else if msg.importance.eq_ignore_ascii_case("high") {
            content_lines.push(RenderedLine::plain(Line::from(Span::styled(
                "[IMPORTANT]",
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ))));
        }

        if let Some(subject) = msg.subject.as_deref().filter(|s| !s.trim().is_empty()) {
            let first_prefix = [Span::styled("◆ ", theme.subject_style())];
            let cont_prefix = [Span::raw("  ")];
            let wrapped = bitefoundry_html::layout::wrap_styled_spans(
                &[Span::styled(subject.to_string(), theme.subject_style())],
                content_w,
                bitefoundry_html::layout::WrapPrefix {
                    first: &first_prefix,
                    cont: &cont_prefix,
                },
            );
            for line in wrapped {
                content_lines.push(RenderedLine::plain(line));
            }
            last_is_appendable = true;
        }

        if msg.reply_to_author.is_some() || msg.reply_to_preview.is_some() {
            let author = msg.reply_to_author.as_deref().unwrap_or("Reply");
            let preview = msg
                .reply_to_preview
                .as_deref()
                .unwrap_or("")
                .replace(['\n', '\r'], " ");
            let prefix = format!("▎ {author}: \"");
            let prefix_w = UnicodeWidthStr::width(prefix.as_str());
            let avail = content_w.saturating_sub(prefix_w + 1);
            content_lines.push(RenderedLine::plain(Line::from(Span::styled(
                format!("{prefix}{}\"", truncate(&preview, avail)),
                theme.quote_style(),
            ))));
            last_is_appendable = true;
        }

        let before_body = content_lines.len();
        let body_ctx = BodyBlockCtx {
            indent: "",
            indent_col: 0,
            theme,
            width: content_w,
            my_user_id: ctx.my_user_id,
            my_display_name: ctx.my_display_name,
            mentions: &msg.mentions,
            scope: ctx.scope,
            msg_index,
            target,
            image_cache: ctx.image_cache,
            thumb_dims: ctx.thumb_dims,
            cell_px: ctx.cell_px,
            show_hrefs: ctx.show_hrefs,
        };
        let ended_with_plain_text =
            render_message_body_and_attachments(&mut content_lines, msg, &body_ctx);
        if content_lines.len() > before_body {
            last_is_appendable = ended_with_plain_text;
        }

        if msg.last_modified_at.is_some() {
            let edited_span = Span::styled(" (edited)", theme.muted_style());
            let edited_w = UnicodeWidthStr::width(" (edited)");
            if last_is_appendable {
                if let Some(last) = content_lines.last_mut() {
                    let lw = line_display_width(&last.line);
                    if lw + edited_w <= content_w {
                        last.line.spans.push(edited_span);
                    } else {
                        content_lines.push(RenderedLine::plain(Line::from(Span::styled(
                            "(edited)",
                            theme.muted_style(),
                        ))));
                    }
                }
            } else {
                content_lines.push(RenderedLine::plain(Line::from(Span::styled(
                    "(edited)",
                    theme.muted_style(),
                ))));
            }
        }

        // Compact suffix: `[👍2] [❤️1] · ↳ 4` (flow-wrapped so `↳ N` never disappears)
        type SuffixRow = (
            Vec<Span<'static>>,
            SmallVec<[(u16, u16, HitTarget); 2]>,
            u16,
        );
        let mut suffix_rows: Vec<SuffixRow> = Vec::new();
        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_targets: SmallVec<[(u16, u16, HitTarget); 2]> = SmallVec::new();
        let mut scol = 0u16;

        for (r_idx, r) in msg.reactions.iter().enumerate() {
            let emoji = reaction_emoji(&r.reaction_type);
            let badge = format!("[{emoji}{}]", r.count);
            let bw = UnicodeWidthStr::width(badge.as_str()) as u16;
            let gap = if scol > 0 { 1u16 } else { 0u16 };
            if scol > 0 && (scol as usize) + (gap as usize) + (bw as usize) > content_w {
                suffix_rows.push((
                    std::mem::take(&mut cur_spans),
                    std::mem::take(&mut cur_targets),
                    scol,
                ));
                scol = 0;
            }
            if scol > 0 {
                cur_spans.push(Span::raw(" "));
                scol += 1;
            }
            let avail = content_w.saturating_sub(scol as usize);
            let fitted = if (bw as usize) > avail && avail > 0 {
                truncate(&badge, avail)
            } else {
                badge
            };
            let fitted_w = UnicodeWidthStr::width(fitted.as_str()) as u16;
            cur_spans.push(Span::styled(fitted, theme.reaction_style(r.me_reacted)));
            cur_targets.push((
                scol,
                fitted_w,
                HitTarget::Reaction {
                    scope: ctx.scope,
                    msg_index,
                    reaction_index: r_idx,
                },
            ));
            scol += fitted_w;
        }

        if ctx.is_channel
            && ctx.scope == MessageScope::Chat
            && msg.parent_msg_id.is_none()
            && msg.reply_count > 0
        {
            let pill = format!("↳ {}", msg.reply_count);
            let pw = UnicodeWidthStr::width(pill.as_str()) as u16;
            let sep_w = if scol == 0 { 0u16 } else { 3u16 };
            if scol > 0 && (scol as usize) + (sep_w as usize) + (pw as usize) > content_w {
                suffix_rows.push((
                    std::mem::take(&mut cur_spans),
                    std::mem::take(&mut cur_targets),
                    scol,
                ));
                scol = 0;
            }
            if scol > 0 {
                cur_spans.push(Span::styled(" · ", theme.muted_style()));
                scol += 3;
            }
            let avail = content_w.saturating_sub(scol as usize);
            let fitted_pill = if (pw as usize) > avail && avail > 0 {
                truncate(&pill, avail)
            } else {
                pill
            };
            let fitted_pw = UnicodeWidthStr::width(fitted_pill.as_str()) as u16;
            cur_spans.push(Span::styled(fitted_pill, theme.accent_style()));
            cur_targets.push((scol, fitted_pw, HitTarget::OpenThread { msg_index }));
            scol += fitted_pw;
        }

        if scol > 0 {
            suffix_rows.push((cur_spans, cur_targets, scol));
        }

        if suffix_rows.len() == 1 && last_is_appendable {
            let mut appended = false;
            if let Some(last) = content_lines.last_mut() {
                let lw = line_display_width(&last.line);
                let row_w = suffix_rows[0].2 as usize;
                if lw + 2 + row_w <= content_w {
                    let (spans, targets, _) = suffix_rows.remove(0);
                    last.line.spans.push(Span::raw("  "));
                    last.line.spans.extend(spans);
                    let base_col = (lw + 2) as u16;
                    for (c, w, t) in targets {
                        last.inline_targets.push((base_col + c, w, t));
                    }
                    appended = true;
                }
            }
            if !appended {
                for (spans, targets, _) in suffix_rows {
                    content_lines.push(RenderedLine::with_inline(
                        Line::from(spans),
                        Some(target),
                        targets,
                    ));
                }
            }
        } else {
            for (spans, targets, _) in suffix_rows {
                content_lines.push(RenderedLine::with_inline(
                    Line::from(spans),
                    Some(target),
                    targets,
                ));
            }
        }
    }

    if content_lines.is_empty() {
        content_lines.push(RenderedLine::plain(Line::raw("")));
    }

    let time = format_time(&msg.created_at);
    let author_col = format_compact_author(&msg.author_name, 11);
    let author_style = author_name_style(msg, theme);
    let rail_style = theme.subtle_style();

    for (ci, mut cline) in content_lines.into_iter().enumerate() {
        let mut spans = Vec::with_capacity(5 + cline.line.spans.len());
        spans.push(Span::raw("  "));
        if ci == 0 {
            spans.push(Span::styled(format!("{time} "), theme.muted_style()));
            if ctx.is_grouped {
                spans.push(Span::raw("            "));
            } else {
                spans.push(Span::styled(format!("{author_col} "), author_style));
            }
            spans.push(Span::styled("│ ", rail_style));
        } else {
            spans.push(Span::styled("                  │ ", rail_style));
        }
        spans.extend(cline.line.spans);
        cline.line = Line::from(spans);
        cline.target = Some(target);
        for (col, _, _) in &mut cline.inline_targets {
            *col = col.saturating_add(22);
        }
        out.push(cline);
    }
}
