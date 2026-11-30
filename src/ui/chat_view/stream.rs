//! Cached stream assembly, date/unread dividers, and message grouping rules.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::DateTime;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    img_preview::{self, RenderedTerminalImage},
    models::{AttachmentInfo, MessageItem, PresenceStatus},
    ui::{
        app::{AppState, UiState},
        hitmap::MessageScope,
        theme::Theme,
    },
};

use super::{
    cache::{
        collect_msg_inline_images, compute_chat_lines_sig, compute_env_sig, compute_msg_render_key,
        resolve_author_presence_str, ChatStream, RenderedMsg, StreamSegment, CHAT_LINES_CACHE,
        MSG_RENDER_CACHE,
    },
    message::{render_message_item_with_ctx, MessageRenderCtx},
    render::build_history_banner_line,
    rich_text::{format_date, format_date_key, hyperlinks_enabled, truncate},
    ChatRender, RenderedLine,
};

pub fn build_lines(app: &AppState, ui: &UiState, width: usize) -> Vec<RenderedLine> {
    build_lines_with_hyperlinks(
        &ChatRender::from_app(app, ui),
        &ui.theme,
        width,
        hyperlinks_enabled(),
    )
}

pub(super) fn build_stream_cached(app: &mut AppState, ui: &UiState, width: usize) -> ChatStream {
    let _ = std::mem::take(&mut app.tail_message_updated);
    let hyperlinks = hyperlinks_enabled();
    let width = width.max(12);
    let mut view = ChatRender::from_app(app, ui);
    view.selected_index = None;
    let active_unread_ts = match (&ui.unread_anchor, app.active_conv_key.as_deref()) {
        (Some((conv, ts)), Some(active)) if conv == active => Some(ts.as_str()),
        _ => None,
    };

    let my_display_name = app.my_profile.as_ref().map(|p| p.display_name.as_str());
    let signature = compute_chat_lines_sig(
        app.active_conv_key.as_deref(),
        &view,
        app.messages_gen,
        app.messages_prefix_gen,
        app.presences_gen,
        ui.density,
        active_unread_ts,
        &app.my_user_id,
        my_display_name,
        width,
        hyperlinks,
        ui.show_hrefs,
        ui.inline_images,
        app.image_cache_gen,
        ui.graphics_caps.cell_px,
        app.loading_older,
        app.oldest_reached,
        app.history_error.as_deref(),
        &ui.theme,
    );
    let previous = CHAT_LINES_CACHE.take();
    if let Some(cached) = previous
        .as_ref()
        .filter(|cached| cached.signature == signature)
    {
        let result = cached.clone();
        CHAT_LINES_CACHE.set(previous);
        return result;
    }

    let thumb_cols = width.saturating_sub(4).clamp(24, 72) as u16;
    let thumb_rows = 16u16;
    let thumb_dims = (thumb_cols, thumb_rows);
    let thumbs = if ui.inline_images {
        Some(&app.image_cache)
    } else {
        None
    };
    let bg_rgb = AppState::inline_image_bg(&ui.theme);
    let env_sig = compute_env_sig(
        &ui.theme,
        &app.my_user_id,
        my_display_name,
        ui.inline_images,
        thumb_dims,
        ui.graphics_caps.cell_px,
    );

    let msg_count = view.messages.len();
    let mut segments: Vec<StreamSegment> = Vec::with_capacity(msg_count * 2 + 2);
    let mut prefix_sums: Vec<usize> = Vec::with_capacity(msg_count * 2 + 2);
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(msg_count);
    let mut inline_images: Vec<(usize, String, AttachmentInfo)> = Vec::new();
    let mut cum_lines = 0usize;

    let push_static = |line: RenderedLine,
                       segments: &mut Vec<StreamSegment>,
                       prefix_sums: &mut Vec<usize>,
                       cum_lines: &mut usize| {
        segments.push(StreamSegment::Static(line));
        *cum_lines += 1;
        prefix_sums.push(*cum_lines);
    };

    if app.active_conv_key.is_some() {
        if let Some(banner) = build_history_banner_line(
            app.loading_older,
            app.oldest_reached,
            app.history_error.as_deref(),
            !view.messages.is_empty(),
            &ui.theme,
            width,
        ) {
            push_static(banner, &mut segments, &mut prefix_sums, &mut cum_lines);
        }
    }

    let first_unread = find_first_unread(view.messages, active_unread_ts);
    let mut last_date_key: Option<String> = None;

    MSG_RENDER_CACHE.with_borrow_mut(|msg_cache| {
        let frame = msg_cache.bump_frame();
        for (msg_index, msg) in view.messages.iter().enumerate() {
            let mut just_emitted_divider = false;
            let date_key = format_date_key(&msg.created_at);
            if last_date_key.as_deref() != Some(date_key.as_str()) {
                if ui.density == DensityMode::Cozy && msg_index > 0 {
                    push_static(
                        RenderedLine::plain(Line::raw("")),
                        &mut segments,
                        &mut prefix_sums,
                        &mut cum_lines,
                    );
                }
                let date_label = format_date(&msg.created_at);
                push_static(
                    RenderedLine::plain(Line::from(Span::styled(
                        format!("── {date_label} ──"),
                        Style::default()
                            .fg(ui.theme.date_separator)
                            .add_modifier(Modifier::BOLD),
                    ))),
                    &mut segments,
                    &mut prefix_sums,
                    &mut cum_lines,
                );
                last_date_key = Some(date_key);
                just_emitted_divider = true;
            }

            let is_first_after_unread = if let Some((unread_idx, unread_count)) = first_unread {
                if msg_index == unread_idx {
                    let rule_label = if unread_count == 1 {
                        "─── 1 unread message ───".to_string()
                    } else {
                        format!("─── {unread_count} unread messages ───")
                    };
                    let rule_w = UnicodeWidthStr::width(rule_label.as_str());
                    let left_pad = width.saturating_sub(rule_w) / 2;
                    let centered = format!("{}{}", " ".repeat(left_pad), rule_label);
                    push_static(
                        RenderedLine::plain(Line::from(Span::styled(
                            truncate(&centered, width),
                            Style::default()
                                .fg(ui.theme.unread_divider)
                                .add_modifier(Modifier::BOLD),
                        ))),
                        &mut segments,
                        &mut prefix_sums,
                        &mut cum_lines,
                    );
                    just_emitted_divider = true;
                    true
                } else {
                    false
                }
            } else {
                false
            };

            let is_grouped = msg_index > 0
                && messages_groupable(&view.messages[msg_index - 1], msg, is_first_after_unread);

            if ui.density == DensityMode::Cozy
                && !is_grouped
                && !just_emitted_divider
                && msg_index > 0
            {
                push_static(
                    RenderedLine::plain(Line::raw("")),
                    &mut segments,
                    &mut prefix_sums,
                    &mut cum_lines,
                );
            }

            let author_presence =
                resolve_author_presence_str(msg, Some(&app.presences), app.my_presence.as_ref());
            let key = compute_msg_render_key(
                msg,
                env_sig,
                width,
                ui.density,
                ui.show_hrefs,
                ui.inline_images,
                view.is_channel,
                is_grouped,
                author_presence,
                thumbs,
                thumb_dims,
                ui.graphics_caps.cell_px,
                bg_rgb,
            );

            let rendered = if let Some(hit) = msg_cache.get(&key, frame) {
                hit
            } else {
                let mut msg_lines = Vec::new();
                let ctx = MessageRenderCtx {
                    scope: MessageScope::Chat,
                    is_channel: view.is_channel,
                    density: ui.density,
                    is_grouped,
                    selected: false,
                    theme: &ui.theme,
                    width,
                    my_user_id: &app.my_user_id,
                    my_display_name,
                    presences: Some(&app.presences),
                    my_presence: app.my_presence.as_ref(),
                    image_cache: thumbs,
                    thumb_dims,
                    cell_px: ui.graphics_caps.cell_px,
                    show_hrefs: ui.show_hrefs,
                };
                // Render with canonical msg_index = 0; viewport pass remaps HitTargets to `msg_index`.
                render_message_item_with_ctx(&mut msg_lines, msg, 0, &ctx);
                let built = RenderedMsg {
                    lines: Arc::from(msg_lines),
                    inline_images: collect_msg_inline_images(msg),
                };
                msg_cache.insert(key, frame, built.clone());
                built
            };

            for (msg_id, att) in &rendered.inline_images {
                inline_images.push((msg_index, msg_id.clone(), att.clone()));
            }
            let start_line = cum_lines;
            let len = rendered.lines.len();
            if len > 0 {
                cum_lines += len;
                segments.push(StreamSegment::Message {
                    msg_index,
                    lines: rendered.lines,
                });
                prefix_sums.push(cum_lines);
            }
            ranges.push((start_line, cum_lines));
        }
    });

    let cached = ChatStream {
        signature,
        segments: Arc::from(segments),
        prefix_sums: Arc::from(prefix_sums),
        ranges: Arc::from(ranges),
        inline_images: Arc::from(inline_images),
    };
    CHAT_LINES_CACHE.set(Some(cached.clone()));
    cached
}

