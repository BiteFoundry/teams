//! Selected-message highlight bar and inline quick-action chip overlay.

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    hitmap::{HitTarget, InlineActionKind, MessageScope},
    theme::Theme,
};

use super::RenderedLine;

pub(super) fn line_display_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

pub(crate) fn apply_selection_to_line(
    rendered: &mut RenderedLine,
    is_first_line: bool,
    scope: MessageScope,
    msg_index: usize,
    width: usize,
    theme: &Theme,
    show_thread_action: bool,
) {
    let sel_bg = if theme.no_color || theme.bg_selected == Color::Reset {
        None
    } else {
        Some(theme.bg_selected)
    };
    let gutter_style = match sel_bg {
        Some(bg) => Style::default()
            .fg(theme.accent)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
        None => Style::default().add_modifier(Modifier::BOLD),
    };

    // Replace leading 2-col gutter with `▎ `
    let mut new_spans: Vec<Span<'static>> = Vec::with_capacity(rendered.line.spans.len() + 2);
    let mut replaced_gutter = false;
    for (si, span) in rendered.line.spans.drain(..).enumerate() {
        if si == 0 && !replaced_gutter {
            if let Some(rest) = span.content.strip_prefix("  ") {
                new_spans.push(Span::styled("▎ ", gutter_style));
                if !rest.is_empty() {
                    new_spans.push(Span::styled(rest.to_string(), span.style));
                }
                replaced_gutter = true;
                continue;
            }
        }
        new_spans.push(span);
    }
    if !replaced_gutter {
        new_spans.insert(0, Span::styled("▎ ", gutter_style));
    }

    // Non-destructive bg_selected tint on all non-gutter spans without clobbering `.fg`
    if let Some(bg) = sel_bg {
        for span in new_spans.iter_mut().skip(1) {
            if span.style.bg.is_none() || span.style.bg == Some(Color::Reset) {
                span.style = span.style.bg(bg);
            }
        }
    }

    rendered.line = Line::from(new_spans);
    let cur_w = line_display_width(&rendered.line);

    let pad_style = match sel_bg {
        Some(bg) => Style::default().bg(bg),
        None => Style::default(),
    };

    let mut added_chips = false;
    if is_first_line {
        let chips: &[(&str, InlineActionKind)] = if show_thread_action {
            &[
                ("r reply", InlineActionKind::Reply),
                ("t thread", InlineActionKind::Thread),
                ("+ react", InlineActionKind::React),
                ("[H: HTML]", InlineActionKind::HtmlPreview),
            ]
        } else {
            &[
                ("r reply", InlineActionKind::Reply),
                ("+ react", InlineActionKind::React),
                ("[H: HTML]", InlineActionKind::HtmlPreview),
            ]
        };
        let sep = " · ";
        let sep_w = UnicodeWidthStr::width(sep);
        let chips_w: usize = chips
            .iter()
            .map(|(l, _)| UnicodeWidthStr::width(*l))
            .sum::<usize>()
            + sep_w * chips.len().saturating_sub(1);

        if cur_w + 2 + chips_w <= width {
            let trail = usize::from(cur_w + 2 + chips_w < width);
            let pad = width.saturating_sub(cur_w + chips_w + trail);
            if pad > 0 {
                rendered
                    .line
                    .spans
                    .push(Span::styled(" ".repeat(pad), pad_style));
            }
            let chip_style = match sel_bg {
                Some(bg) => Style::default().fg(theme.accent).bg(bg),
                None => Style::default().add_modifier(Modifier::BOLD),
            };
            let sep_style = match sel_bg {
                Some(bg) => Style::default().fg(theme.fg_muted).bg(bg),
                None => theme.muted_style(),
            };
            let mut col = (cur_w + pad) as u16;
            for (ci, &(label, action)) in chips.iter().enumerate() {
                if ci > 0 {
                    rendered.line.spans.push(Span::styled(sep, sep_style));
                    col += sep_w as u16;
                }
                let cw = UnicodeWidthStr::width(label) as u16;
                rendered.line.spans.push(Span::styled(label, chip_style));
                rendered.inline_targets.push((
                    col,
                    cw,
                    HitTarget::InlineAction {
                        scope,
                        msg_index,
                        action,
                    },
                ));
                col += cw;
            }
            if trail > 0 {
                rendered.line.spans.push(Span::styled(" ", pad_style));
            }
            added_chips = true;
        }
    }

    if !added_chips && cur_w < width && sel_bg.is_some() {
        rendered
            .line
            .spans
            .push(Span::styled(" ".repeat(width - cur_w), pad_style));
    }
}

pub(crate) fn apply_selection_to_lines(
    slice: &mut [RenderedLine],
    scope: MessageScope,
    msg_index: usize,
    width: usize,
    theme: &Theme,
    show_thread_action: bool,
) {
    for (line_idx, rendered) in slice.iter_mut().enumerate() {
        apply_selection_to_line(
            rendered,
            line_idx == 0,
            scope,
            msg_index,
            width,
            theme,
            show_thread_action,
        );
    }
}
