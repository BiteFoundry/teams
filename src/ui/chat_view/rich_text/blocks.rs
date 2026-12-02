//! Rich block layout dispatch (paragraphs, headings, quotes, code blocks, lists, cards).

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::{MentionInfo, RichBlock, RichSpan},
    ui::{hitmap::HitTarget, theme::Theme},
};

use super::{
    card::{render_card_block, CardBlockData},
    format::truncate,
    spans::wrap_rich_spans,
};
use crate::ui::chat_view::{
    selection::{apply_selection_to_lines, line_display_width},
    RenderedLine,
};

pub(super) struct BlockRenderCtx<'a> {
    pub(super) indent: &'a str,
    pub(super) body_w: usize,
    pub(super) target: Option<HitTarget>,
    pub(super) theme: &'a Theme,
    pub(super) my_user_id: &'a str,
    pub(super) my_display_name: Option<&'a str>,
    pub(super) mentions: &'a [MentionInfo],
    pub(super) show_hrefs: bool,
}

impl BlockRenderCtx<'_> {
    pub(super) fn push_line(&self, out: &mut Vec<RenderedLine>, line: Line<'static>) {
        if let Some(t) = self.target {
            out.push(RenderedLine::clickable(line, t));
        } else {
            out.push(RenderedLine::plain(line));
        }
    }
}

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
pub(in crate::ui::chat_view) fn render_rich_blocks_inner(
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
    let ctx = BlockRenderCtx {
        indent,
        body_w: width.saturating_sub(indent_w).max(6),
        target,
        theme,
        my_user_id,
        my_display_name,
        mentions,
        show_hrefs,
    };

    for block in blocks {
        match block {
            RichBlock::Paragraph(spans) => render_paragraph_block(out, spans, &ctx),
            RichBlock::Heading { level, spans } => render_heading_block(out, *level, spans, &ctx),
            RichBlock::Quote(spans) => render_quote_block(out, spans, &ctx),
            RichBlock::CodeBlock { lang, code } => {
                render_code_block(out, lang.as_deref(), code, &ctx);
            }
            RichBlock::BulletList(items) => render_bullet_list_block(out, items, &ctx),
            RichBlock::Card {
                title,
                subtitle,
                facts,
                body_lines,
                actions,
            } => {
                let data = CardBlockData {
                    title: title.as_deref(),
                    subtitle: subtitle.as_deref(),
                    facts,
                    body_lines,
                    actions,
                };
                render_card_block(out, &data, &ctx);
            }
            RichBlock::AttachmentChip { .. } | RichBlock::InlineImageChip { .. } => {}
        }
    }
}

fn render_paragraph_block(
    out: &mut Vec<RenderedLine>,
    spans: &[RichSpan],
    ctx: &BlockRenderCtx<'_>,
) {
    let wrapped = wrap_rich_spans(
        spans,
        ctx.body_w,
        ctx.theme,
        ctx.my_user_id,
        ctx.my_display_name,
        ctx.mentions,
        ctx.show_hrefs,
    );
    for line_spans in wrapped {
        let mut full = if ctx.indent.is_empty() {
            Vec::new()
        } else {
            vec![Span::raw(ctx.indent.to_string())]
        };
        full.extend(line_spans);
        ctx.push_line(out, Line::from(full));
    }
}

fn render_heading_block(
    out: &mut Vec<RenderedLine>,
    level: u8,
    spans: &[RichSpan],
    ctx: &BlockRenderCtx<'_>,
) {
    // Hierarchy via color + modifiers instead of raw markdown `#` prefixes.
    let heading_style = match level {
        1 => ctx
            .theme
            .accent_style()
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        2 => ctx.theme.accent_style().add_modifier(Modifier::BOLD),
        _ => Style::default().add_modifier(Modifier::BOLD),
    };
    let wrapped = wrap_rich_spans(
        spans,
        ctx.body_w,
        ctx.theme,
        ctx.my_user_id,
        ctx.my_display_name,
        ctx.mentions,
        ctx.show_hrefs,
    );
    for line_spans in wrapped {
        let mut full = if ctx.indent.is_empty() {
            Vec::new()
        } else {
            vec![Span::raw(ctx.indent.to_string())]
        };
        for s in line_spans {
            full.push(Span::styled(
                s.content.into_owned(),
                heading_style.patch(s.style),
            ));
        }
        ctx.push_line(out, Line::from(full));
    }
}

