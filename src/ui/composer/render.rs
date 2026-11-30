//! Composer widget rendering: top hairline, subject input, reply banner, pending images, and body.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::{ConversationKind, ConversationSummary},
    ui::{
        app::{AppState, Focus, UiState},
        hitmap::{ButtonId, HitMap, HitTarget},
        theme::Theme,
    },
};

use super::{
    layout::{slice_display_window, text_layout, truncate_display},
    SUBJECT_PREFIX,
};

struct HairlineOpts {
    show_subject: bool,
    is_channel_root: bool,
    hairline_style: Style,
    pill_style: Style,
}

pub fn draw(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    hitmap: &mut HitMap,
) -> Option<(u16, u16)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }

    let focused = ui.focus == Focus::Composer && ui.overlays.is_empty();
    let theme = ui.theme.clone();
    let surface_style = if theme.no_color {
        Style::default()
    } else {
        Style::default().bg(theme.bg_composer).fg(theme.fg_primary)
    };
    frame.render_widget(Paragraph::new("").style(surface_style), area);
    let is_thread_composer = ui.thread_drawer_open
        && ui.composer_target_thread
        && app.active_thread.is_some()
        && ui.term_width >= 120
        && ui.thread_composer_area == area
        && ui.thread_composer_area.width > 0;
    if is_thread_composer {
        hitmap.add(area, HitTarget::ThreadComposer);
    } else {
        hitmap.add(area, HitTarget::Composer);
    }

    let is_channel_root = is_composing_channel_root(app, ui);
    let show_subject = is_channel_root && ui.show_subject;

    // Row 0: top hairline (`─`) with embedded context label + clickable [Subject] / [+File] pills
    let hairline_style = if theme.no_color {
        if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    } else if focused {
        Style::default().fg(theme.accent).bg(theme.bg_composer)
    } else {
        Style::default().fg(theme.fg_subtle).bg(theme.bg_composer)
    };
    let pill_style = if theme.no_color {
        Style::default().add_modifier(Modifier::UNDERLINED)
    } else {
        Style::default().fg(theme.accent_soft).bg(theme.bg_composer)
    };
    let hairline_opts = HairlineOpts {
        show_subject,
        is_channel_root,
        hairline_style,
        pill_style,
    };
    draw_composer_hairline(
        frame,
        Rect::new(area.x, area.y, area.width, 1),
        ui,
        app,
        &hairline_opts,
        hitmap,
    );

    let mut y = area.y.saturating_add(1);
    let mut subject_cursor: Option<(u16, u16)> = None;

    if show_subject && y < area.bottom() {
        let subj_col = draw_subject_row(
            frame,
            Rect::new(area.x, y, area.width, 1),
            focused,
            surface_style,
            &theme,
            ui,
            hitmap,
        );
        subject_cursor = Some((y, subj_col));
        y = y.saturating_add(1);
    }

    if show_subject {
        if let Some(reply) = ui.composer.reply() {
            if y < area.bottom() {
                draw_reply_row(
                    frame,
                    Rect::new(area.x, y, area.width, 1),
                    reply,
                    surface_style,
                    &theme,
                );
                y = y.saturating_add(1);
            }
        }
    }

    if !ui.composer.pending_images.is_empty() && y < area.bottom() {
        y = draw_pending_images(frame, area, y, surface_style, &theme, ui);
    }

    let text_height = area.bottom().saturating_sub(y);
    if text_height == 0 {
        return None;
    }
    let text_area = Rect::new(area.x, y, area.width, text_height);
    let body_cursor = draw_composer_body(frame, text_area, focused, surface_style, &theme, ui);

    if focused && !ui.composer.subject_focused {
        ui.composer.popup.draw(frame, area, &theme, hitmap);
    }
    if !focused {
        return None;
    }

    if let Some((subj_y, subject_cursor_col)) =
        subject_cursor.filter(|_| ui.composer.subject_focused)
    {
        let prefix_w = UnicodeWidthStr::width(SUBJECT_PREFIX) as u16;
        let cx = area
            .x
            .saturating_add(prefix_w)
            .saturating_add(subject_cursor_col)
            .min(area.right().saturating_sub(1));
        return Some((cx, subj_y));
    }

    Some(body_cursor)
}

