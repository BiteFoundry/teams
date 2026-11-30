//! Per-message cozy and compact card/row rendering (headers, badges, reactions, thread pills).

mod compact;
mod cozy;

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};

use crate::{
    config::DensityMode,
    img_preview::RenderedTerminalImage,
    models::{MessageItem, PresenceStatus},
    ui::{hitmap::MessageScope, theme::Theme},
};

use super::{selection::apply_selection_to_lines, RenderedLine};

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
        DensityMode::Cozy => cozy::render_message_cozy(out, msg, msg_index, ctx),
        DensityMode::Compact => compact::render_message_compact(out, msg, msg_index, ctx),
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

fn author_name_style(msg: &MessageItem, theme: &Theme) -> Style {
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

fn resolve_author_presence<'a>(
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
