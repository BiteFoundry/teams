//! Cozy-density message rendering (author header, subject, reply banner, reactions, thread pill).

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use smallvec::{smallvec, SmallVec};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::MessageItem,
    ui::hitmap::{HitTarget, MessageScope},
};

use super::{author_name_style, resolve_author_presence, MessageRenderCtx};
use crate::ui::chat_view::{
    body::{render_message_body_and_attachments, BodyBlockCtx},
    rich_text::{format_time, reaction_emoji, truncate},
    RenderedLine,
};

pub(super) fn render_message_cozy(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    ctx: &MessageRenderCtx<'_>,
) {
    let target = HitTarget::Message {
        scope: ctx.scope,
        msg_index,
    };

    if !ctx.is_grouped {
        render_cozy_header(out, msg, target, ctx);
    }
    render_cozy_subject(out, msg, target, ctx);
    render_cozy_reply_banner(out, msg, target, ctx);

    if msg.deleted {
        out.push(RenderedLine::clickable(
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "  ⊘ Message deleted",
                    ctx.theme.muted_style().add_modifier(Modifier::ITALIC),
                ),
            ]),
            target,
        ));
        return;
    }

    let body_ctx = BodyBlockCtx {
        indent: "    ",
        indent_col: 4,
        theme: ctx.theme,
        width: ctx.width,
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

    render_cozy_reactions(out, msg, msg_index, target, ctx);
    render_cozy_thread_pill(out, msg, msg_index, target, ctx);
}

fn render_cozy_header(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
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

fn render_cozy_subject(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    let Some(subject) = msg.subject.as_deref().filter(|s| !s.trim().is_empty()) else {
        return;
    };
    let first_prefix = [
        Span::raw("  "),
        Span::styled("  ◆ ", ctx.theme.subject_style()),
    ];
    let cont_prefix = [Span::raw("  "), Span::raw("    ")];
    let wrapped = bitefoundry_html::layout::wrap_styled_spans(
        &[Span::styled(subject.to_string(), ctx.theme.subject_style())],
        ctx.width,
        bitefoundry_html::layout::WrapPrefix {
            first: &first_prefix,
            cont: &cont_prefix,
        },
    );
    for line in wrapped {
        out.push(RenderedLine::clickable(line, target));
    }
}

fn render_cozy_reply_banner(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    if msg.reply_to_author.is_none() && msg.reply_to_preview.is_none() {
        return;
    }
    let author = msg.reply_to_author.as_deref().unwrap_or("Reply");
    let preview = msg
        .reply_to_preview
        .as_deref()
        .unwrap_or("")
        .replace(['\n', '\r'], " ");
    let prefix = format!("▎ {author}: \"");
    let prefix_w = UnicodeWidthStr::width(prefix.as_str());
    let avail = ctx.width.saturating_sub(4 + prefix_w + 1);
    let raw_banner = format!("  {prefix}{}\"", truncate(&preview, avail));
    let banner = truncate(&raw_banner, ctx.width.saturating_sub(2));
    out.push(RenderedLine::clickable(
        Line::from(vec![
            Span::raw("  "),
            Span::styled(banner, ctx.theme.quote_style()),
        ]),
        target,
    ));
}

fn render_cozy_reactions(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    if msg.reactions.is_empty() {
        return;
    }
    let mut spans = vec![Span::raw("    ")];
    let mut inline_targets: SmallVec<[(u16, u16, HitTarget); 2]> = SmallVec::new();
    let mut col = 4u16;
    for (r_idx, r) in msg.reactions.iter().enumerate() {
        let emoji = reaction_emoji(&r.reaction_type);
        let badge = format!("[{emoji} {}]", r.count);
        let badge_w = UnicodeWidthStr::width(badge.as_str()) as u16;
        let gap = if col > 4 { 1u16 } else { 0u16 };
        if col > 4 && (col as usize) + (gap as usize) + (badge_w as usize) > ctx.width {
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
        let max_badge_w = ctx.width.saturating_sub(col as usize);
        let fitted = if (badge_w as usize) > max_badge_w && max_badge_w > 0 {
            truncate(&badge, max_badge_w)
        } else {
            badge
        };
        let fitted_w = UnicodeWidthStr::width(fitted.as_str()) as u16;
        spans.push(Span::styled(fitted, ctx.theme.reaction_style(r.me_reacted)));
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

fn render_cozy_thread_pill(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    msg_index: usize,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    if !(ctx.is_channel
        && ctx.scope == MessageScope::Chat
        && msg.parent_msg_id.is_none()
        && msg.reply_count > 0)
    {
        return;
    }
    let label = if msg.reply_count == 1 {
        "    ↳ 1 reply · Enter to open".to_string()
    } else {
        format!("    ↳ {} replies · Enter to open", msg.reply_count)
    };
    let trunc = truncate(&label, ctx.width);
    let label_w = UnicodeWidthStr::width(trunc.trim_start()) as u16;
    out.push(RenderedLine::with_inline(
        Line::from(vec![
            Span::raw("    "),
            Span::styled(
                trunc.strip_prefix("    ").unwrap_or(&trunc).to_string(),
                ctx.theme.accent_style(),
            ),
        ]),
        Some(target),
        smallvec![(4, label_w, HitTarget::OpenThread { msg_index })],
    ));
}