fn render_quote_block(out: &mut Vec<RenderedLine>, spans: &[RichSpan], ctx: &BlockRenderCtx<'_>) {
    let wrapped = wrap_rich_spans(
        spans,
        ctx.body_w.saturating_sub(2),
        ctx.theme,
        ctx.my_user_id,
        ctx.my_display_name,
        ctx.mentions,
        ctx.show_hrefs,
    );
    for line_spans in wrapped {
        let mut full = Vec::new();
        if !ctx.indent.is_empty() {
            full.push(Span::raw(ctx.indent.to_string()));
        }
        full.push(Span::styled("│ ", ctx.theme.quote_style()));
        for s in line_spans {
            full.push(Span::styled(
                s.content.into_owned(),
                ctx.theme.quote_style(),
            ));
        }
        ctx.push_line(out, Line::from(full));
    }
}

fn render_code_block(
    out: &mut Vec<RenderedLine>,
    lang: Option<&str>,
    code: &str,
    ctx: &BlockRenderCtx<'_>,
) {
    let code_bg = if ctx.theme.no_color || ctx.theme.bg_code == Color::Reset {
        None
    } else {
        Some(ctx.theme.bg_code)
    };
    let header_text = match lang.filter(|l| !l.is_empty()) {
        Some(l) => format!("┌─ {l}"),
        None => "┌─ code".to_string(),
    };
    let header_trunc = truncate(&header_text, ctx.body_w);
    let header_style = match code_bg {
        Some(bg) => Style::default().fg(ctx.theme.fg_muted).bg(bg),
        None => ctx.theme.muted_style(),
    };
    let mut top_spans = Vec::new();
    if !ctx.indent.is_empty() {
        top_spans.push(Span::raw(ctx.indent.to_string()));
    }
    top_spans.push(Span::styled(header_trunc.clone(), header_style));
    if let Some(bg) = code_bg {
        let used = UnicodeWidthStr::width(header_trunc.as_str());
        if used < ctx.body_w {
            top_spans.push(Span::styled(
                " ".repeat(ctx.body_w - used),
                Style::default().bg(bg),
            ));
        }
    }
    ctx.push_line(out, Line::from(top_spans));

    let code_prefix = [Span::styled("│ ", header_style)];
    let code_style = ctx.theme.code_style();
    for raw_line in code.lines() {
        let wrapped = bitefoundry_html::layout::wrap_styled_spans(
            &[Span::styled(raw_line.to_string(), code_style)],
            ctx.body_w,
            bitefoundry_html::layout::WrapPrefix {
                first: &code_prefix,
                cont: &code_prefix,
            },
        );
        for line in wrapped {
            let used = line_display_width(&line);
            let mut code_spans = Vec::new();
            if !ctx.indent.is_empty() {
                code_spans.push(Span::raw(ctx.indent.to_string()));
            }
            code_spans.extend(line.spans);
            if let Some(bg) = code_bg {
                if used < ctx.body_w {
                    code_spans.push(Span::styled(
                        " ".repeat(ctx.body_w - used),
                        Style::default().bg(bg),
                    ));
                }
            }
            ctx.push_line(out, Line::from(code_spans));
        }
    }

    let mut bot_spans = Vec::new();
    if !ctx.indent.is_empty() {
        bot_spans.push(Span::raw(ctx.indent.to_string()));
    }
    bot_spans.push(Span::styled("└─", header_style));
    if let Some(bg) = code_bg {
        if ctx.body_w > 2 {
            bot_spans.push(Span::styled(
                " ".repeat(ctx.body_w - 2),
                Style::default().bg(bg),
            ));
        }
    }
    ctx.push_line(out, Line::from(bot_spans));
}

fn render_bullet_list_block(
    out: &mut Vec<RenderedLine>,
    items: &[Vec<RichSpan>],
    ctx: &BlockRenderCtx<'_>,
) {
    for item in items {
        let wrapped = wrap_rich_spans(
            item,
            ctx.body_w.saturating_sub(2),
            ctx.theme,
            ctx.my_user_id,
            ctx.my_display_name,
            ctx.mentions,
            ctx.show_hrefs,
        );
        for (i, line_spans) in wrapped.into_iter().enumerate() {
            let mut full = Vec::new();
            if !ctx.indent.is_empty() {
                full.push(Span::raw(ctx.indent.to_string()));
            }
            full.push(Span::styled(
                if i == 0 { "• " } else { "  " },
                ctx.theme.accent_style(),
            ));
            full.extend(line_spans);
            ctx.push_line(out, Line::from(full));
        }
    }
}
