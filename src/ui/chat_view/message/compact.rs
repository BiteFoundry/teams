//! Compact-density message rendering (single-rail author column + flow-wrapped suffix badges).

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use smallvec::SmallVec;
use unicode_width::UnicodeWidthStr;

use crate::{
    models::MessageItem,
    ui::{
        hitmap::{HitTarget, MessageScope},
        theme::Theme,
    },
};

use super::{author_name_style, MessageRenderCtx};
use crate::ui::chat_view::{
    body::{render_message_body_and_attachments, BodyBlockCtx},
    rich_text::{format_time, reaction_emoji, truncate},
    selection::line_display_width,
    RenderedLine,
};

type SuffixRow = (
    Vec<Span<'static>>,
    SmallVec<[(u16, u16, HitTarget); 2]>,
    u16,
);

fn format_compact_author(name: &str, width: usize) -> String {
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
    let content_w = ctx.width.saturating_sub(22).max(6);
    let target = HitTarget::Message {
        scope: ctx.scope,
        msg_index,
    };

    let mut content_lines = build_compact_content(msg, msg_index, content_w, target, ctx);
    if content_lines.is_empty() {
        content_lines.push(RenderedLine::plain(Line::raw("")));
    }
    emit_compact_prefixed_lines(out, content_lines, msg, target, ctx);
}

fn build_compact_content(
    msg: &MessageItem,
    msg_index: usize,
    content_w: usize,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) -> Vec<RenderedLine> {
    let theme = ctx.theme;
    let mut content_lines: Vec<RenderedLine> = Vec::new();
    let mut last_is_appendable = false;

    if msg.deleted {
        content_lines.push(RenderedLine::plain(Line::from(Span::styled(
            truncate("⊘ Message deleted", content_w),
            theme.muted_style().add_modifier(Modifier::ITALIC),
        ))));
        return content_lines;
    }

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
        append_compact_edited_tag(&mut content_lines, last_is_appendable, content_w, theme);
    }

    let suffix_rows = build_compact_suffix_rows(msg, msg_index, content_w, ctx);
    attach_compact_suffix_rows(
        &mut content_lines,
        suffix_rows,
        last_is_appendable,
        content_w,
        target,
    );
    content_lines
}

fn append_compact_edited_tag(
    content_lines: &mut Vec<RenderedLine>,
    last_is_appendable: bool,
    content_w: usize,
    theme: &Theme,
) {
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

fn build_compact_suffix_rows(
    msg: &MessageItem,
    msg_index: usize,
    content_w: usize,
    ctx: &MessageRenderCtx<'_>,
) -> Vec<SuffixRow> {
    let theme = ctx.theme;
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
    suffix_rows
}

fn attach_compact_suffix_rows(
    content_lines: &mut Vec<RenderedLine>,
    mut suffix_rows: Vec<SuffixRow>,
    last_is_appendable: bool,
    content_w: usize,
    target: HitTarget,
) {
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

fn emit_compact_prefixed_lines(
    out: &mut Vec<RenderedLine>,
    content_lines: Vec<RenderedLine>,
    msg: &MessageItem,
    target: HitTarget,
    ctx: &MessageRenderCtx<'_>,
) {
    let theme = ctx.theme;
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
