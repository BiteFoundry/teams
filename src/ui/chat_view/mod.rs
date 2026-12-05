//! Center main conversation view & shared rich message renderer.
//!
//! Pure line builders (`ChatRender`, `build_lines_with_hyperlinks`, `render_message_item_with_ctx`)
//! are decoupled from `GraphClient` / `Storage` so they can be unit tested directly.

mod body;
mod cache;
mod header;
mod message;
mod render;
mod rich_text;
mod selection;
mod stream;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use ratatui::text::Line;
use smallvec::SmallVec;

use crate::{
    models::{AttachmentInfo, ConversationKind, MessageItem},
    ui::{
        app::{AppState, UiState},
        hitmap::HitTarget,
    },
};

pub(crate) use self::cache::{
    collect_msg_inline_images, hash_theme_sig, DualHasher, LineSliceCache,
};
pub(crate) use self::message::{render_message_item_with_ctx, MessageRenderCtx};
#[allow(unused_imports)]
pub(crate) use self::render::{
    apply_append_anchor, apply_prepend_anchor, build_history_banner_line,
    render_scrolled_lines_with_selection, VisibleSelection,
};
pub use self::render::{draw, render_scrolled_lines};
pub use self::rich_text::{
    format_date, format_date_key, format_time, hyperlinks_enabled, reaction_emoji,
    render_rich_blocks, truncate,
};
pub(crate) use self::selection::apply_selection_to_lines;
pub(crate) use self::stream::messages_groupable;
pub use self::stream::{build_lines, build_lines_with_hyperlinks};

#[cfg(test)]
#[allow(unused_imports)]
use self::{
    cache::{
        compute_chat_lines_sig, ChatStream, MsgRenderCache, MsgRenderKey, RenderedMsg,
        CHAT_LINES_CACHE, MSG_RENDER_CACHE, MSG_RENDER_CACHE_MAX, RENDERED_MESSAGE_BODIES,
    },
    header::header_parts,
    render::render_scrolled_stream_with_selection,
    rich_text::{is_mention_for_me, resolve_attachment_index},
    selection::line_display_width,
    stream::{build_chat_body_lines, build_stream_cached},
};

/// One rendered visual line plus optional full-line and inline click targets.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub struct RenderedLine {
    pub line: Line<'static>,
    pub target: Option<HitTarget>,
    /// `(col_offset, width, target)` registered after `target` so inline chips win hit-tests.
    pub inline_targets: SmallVec<[(u16, u16, HitTarget); 2]>,
}

impl RenderedLine {
    pub fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            target: None,
            inline_targets: SmallVec::new(),
        }
    }

    pub fn clickable(line: Line<'static>, target: HitTarget) -> Self {
        Self {
            line,
            target: Some(target),
            inline_targets: SmallVec::new(),
        }
    }

    pub fn with_inline(
        line: Line<'static>,
        target: Option<HitTarget>,
        inline_targets: impl Into<SmallVec<[(u16, u16, HitTarget); 2]>>,
    ) -> Self {
        Self {
            line,
            target,
            inline_targets: inline_targets.into(),
        }
    }
}

/// Pure view struct for testing and rendering without requiring `AppState`.
pub struct ChatRender<'a> {
    pub messages: &'a [MessageItem],
    pub is_channel: bool,
    pub selected_index: Option<usize>,
}

impl<'a> ChatRender<'a> {
    pub fn from_app(app: &'a AppState, ui: &'a UiState) -> Self {
        let is_channel = app
            .active_conversation()
            .is_some_and(|c| c.kind == ConversationKind::Channel)
            || app.active_channel().is_some();
        Self {
            messages: &app.messages,
            is_channel,
            selected_index: ui.chat_scroll.selected_idx,
        }
    }
}

#[derive(Clone)]
pub(crate) struct CachedStream {
    pub lines: Arc<[RenderedLine]>,
    pub ranges: Arc<[(usize, usize)]>,
    /// `(range index, msg_id, attachment)` for every inline image, collected once per rebuild.
    pub inline_images: Arc<[(usize, String, AttachmentInfo)]>,
}