pub fn build_lines_with_hyperlinks(
    view: &ChatRender,
    theme: &Theme,
    width: usize,
    _hyperlinks: bool,
) -> Vec<RenderedLine> {
    let width = width.max(12);
    let mut out = Vec::new();
    let _ = build_chat_body_lines(
        &mut out,
        view,
        DensityMode::Cozy,
        None,
        "",
        None,
        None,
        None,
        theme,
        width,
        None,
        (0, 0),
        img_preview::TerminalGraphicsCaps::default().cell_px,
        false,
        Vec::new(),
    );
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_chat_body_lines(
    out: &mut Vec<RenderedLine>,
    view: &ChatRender,
    density: DensityMode,
    unread_anchor_ts: Option<&str>,
    my_user_id: &str,
    my_display_name: Option<&str>,
    presences: Option<&HashMap<String, PresenceStatus>>,
    my_presence: Option<&PresenceStatus>,
    theme: &Theme,
    width: usize,
    image_cache: Option<&HashMap<String, RenderedTerminalImage>>,
    thumb_dims: (u16, u16),
    cell_px: (u16, u16),
    show_hrefs: bool,
    mut ranges: Vec<(usize, usize)>,
) -> Vec<(usize, usize)> {
    let start_index = ranges.len();
    let first_unread = find_first_unread(view.messages, unread_anchor_ts);
    let mut last_date_key = start_index
        .checked_sub(1)
        .map(|idx| format_date_key(&view.messages[idx].created_at));
    ranges.reserve(view.messages.len() - start_index);

    for (msg_index, msg) in view.messages.iter().enumerate().skip(start_index) {
        let mut just_emitted_divider = false;
        let date_key = format_date_key(&msg.created_at);
        if last_date_key.as_deref() != Some(date_key.as_str()) {
            if density == DensityMode::Cozy && msg_index > 0 {
                out.push(RenderedLine::plain(Line::raw("")));
            }
            let date_label = format_date(&msg.created_at);
            out.push(RenderedLine::plain(Line::from(Span::styled(
                format!("── {date_label} ──"),
                Style::default()
                    .fg(theme.date_separator)
                    .add_modifier(Modifier::BOLD),
            ))));
            last_date_key = Some(date_key);
            just_emitted_divider = true;
        }

        let is_first_after_unread = if let Some((unread_idx, unread_count)) = first_unread {
            if msg_index == unread_idx {
                let rule_label = if unread_count == 1 {
                    "─── 1 unread message ───".to_string()
                } else {
                    format!("─── {unread_count} unread messages ───")
                };
                let rule_w = UnicodeWidthStr::width(rule_label.as_str());
                let left_pad = width.saturating_sub(rule_w) / 2;
                let centered = format!("{}{}", " ".repeat(left_pad), rule_label);
                out.push(RenderedLine::plain(Line::from(Span::styled(
                    truncate(&centered, width),
                    Style::default()
                        .fg(theme.unread_divider)
                        .add_modifier(Modifier::BOLD),
                ))));
                just_emitted_divider = true;
                true
            } else {
                false
            }
        } else {
            false
        };

        let is_grouped = msg_index > 0
            && messages_groupable(&view.messages[msg_index - 1], msg, is_first_after_unread);

        if density == DensityMode::Cozy && !is_grouped && !just_emitted_divider && msg_index > 0 {
            out.push(RenderedLine::plain(Line::raw("")));
        }

        let start_line = out.len();
        let selected = view.selected_index == Some(msg_index);
        let ctx = MessageRenderCtx {
            scope: MessageScope::Chat,
            is_channel: view.is_channel,
            density,
            is_grouped,
            selected,
            theme,
            width,
            my_user_id,
            my_display_name,
            presences,
            my_presence,
            image_cache,
            thumb_dims,
            cell_px,
            show_hrefs,
        };
        render_message_item_with_ctx(out, msg, msg_index, &ctx);
        let end_line = out.len();
        ranges.push((start_line, end_line));
    }

    ranges
}

pub(super) fn find_first_unread(
    messages: &[MessageItem],
    unread_anchor_ts: Option<&str>,
) -> Option<(usize, usize)> {
    let anchor_ts = unread_anchor_ts?;
    let anchor_dt = DateTime::parse_from_rfc3339(anchor_ts).ok();
    let mut first_idx = None;
    let mut count = 0usize;
    for (idx, m) in messages.iter().enumerate() {
        if m.is_me {
            continue;
        }
        let newer = match (&anchor_dt, DateTime::parse_from_rfc3339(&m.created_at)) {
            (Some(a), Ok(b)) => b > *a,
            _ => m.created_at.as_str() > anchor_ts,
        };
        if newer {
            if first_idx.is_none() {
                first_idx = Some(idx);
            }
            count += 1;
        }
    }
    first_idx.map(|idx| (idx, count))
}

pub(super) fn same_sender(prev: &MessageItem, curr: &MessageItem) -> bool {
    match (
        prev.author_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        curr.author_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => prev.author_name == curr.author_name,
    }
}

pub(crate) fn messages_groupable(
    prev: &MessageItem,
    curr: &MessageItem,
    is_first_after_unread_divider: bool,
) -> bool {
    if is_first_after_unread_divider || prev.deleted || curr.deleted {
        return false;
    }
    if format_date_key(&prev.created_at) != format_date_key(&curr.created_at) {
        return false;
    }
    if !same_sender(prev, curr) {
        return false;
    }
    if !curr.subject.as_deref().unwrap_or("").trim().is_empty() {
        return false;
    }
    if curr.reply_to_id.is_some() || curr.reply_to_preview.is_some() {
        return false;
    }
    match (
        DateTime::parse_from_rfc3339(&prev.created_at),
        DateTime::parse_from_rfc3339(&curr.created_at),
    ) {
        (Ok(p), Ok(c)) => {
            let delta = c.timestamp() - p.timestamp();
            (0..=300).contains(&delta)
        }
        _ => false,
    }
}
