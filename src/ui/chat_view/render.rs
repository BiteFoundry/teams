//! Viewport drawing, scroll anchoring, history banner, and visible slice hitmap emission.

use std::sync::Arc;

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::ConversationKind,
    ui::{
        app::{AppState, UiState},
        hitmap::{HitMap, HitTarget, MessageScope},
        theme::Theme,
    },
};

use super::{
    cache::{ChatStream, CHAT_LINES_CACHE},
    header::draw_header,
    rich_text::truncate,
    selection::apply_selection_to_line,
    stream::build_stream_cached,
    RenderedLine,
};

pub fn draw(
    frame: &mut Frame,
    area: Rect,
    app: &mut AppState,
    ui: &mut UiState,
    hitmap: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    if ui.theme.bg_canvas != Color::Reset {
        frame.render_widget(
            Block::default().style(Style::default().bg(ui.theme.bg_canvas)),
            area,
        );
    }

    draw_header(frame, area, app, ui, hitmap);

    let message_area = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    ui.chat_scroll.area = message_area;

    if message_area.height == 0 {
        return;
    }

    if app.active_conv_key.is_none() || app.messages.is_empty() {
        CHAT_LINES_CACHE.take();
    }

    if app.active_conv_key.is_none() {
        ui.chat_scroll.message_ranges = Arc::from([]);
        ui.chat_scroll.total_lines = 0;
        frame.render_widget(
            Paragraph::new("Select a conversation from the sidebar (or press Ctrl+K)")
                .style(ui.theme.muted_style())
                .wrap(Wrap { trim: false }),
            message_area,
        );
        return;
    }

    if app.loading_messages && app.messages.is_empty() {
        ui.chat_scroll.message_ranges = Arc::from([]);
        ui.chat_scroll.total_lines = 0;
        frame.render_widget(
            Paragraph::new("Loading messages…")
                .style(ui.theme.muted_style())
                .wrap(Wrap { trim: false }),
            message_area,
        );
        return;
    }

    if app.messages.is_empty() {
        ui.chat_scroll.message_ranges = Arc::from([]);
        let mut empty_lines = Vec::new();
        if let Some(banner) = build_history_banner_line(
            app.loading_older,
            app.oldest_reached,
            app.history_error.as_deref(),
            false,
            &ui.theme,
            message_area.width as usize,
        ) {
            empty_lines.push(banner);
        }
        if app.history_error.is_none() {
            let empty_wrapped = bitefoundry_html::layout::wrap_styled_spans(
                &[Span::styled(
                    "No messages yet — write the first message below.",
                    ui.theme.muted_style(),
                )],
                (message_area.width as usize).max(12),
                bitefoundry_html::layout::WrapPrefix::empty(),
            );
            for line in empty_wrapped {
                empty_lines.push(RenderedLine::plain(line));
            }
        }
        let height = message_area.height as usize;
        ui.chat_scroll.total_lines = empty_lines.len();
        ui.chat_scroll.offset = 0;
        ui.pending_prepend_anchor = None;
        ui.pending_append_anchor = None;
        render_scrolled_lines(frame, message_area, &empty_lines, 0, height, hitmap);
        return;
    }

    let cached = build_stream_cached(app, ui, message_area.width as usize);
    ui.chat_scroll.message_ranges = Arc::clone(&cached.ranges);
    let total_lines = cached.total_lines();
    if total_lines == 0 {
        ui.chat_scroll.total_lines = 0;
        return;
    }

    let height = message_area.height as usize;
    apply_prepend_anchor(ui, total_lines, height);
    apply_append_anchor(ui, total_lines, height);
    ui.chat_scroll.total_lines = total_lines;
    ui.chat_scroll.clamp_to_viewport(height);
    if std::mem::take(&mut ui.pending_reveal_selection) {
        if let Some(idx) = ui.chat_scroll.selected_idx {
            ui.chat_scroll.ensure_visible(idx, height);
        }
    }
    let offset = ui.chat_scroll.offset(height);
    ui.chat_scroll.offset = offset;

    if ui.inline_images && !cached.inline_images.is_empty() {
        let width = (message_area.width as usize).max(12);
        let thumb_cols = width.saturating_sub(4).clamp(24, 72) as u16;
        let thumb_rows = 16u16;
        let cell_px = ui.graphics_caps.cell_px;
        let inline_bg = AppState::inline_image_bg(&ui.theme);
        let vis_start = offset.saturating_sub(20);
        let vis_end = offset.saturating_add(height).saturating_add(20);
        for (msg_idx, msg_id, att) in cached.inline_images.iter() {
            if let Some(&(r_start, r_end)) = cached.ranges.get(*msg_idx) {
                if r_end > vis_start && r_start < vis_end {
                    app.request_teams_image(
                        msg_id.clone(),
                        att.clone(),
                        thumb_cols,
                        thumb_rows,
                        cell_px,
                        inline_bg,
                    );
                }
            }
        }
    }

    let is_channel = app
        .active_conversation()
        .is_some_and(|c| c.kind == ConversationKind::Channel)
        || app.active_channel().is_some();
    let selection = ui.chat_scroll.selected_idx.and_then(|sel_idx| {
        let range = *cached.ranges.get(sel_idx)?;
        let msg = app.messages.get(sel_idx)?;
        Some(VisibleSelection {
            range,
            scope: MessageScope::Chat,
            msg_index: sel_idx,
            show_thread_action: is_channel && msg.parent_msg_id.is_none(),
            theme: &ui.theme,
        })
    });

    render_scrolled_stream_with_selection(
        frame,
        message_area,
        &cached,
        offset,
        height,
        selection,
        hitmap,
    );
}

