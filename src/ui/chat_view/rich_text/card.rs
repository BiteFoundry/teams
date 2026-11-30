//! Adaptive Card block rendering within rich message views.

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::ui::chat_view::RenderedLine;

use super::{blocks::BlockRenderCtx, spans::card_rich_to_spans};

pub(super) struct CardBlockData<'a> {
    pub(super) title: Option<&'a str>,
    pub(super) subtitle: Option<&'a str>,
    pub(super) facts: &'a [(String, String)],
    pub(super) body_lines: &'a [String],
    pub(super) actions: &'a [(String, String)],
}

pub(super) fn render_card_block(
    out: &mut Vec<RenderedLine>,
    card: &CardBlockData<'_>,
    ctx: &BlockRenderCtx<'_>,
) {
    let card_bg = if ctx.theme.no_color || ctx.theme.bg_card == Color::Reset {
        None
    } else {
        Some(ctx.theme.bg_card)
    };
    let bar_style = match card_bg {
        Some(bg) => Style::default().fg(ctx.theme.accent).bg(bg),
        None => ctx.theme.accent_style(),
    };
    let bar_prefix = [Span::styled("┃ ", bar_style)];

    let card_title = card.title.unwrap_or("Adaptive Card");
    let mut t_style = Style::default().add_modifier(Modifier::BOLD);
    if let Some(bg) = card_bg {
        t_style = t_style.fg(ctx.theme.fg_primary).bg(bg);
    }
    let title_spans = parse_card_line(card_title, t_style, card_bg, ctx);
    push_card_spans(out, &title_spans, &bar_prefix, card_bg, ctx);

    if let Some(sub) = card.subtitle {
        let s_style = match card_bg {
            Some(bg) => Style::default().fg(ctx.theme.fg_muted).bg(bg),
            None => ctx.theme.muted_style(),
        };
        let sub_spans = parse_card_line(sub, s_style, card_bg, ctx);
        push_card_spans(out, &sub_spans, &bar_prefix, card_bg, ctx);
    }

    for (k, v) in card.facts {
        let fact_spans = build_card_fact_spans(k, v, card_bg, ctx);
        push_card_spans(out, &fact_spans, &bar_prefix, card_bg, ctx);
    }

    for bl in card.body_lines {
        let b_style = match card_bg {
            Some(bg) => Style::default().fg(ctx.theme.fg_primary).bg(bg),
            None => Style::default(),
        };
        let bl_spans = parse_card_line(bl, b_style, card_bg, ctx);
        push_card_spans(out, &bl_spans, &bar_prefix, card_bg, ctx);
    }

    for (label, url) in card.actions {
        let link_label = if ctx.show_hrefs && !url.trim().is_empty() && !label.contains(url.trim())
        {
            format!("[{label}] ({})", url.trim())
        } else {
            format!("[{label}]")
        };
        let a_style = match card_bg {
            Some(bg) => Style::default()
                .fg(ctx.theme.accent)
                .bg(bg)
                .add_modifier(Modifier::UNDERLINED),
            None => ctx.theme.accent_style().add_modifier(Modifier::UNDERLINED),
        };
        push_card_spans(
            out,
            &[Span::styled(link_label, a_style)],
            &bar_prefix,
            card_bg,
            ctx,
        );
    }
}

fn parse_card_line(
    text: &str,
    base_style: Style,
    card_bg: Option<Color>,
    ctx: &BlockRenderCtx<'_>,
) -> Vec<Span<'static>> {
    let rich = crate::parser::card_in::parse_card_markdown_spans(text);
    if rich.is_empty() {
        vec![Span::styled(text.to_string(), base_style)]
    } else {
        card_rich_to_spans(&rich, base_style, card_bg, ctx.theme, ctx.show_hrefs)
    }
}

fn build_card_fact_spans(
    k: &str,
    v: &str,
    card_bg: Option<Color>,
    ctx: &BlockRenderCtx<'_>,
) -> Vec<Span<'static>> {
    let f_style = match card_bg {
        Some(bg) => Style::default().fg(ctx.theme.fg_secondary).bg(bg),
        None => Style::default(),
    };
    let key_style = f_style.add_modifier(Modifier::BOLD);
    let mut fact_spans: Vec<Span<'static>> = Vec::new();
    if !k.trim().is_empty() {
        fact_spans.extend(parse_card_line(k, key_style, card_bg, ctx));
        fact_spans.push(Span::styled(": ", f_style));
    }
    fact_spans.extend(parse_card_line(v, f_style, card_bg, ctx));
    fact_spans
}

fn push_card_spans(
    out: &mut Vec<RenderedLine>,
    styled_spans: &[Span<'static>],
    bar_prefix: &[Span<'static>],
    card_bg: Option<Color>,
    ctx: &BlockRenderCtx<'_>,
) {
    let wrapped = bitefoundry_html::wrap_styled_spans(
        styled_spans,
        ctx.body_w,
        bitefoundry_html::WrapPrefix {
            first: bar_prefix,
            cont: bar_prefix,
        },
    );
    for line in wrapped {
        let used: usize = line
            .spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let mut spans = Vec::new();
        if !ctx.indent.is_empty() {
            spans.push(Span::raw(ctx.indent.to_string()));
        }
        spans.extend(line.spans);
        if let Some(bg) = card_bg {
            if used < ctx.body_w {
                spans.push(Span::styled(
                    " ".repeat(ctx.body_w - used),
                    Style::default().bg(bg),
                ));
            }
        }
        ctx.push_line(out, Line::from(spans));
    }
}