fn draw_subject_row(
    frame: &mut Frame,
    rect: Rect,
    focused: bool,
    surface_style: Style,
    theme: &Theme,
    ui: &UiState,
    hitmap: &mut HitMap,
) -> u16 {
    let prefix_w = UnicodeWidthStr::width(SUBJECT_PREFIX);
    let subj_style = if focused && ui.composer.subject_focused {
        theme.subject_style()
    } else {
        theme.accent_style()
    };
    let max_body = (rect.width as usize).saturating_sub(prefix_w);
    let (visible_body, cursor_col) = if ui.composer.subject.is_empty() {
        (
            truncate_display("(Post subject · Ctrl+S to hide)", max_body),
            0usize,
        )
    } else {
        slice_display_window(&ui.composer.subject, ui.composer.subject_cursor, max_body)
    };
    let body_style = if ui.composer.subject.is_empty() {
        theme.muted_style().add_modifier(Modifier::ITALIC)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(SUBJECT_PREFIX, subj_style),
            Span::styled(visible_body, body_style),
        ]))
        .style(surface_style),
        rect,
    );
    hitmap.add_line(rect.x, rect.y, rect.width, HitTarget::SubjectInput);
    cursor_col as u16
}

fn draw_reply_row(
    frame: &mut Frame,
    rect: Rect,
    reply: &super::ReplyPreview,
    surface_style: Style,
    theme: &Theme,
) {
    let text = format!(
        "↩ Replying to {}: \"{}\" · Esc cancel",
        reply.author,
        reply.summary(rect.width.saturating_sub(32).max(6) as usize)
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_display(&text, rect.width as usize),
            theme.quote_style(),
        )))
        .style(surface_style),
        rect,
    );
}

fn draw_pending_images(
    frame: &mut Frame,
    area: Rect,
    mut y: u16,
    surface_style: Style,
    theme: &Theme,
    ui: &UiState,
) -> u16 {
    let count = ui.composer.pending_images.len();
    let chip = if let Some(ref preview) = ui.composer.pending_preview {
        if count == 1 {
            format!(
                "[Clipboard image ({}x{}) — uploaded inline on send]",
                preview.width_px, preview.height_px
            )
        } else {
            format!(
                "[{count} clipboard images ({}x{}) — uploaded inline on send]",
                preview.width_px, preview.height_px
            )
        }
    } else if count == 1 {
        "[Clipboard image attached — uploaded inline on send]".to_string()
    } else {
        format!("[{count} clipboard images attached — uploaded inline on send]")
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_display(&chip, area.width as usize),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        )))
        .style(surface_style),
        Rect::new(area.x, y, area.width, 1),
    );
    y = y.saturating_add(1);

    if ui.inline_images {
        if let Some(ref preview) = ui.composer.pending_preview {
            for thumb_line in preview.lines.iter().take(4) {
                if y >= area.bottom().saturating_sub(1) {
                    break;
                }
                frame.render_widget(
                    Paragraph::new(thumb_line.clone()).style(surface_style),
                    Rect::new(area.x, y, area.width, 1),
                );
                y = y.saturating_add(1);
            }
        }
    }
    y
}