pub(crate) fn apply_prepend_anchor(ui: &mut UiState, new_total_lines: usize, height: usize) {
    if let Some((old_total_lines, old_offset)) = ui.pending_prepend_anchor.take() {
        if !ui.chat_scroll.follow_tail && old_total_lines > 0 && new_total_lines > old_total_lines {
            let delta = new_total_lines - old_total_lines;
            let new_max_off = new_total_lines.saturating_sub(height);
            let anchored_offset = old_offset.saturating_add(delta).min(new_max_off);
            ui.chat_scroll.scroll_up = new_max_off
                .saturating_sub(anchored_offset)
                .min(u16::MAX as usize) as u16;
        }
    }
}

pub(crate) fn apply_append_anchor(ui: &mut UiState, new_total_lines: usize, height: usize) {
    if let Some(old_offset) = ui.pending_append_anchor.take() {
        if !ui.chat_scroll.follow_tail && ui.chat_scroll.scroll_up > 0 && new_total_lines > height {
            let new_max_off = new_total_lines.saturating_sub(height);
            let anchored_offset = old_offset.min(new_max_off);
            ui.chat_scroll.scroll_up = new_max_off
                .saturating_sub(anchored_offset)
                .min(u16::MAX as usize) as u16;
        }
    }
}

pub(crate) fn build_history_banner_line(
    loading_older: bool,
    oldest_reached: bool,
    history_error: Option<&str>,
    has_messages: bool,
    theme: &Theme,
    width: usize,
) -> Option<RenderedLine> {
    let width = width.max(12);
    if loading_older {
        return Some(RenderedLine::plain(Line::from(Span::styled(
            truncate("  ⟳ Loading older messages...", width),
            theme.accent_style().add_modifier(Modifier::BOLD),
        ))));
    }
    if let Some(err) = history_error {
        let text = format!("  ⚠ {err}  [o / click to retry]");
        return Some(RenderedLine::clickable(
            Line::from(Span::styled(
                truncate(&text, width),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            )),
            HitTarget::LoadOlderMessages,
        ));
    }
    if oldest_reached {
        if has_messages {
            let label = "── Beginning of conversation ──";
            let label_w = UnicodeWidthStr::width(label);
            let left_pad = width.saturating_sub(label_w) / 2;
            let centered = format!("{}{}", " ".repeat(left_pad), label);
            return Some(RenderedLine::plain(Line::from(Span::styled(
                truncate(&centered, width),
                theme.muted_style(),
            ))));
        }
        return None;
    }
    let pill = "  [ ↑ Scroll up or press o / H to load older messages ]";
    Some(RenderedLine::clickable(
        Line::from(Span::styled(truncate(pill, width), theme.muted_style())),
        HitTarget::LoadOlderMessages,
    ))
}

pub(crate) struct VisibleSelection<'a> {
    pub range: (usize, usize),
    pub scope: MessageScope,
    pub msg_index: usize,
    pub show_thread_action: bool,
    pub theme: &'a Theme,
}

pub fn render_scrolled_lines(
    frame: &mut Frame,
    area: Rect,
    lines: &[RenderedLine],
    offset: usize,
    height: usize,
    hitmap: &mut HitMap,
) {
    render_scrolled_lines_with_selection(frame, area, lines, offset, height, None, hitmap);
}

pub(crate) fn render_scrolled_lines_with_selection(
    frame: &mut Frame,
    area: Rect,
    lines: &[RenderedLine],
    offset: usize,
    height: usize,
    selection: Option<VisibleSelection<'_>>,
    hitmap: &mut HitMap,
) {
    let end = offset.saturating_add(height).min(lines.len());
    let slice = lines.get(offset..end).unwrap_or(&[]);
    let width = area.width as usize;

    let mut visible: Vec<Line> = Vec::with_capacity(slice.len());
    for (row, rendered) in slice.iter().enumerate() {
        let global_idx = offset + row;
        let y = area.y + row as u16;
        if let Some(sel) = selection
            .as_ref()
            .filter(|sel| global_idx >= sel.range.0 && global_idx < sel.range.1)
        {
            let mut decorated = rendered.clone();
            apply_selection_to_line(
                &mut decorated,
                global_idx == sel.range.0,
                sel.scope,
                sel.msg_index,
                width,
                sel.theme,
                sel.show_thread_action,
            );
            visible.push(decorated.line);
            if let Some(target) = decorated.target {
                hitmap.add_line(area.x, y, area.width, target);
            }
            for &(col_off, w, target) in &decorated.inline_targets {
                let x = area.x.saturating_add(col_off);
                if x < area.x + area.width {
                    let clamped = w.min((area.x + area.width).saturating_sub(x));
                    hitmap.add_line(x, y, clamped, target);
                }
            }
        } else {
            visible.push(rendered.line.clone());
            if let Some(target) = rendered.target {
                hitmap.add_line(area.x, y, area.width, target);
            }
            for &(col_off, w, target) in &rendered.inline_targets {
                let x = area.x.saturating_add(col_off);
                if x < area.x + area.width {
                    let clamped = w.min((area.x + area.width).saturating_sub(x));
                    hitmap.add_line(x, y, clamped, target);
                }
            }
        }
    }
    frame.render_widget(Paragraph::new(visible), area);
}

#[inline]
pub(super) fn remap_hit_target_msg_index(target: HitTarget, msg_index: usize) -> HitTarget {
    match target {
        HitTarget::Message { scope, .. } => HitTarget::Message { scope, msg_index },
        HitTarget::Reaction {
            scope,
            reaction_index,
            ..
        } => HitTarget::Reaction {
            scope,
            msg_index,
            reaction_index,
        },
        HitTarget::Attachment {
            scope,
            attach_index,
            ..
        } => HitTarget::Attachment {
            scope,
            msg_index,
            attach_index,
        },
        HitTarget::OpenThread { .. } => HitTarget::OpenThread { msg_index },
        HitTarget::InlineAction { scope, action, .. } => HitTarget::InlineAction {
            scope,
            msg_index,
            action,
        },
        other => other,
    }
}

pub(super) fn render_scrolled_stream_with_selection(
    frame: &mut Frame,
    area: Rect,
    stream: &ChatStream,
    offset: usize,
    height: usize,
    selection: Option<VisibleSelection<'_>>,
    hitmap: &mut HitMap,
) {
    let width = area.width as usize;
    let total = stream.total_lines();
    let end = offset.saturating_add(height).min(total);
    let mut visible: Vec<Line> = Vec::with_capacity(end.saturating_sub(offset));

    stream.for_each_visible_line(offset, height, |global_idx, rendered, msg_index_opt| {
        let row = global_idx - offset;
        let y = area.y + row as u16;
        let remap = |t: HitTarget| match msg_index_opt {
            Some(idx) => remap_hit_target_msg_index(t, idx),
            None => t,
        };
        if let Some(sel) = selection
            .as_ref()
            .filter(|sel| global_idx >= sel.range.0 && global_idx < sel.range.1)
        {
            let mut decorated = rendered.clone();
            apply_selection_to_line(
                &mut decorated,
                global_idx == sel.range.0,
                sel.scope,
                sel.msg_index,
                width,
                sel.theme,
                sel.show_thread_action,
            );
            visible.push(decorated.line);
            if let Some(target) = decorated.target {
                hitmap.add_line(area.x, y, area.width, remap(target));
            }
            for &(col_off, w, target) in &decorated.inline_targets {
                let x = area.x.saturating_add(col_off);
                if x < area.x + area.width {
                    let clamped = w.min((area.x + area.width).saturating_sub(x));
                    hitmap.add_line(x, y, clamped, remap(target));
                }
            }
        } else {
            visible.push(rendered.line.clone());
            if let Some(target) = rendered.target {
                hitmap.add_line(area.x, y, area.width, remap(target));
            }
            for &(col_off, w, target) in &rendered.inline_targets {
                let x = area.x.saturating_add(col_off);
                if x < area.x + area.width {
                    let clamped = w.min((area.x + area.width).saturating_sub(x));
                    hitmap.add_line(x, y, clamped, remap(target));
                }
            }
        }
    });

    frame.render_widget(Paragraph::new(visible), area);
}