fn draw_composer_body(
    frame: &mut Frame,
    text_area: Rect,
    focused: bool,
    surface_style: Style,
    theme: &Theme,
    ui: &mut UiState,
) -> (u16, u16) {
    let gutter_w = if text_area.width > 4 { 2usize } else { 0usize };
    let body_width = (text_area.width as usize).saturating_sub(gutter_w).max(1);
    ui.composer.last_inner_width = body_width.min(u16::MAX as usize) as u16;
    let text = ui.composer.text();
    let selection = ui.composer.selection_range();
    let (visual, cursor_row, cursor_col) = text_layout(text, body_width, ui.composer.cursor());

    let height = text_area.height as usize;
    let mut offset = if cursor_row >= height {
        cursor_row + 1 - height
    } else {
        0
    };
    offset = offset.min(visual.len().saturating_sub(height));

    let prompt_style = if focused {
        theme.accent_style().add_modifier(Modifier::BOLD)
    } else {
        theme.muted_style()
    };

    let mut lines: Vec<Line> = Vec::with_capacity(height);
    if text.is_empty() {
        let nl = if ui.kitty_keyboard_supported {
            "Shift+Enter"
        } else {
            "Alt+Enter / Ctrl+J"
        };
        let hint = if focused {
            format!("Write a message (Enter send · {nl} newline · PgUp/↑↓ scroll · @ mention)")
        } else {
            "Press i or Enter to compose · j/k select · Ctrl+K jump".to_string()
        };
        let placeholder_span = Span::styled(
            truncate_display(&hint, body_width),
            theme.muted_style().add_modifier(Modifier::ITALIC),
        );
        if gutter_w == 2 {
            lines.push(Line::from(vec![
                Span::styled("> ", prompt_style),
                placeholder_span,
            ]));
        } else {
            lines.push(Line::from(placeholder_span));
        }
    } else {
        for (vis_idx, &(start, end)) in visual.iter().enumerate().skip(offset).take(height) {
            let gutter = if gutter_w == 2 {
                Some(if vis_idx == 0 {
                    Span::styled("> ", prompt_style)
                } else {
                    Span::raw("  ")
                })
            } else {
                None
            };
            push_line_spans(
                &mut lines,
                text,
                start,
                end,
                selection,
                theme.selection(),
                gutter,
            );
        }
    }

    frame.render_widget(Paragraph::new(lines).style(surface_style), text_area);

    let cursor_y = text_area
        .y
        .saturating_add(cursor_row.saturating_sub(offset) as u16)
        .min(text_area.bottom().saturating_sub(1));
    let cursor_x = text_area
        .x
        .saturating_add(gutter_w as u16)
        .saturating_add(cursor_col as u16)
        .min(text_area.right().saturating_sub(1));
    (cursor_x, cursor_y)
}

fn active_conversation(app: &AppState) -> Option<&ConversationSummary> {
    let key = app.active_conv_key.as_deref()?;
    app.conversations.iter().find(|c| c.conv_key == key)
}

fn is_composing_channel_root(app: &AppState, ui: &UiState) -> bool {
    let is_channel = active_conversation(app).is_some_and(|c| c.kind == ConversationKind::Channel);
    if !is_channel {
        return false;
    }
    !(ui.thread_drawer_open && ui.composer_target_thread && app.active_thread.is_some())
}

fn draw_composer_hairline(
    frame: &mut Frame,
    rect: Rect,
    ui: &UiState,
    app: &AppState,
    opts: &HairlineOpts,
    hitmap: &mut HitMap,
) {
    let width = rect.width as usize;
    if width == 0 || rect.height == 0 {
        return;
    }

    let conv_name = active_conversation(app)
        .map(|c| c.title.as_str())
        .unwrap_or("No conversation");

    let file_pill = "[+File]";
    let file_pill_w = UnicodeWidthStr::width(file_pill);
    let show_file_pill = width >= 20 && width >= file_pill_w + 10;
    let right_reserved = if show_file_pill { file_pill_w + 3 } else { 0 };
    let left_max = width.saturating_sub(right_reserved);

    let subj_pill = if opts.show_subject {
        "[Subject ✓]"
    } else {
        "[Subject]"
    };
    let subj_pill_w = UnicodeWidthStr::width(subj_pill);
    let in_thread =
        ui.thread_drawer_open && ui.composer_target_thread && app.active_thread.is_some();

    let (base_prefix, include_subject_pill) = if !opts.show_subject {
        if let Some(reply) = ui.composer.reply() {
            let max_summary = left_max
                .saturating_sub(UnicodeWidthStr::width(reply.author.as_str()) + 34)
                .max(6);
            (
                format!(
                    "─ ↩ Replying to {}: \"{}\" · Esc cancel ",
                    reply.author,
                    reply.summary(max_summary)
                ),
                false,
            )
        } else if in_thread {
            ("─ Reply in thread · Alt+T channel ".to_string(), false)
        } else if opts.is_channel_root {
            (format!("─ New post in {conv_name} "), true)
        } else {
            (format!("─ {conv_name} "), false)
        }
    } else if in_thread {
        ("─ Reply in thread · Alt+T channel ".to_string(), false)
    } else if opts.is_channel_root {
        (format!("─ New post in {conv_name} "), true)
    } else {
        (format!("─ {conv_name} "), false)
    };

    let show_subj_pill = include_subject_pill && left_max >= subj_pill_w + 8;
    let prefix_budget = if show_subj_pill {
        left_max.saturating_sub(subj_pill_w + 2)
    } else {
        left_max
    };
    let clipped_prefix = truncate_display(&base_prefix, prefix_budget);
    let mut used = UnicodeWidthStr::width(clipped_prefix.as_str());

    let mut spans = vec![Span::styled(clipped_prefix, opts.hairline_style)];

    if show_subj_pill {
        let subj_x = rect.x.saturating_add(used as u16);
        spans.push(Span::styled(subj_pill, opts.pill_style));
        spans.push(Span::styled(" ", opts.hairline_style));
        hitmap.add_line(
            subj_x,
            rect.y,
            subj_pill_w as u16,
            HitTarget::Button(ButtonId::SubjectToggle),
        );
        used += subj_pill_w + 1;
    }

    if show_file_pill {
        let fill_len = width.saturating_sub(used + file_pill_w + 2);
        if fill_len > 0 {
            spans.push(Span::styled("─".repeat(fill_len), opts.hairline_style));
            used += fill_len;
        }
        spans.push(Span::styled(" ", opts.hairline_style));
        used += 1;
        let file_x = rect.x.saturating_add(used as u16);
        spans.push(Span::styled(file_pill, opts.pill_style));
        hitmap.add_line(
            file_x,
            rect.y,
            file_pill_w as u16,
            HitTarget::Button(ButtonId::SendFile),
        );
        used += file_pill_w;
        if used < width {
            spans.push(Span::styled("─".repeat(width - used), opts.hairline_style));
        }
    } else if used < width {
        spans.push(Span::styled("─".repeat(width - used), opts.hairline_style));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), rect);
}

fn push_line_spans(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    start: usize,
    end: usize,
    selection: Option<(usize, usize)>,
    selection_style: Style,
    gutter: Option<Span<'static>>,
) {
    let mut spans: Vec<Span> = Vec::new();
    if let Some(g) = gutter {
        spans.push(g);
    }
    let mut run = String::new();
    let mut run_selected = false;

    let slice = text.get(start..end).unwrap_or("");
    for (offset, ch) in slice.char_indices() {
        let pos = start + offset;
        let selected = selection
            .map(|(from, to)| pos >= from && pos < to)
            .unwrap_or(false);
        if !run.is_empty() && selected != run_selected {
            let style = if run_selected {
                selection_style
            } else {
                Style::default()
            };
            spans.push(Span::styled(std::mem::take(&mut run), style));
        }
        run_selected = selected;
        if ch == '\t' {
            run.push_str("    ");
        } else {
            run.push(ch);
        }
    }
    if !run.is_empty() {
        let style = if run_selected {
            selection_style
        } else {
            Style::default()
        };
        spans.push(Span::styled(run, style));
    }
    if spans.is_empty() {
        lines.push(Line::from(""));
    } else {
        lines.push(Line::from(spans));
    }
}
