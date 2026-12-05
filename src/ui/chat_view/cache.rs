//! Per-message `FrameLruCache`, `DualHasher`, `SmallLru`, and prefix-sum `ChatStream`
//! backed by `bitefoundry-tui-chrome::cache`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub(crate) use bitefoundry_tui_chrome::cache::DualHasher;
use bitefoundry_tui_chrome::cache::{FrameLruCache, SegmentedLineStream, SmallLru};
use chrono::Local;
use rustc_hash::{FxBuildHasher, FxHasher};
use smallvec::SmallVec;

use crate::{
    config::DensityMode,
    img_preview::{self, RenderedTerminalImage},
    models::{AttachmentInfo, MessageItem, PresenceStatus},
    ui::{app::AppState, theme::Theme},
};

#[cfg(test)]
use super::render::remap_hit_target_msg_index;
use super::{CachedStream, ChatRender, RenderedLine};

pub(crate) struct LineSliceCache(SmallLru<(u64, u64), CachedStream>);

impl LineSliceCache {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self(SmallLru::new(max_entries))
    }

    pub(crate) fn get(&mut self, key: (u64, u64)) -> Option<CachedStream> {
        self.0.get_cloned(&key)
    }

    pub(crate) fn insert(&mut self, key: (u64, u64), val: CachedStream) {
        self.0.insert(key, val);
    }
}

pub(crate) fn hash_theme_sig(h: &mut DualHasher, theme: &Theme) {
    h.write_hash(&theme.no_color);
    h.write_hash(&theme.ansi16_only);
    h.write_hash(&theme.fg_primary);
    h.write_hash(&theme.fg_secondary);
    h.write_hash(&theme.fg_muted);
    h.write_hash(&theme.fg_subtle);
    h.write_hash(&theme.bg_selected);
    h.write_hash(&theme.bg_code);
    h.write_hash(&theme.bg_card);
    h.write_hash(&theme.bg_elevated);
    h.write_hash(&theme.bg_mention_me);
    h.write_hash(&theme.fg_mention_me);
    h.write_hash(&theme.bg_reaction_me);
    h.write_hash(&theme.accent);
    h.write_hash(&theme.accent_soft);
    h.write_hash(&theme.own);
    h.write_hash(&theme.date_separator);
    h.write_hash(&theme.unread);
    h.write_hash(&theme.unread_divider);
    h.write_hash(&theme.warning);
    h.write_hash(&theme.error);
    h.write_hash(&theme.success);
    h.write_hash(&theme.code_fg);
    h.write_hash(&theme.author_palette);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChatLinesSignature {
    pub(super) prefix: (u64, u64),
    pub(super) full: (u64, u64),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_chat_lines_sig(
    conv_key: Option<&str>,
    view: &ChatRender,
    messages_gen: u64,
    messages_prefix_gen: u64,
    presences_gen: u64,
    density: DensityMode,
    unread_anchor_ts: Option<&str>,
    my_user_id: &str,
    my_display_name: Option<&str>,
    width: usize,
    hyperlinks: bool,
    show_hrefs: bool,
    inline_images: bool,
    image_cache_gen: u64,
    cell_px: (u16, u16),
    loading_older: bool,
    oldest_reached: bool,
    history_error: Option<&str>,
    theme: &Theme,
) -> ChatLinesSignature {
    let mut h = DualHasher::new(0x4348_4154_5f4c_494e);
    match conv_key {
        Some(k) => {
            h.write_hash(&1u8);
            h.write_str(k);
        }
        None => h.write_hash(&0u8),
    }
    h.write_hash(&view.is_channel);
    h.write_hash(&density);
    match unread_anchor_ts {
        Some(ts) => {
            h.write_hash(&1u8);
            h.write_str(ts);
        }
        None => h.write_hash(&0u8),
    }
    h.write_str(my_user_id);
    if let Some(dn) = my_display_name {
        h.write_hash(&1u8);
        h.write_str(dn);
    } else {
        h.write_hash(&0u8);
    }
    h.write_hash(&Local::now().date_naive());
    h.write_hash(&width);
    h.write_hash(&hyperlinks);
    h.write_hash(&show_hrefs);
    h.write_hash(&inline_images);
    h.write_hash(&image_cache_gen);
    h.write_hash(&cell_px);
    h.write_hash(&loading_older);
    h.write_hash(&oldest_reached);
    match history_error {
        Some(err) => {
            h.write_hash(&1u8);
            h.write_str(err);
        }
        None => h.write_hash(&0u8),
    }
    h.write_hash(&presences_gen);
    hash_theme_sig(&mut h, theme);
    h.write_hash(&view.messages.len());
    h.write_hash(&messages_prefix_gen);
    let Some(tail) = view.messages.last() else {
        let empty = h.finish();
        return ChatLinesSignature {
            prefix: empty,
            full: empty,
        };
    };
    // These tail fields fix its position and contribution to the unread divider.
    h.write_str(&tail.msg_id);
    h.write_str(&tail.created_at);
    h.write_hash(&tail.is_me);
    let prefix = h.finish();
    h.write_hash(&messages_gen);
    ChatLinesSignature {
        prefix,
        full: h.finish(),
    }
}

pub(super) const MSG_RENDER_CACHE_MAX: usize = 2048;

pub(super) const FLAG_SHOW_HREFS: u8 = 1 << 0;
pub(super) const FLAG_INLINE_IMAGES: u8 = 1 << 1;
pub(super) const FLAG_IS_CHANNEL: u8 = 1 << 2;
pub(super) const FLAG_IS_GROUPED: u8 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct MsgRenderKey {
    pub(super) msg_id_hash: u64,
    pub(super) rev_hash: u64,
    pub(super) env_sig: u64,
    pub(super) width: u16,
    pub(super) density: u8,
    pub(super) flags: u8,
}

#[derive(Clone)]
pub(super) struct RenderedMsg {
    pub(super) lines: Arc<[RenderedLine]>,
    pub(super) inline_images: SmallVec<[(String, AttachmentInfo); 1]>,
}

pub(super) struct MsgRenderCache(FrameLruCache<MsgRenderKey, RenderedMsg, FxBuildHasher>);

impl MsgRenderCache {
    pub(super) fn new() -> Self {
        Self(FrameLruCache::with_capacity_and_hasher(
            MSG_RENDER_CACHE_MAX,
            FxBuildHasher,
        ))
    }

    pub(super) fn bump_frame(&mut self) -> u64 {
        self.0.bump_frame()
    }

    pub(super) fn get(&mut self, key: &MsgRenderKey, frame: u64) -> Option<RenderedMsg> {
        self.0.get_cloned(key, frame)
    }

    pub(super) fn insert(&mut self, key: MsgRenderKey, frame: u64, val: RenderedMsg) {
        self.0.insert(key, frame, val);
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

pub(super) fn compute_env_sig(
    theme: &Theme,
    my_user_id: &str,
    my_display_name: Option<&str>,
    inline_images: bool,
    thumb_dims: (u16, u16),
    cell_px: (u16, u16),
) -> u64 {
    let mut h = DualHasher::new(0x454e_565f_5349_4701);
    hash_theme_sig(&mut h, theme);
    h.write_str(my_user_id);
    match my_display_name {
        Some(dn) => {
            h.write_hash(&1u8);
            h.write_str(dn);
        }
        None => h.write_hash(&0u8),
    }
    if inline_images {
        h.write_hash(&thumb_dims);
        h.write_hash(&cell_px);
        h.write_hash(&AppState::inline_image_bg(theme));
    }
    h.finish_mixed()
}

pub(super) fn resolve_author_presence_str<'a>(
    msg: &MessageItem,
    presences: Option<&'a HashMap<String, PresenceStatus>>,
    my_presence: Option<&'a PresenceStatus>,
) -> Option<&'a str> {
    if msg.is_me {
        if let Some(p) = my_presence {
            return Some(p.availability.as_str());
        }
    }
    msg.author_id
        .as_deref()
        .and_then(|id| presences.and_then(|m| m.get(id)))
        .map(|p| p.availability.as_str())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_msg_render_key(
    msg: &MessageItem,
    env_sig: u64,
    width: usize,
    density: DensityMode,
    show_hrefs: bool,
    inline_images: bool,
    is_channel: bool,
    is_grouped: bool,
    author_presence: Option<&str>,
    image_cache: Option<&HashMap<String, RenderedTerminalImage>>,
    thumb_dims: (u16, u16),
    cell_px: (u16, u16),
    bg_rgb: (u8, u8, u8),
) -> MsgRenderKey {
    let mut id_h = FxHasher::default();
    msg.conv_key.hash(&mut id_h);
    msg.msg_id.hash(&mut id_h);
    msg.msg_key.hash(&mut id_h);
    let msg_id_hash = id_h.finish();

    let mut rev_h = FxHasher::default();
    msg.deleted.hash(&mut rev_h);
    msg.parent_msg_id.is_none().hash(&mut rev_h);
    msg.author_name.hash(&mut rev_h);
    msg.is_me.hash(&mut rev_h);
    author_presence.hash(&mut rev_h);
    msg.created_at.hash(&mut rev_h);
    msg.last_modified_at.is_some().hash(&mut rev_h);
    msg.importance.hash(&mut rev_h);
    msg.subject.hash(&mut rev_h);
    msg.reply_to_author.hash(&mut rev_h);
    msg.reply_to_preview.hash(&mut rev_h);
    msg.body_html.hash(&mut rev_h);
    msg.body_plain.hash(&mut rev_h);
    msg.reply_count.hash(&mut rev_h);
    msg.attachments.len().hash(&mut rev_h);
    for att in &msg.attachments {
        att.id.hash(&mut rev_h);
        att.content_type.hash(&mut rev_h);
        att.content_url.hash(&mut rev_h);
        att.name.hash(&mut rev_h);
        att.content_json.hash(&mut rev_h);
        att.thumbnail_url.hash(&mut rev_h);
    }
    msg.mentions.len().hash(&mut rev_h);
    for m in &msg.mentions {
        m.id.hash(&mut rev_h);
        m.user_id.hash(&mut rev_h);
        m.display_name.hash(&mut rev_h);
    }
    msg.reactions.len().hash(&mut rev_h);
    for r in &msg.reactions {
        r.reaction_type.hash(&mut rev_h);
        r.count.hash(&mut rev_h);
        r.me_reacted.hash(&mut rev_h);
    }
    if inline_images && !msg.deleted {
        if let Some(cache) = image_cache.filter(|c| !c.is_empty()) {
            let eff = crate::parser::effective_attachments(msg);
            for att in eff.iter() {
                if img_preview::is_image_mime_or_name(&att.content_type, att.name.as_deref()) {
                    let key = AppState::image_cache_key(
                        &msg.msg_id,
                        &att.id,
                        thumb_dims.0,
                        thumb_dims.1,
                        cell_px,
                        bg_rgb,
                    );
                    if let Some(rendered) = cache.get(&key) {
                        1u8.hash(&mut rev_h);
                        rendered.width_px.hash(&mut rev_h);
                        rendered.height_px.hash(&mut rev_h);
                        rendered.format_label.hash(&mut rev_h);
                        rendered.lines.len().hash(&mut rev_h);
                    } else {
                        0u8.hash(&mut rev_h);
                    }
                }
            }
        }
    }

    let mut flags = 0u8;
    if show_hrefs {
        flags |= FLAG_SHOW_HREFS;
    }
    if inline_images {
        flags |= FLAG_INLINE_IMAGES;
    }
    if is_channel {
        flags |= FLAG_IS_CHANNEL;
    }
    if is_grouped {
        flags |= FLAG_IS_GROUPED;
    }
    let density_byte = match density {
        DensityMode::Cozy => 0,
        DensityMode::Compact => 1,
    };

    MsgRenderKey {
        msg_id_hash,
        rev_hash: rev_h.finish(),
        env_sig,
        width: width.min(u16::MAX as usize) as u16,
        density: density_byte,
        flags,
    }
}

pub(crate) fn collect_msg_inline_images(
    msg: &MessageItem,
) -> SmallVec<[(String, AttachmentInfo); 1]> {
    let mut out = SmallVec::new();
    if msg.deleted {
        return out;
    }
    let eff = crate::parser::effective_attachments(msg);
    for att in eff.iter() {
        if img_preview::is_image_mime_or_name(&att.content_type, att.name.as_deref()) {
            out.push((msg.msg_id.clone(), att.clone()));
        }
    }
    out
}

#[derive(Clone)]
pub(super) struct ChatStream {
    pub(super) signature: ChatLinesSignature,
    pub(super) stream: SegmentedLineStream<RenderedLine, Option<usize>>,
    pub(super) ranges: Arc<[(usize, usize)]>,
    pub(super) inline_images: Arc<[(usize, String, AttachmentInfo)]>,
}

impl ChatStream {
    #[inline]
    pub(super) fn total_lines(&self) -> usize {
        self.stream.total_lines()
    }

    /// Slices only the visible viewport `offset..(offset + height)` in O(log S) via
    /// [`SegmentedLineStream::for_each_visible_line`] without cloning a flat `Vec`.
    pub(super) fn for_each_visible_line(
        &self,
        offset: usize,
        height: usize,
        mut f: impl FnMut(usize, &RenderedLine, Option<usize>),
    ) {
        self.stream
            .for_each_visible_line(offset, height, |global_idx, _local_idx, meta, line| {
                f(global_idx, line, *meta);
            });
    }

    #[cfg(test)]
    pub(super) fn flatten_lines(&self) -> Vec<RenderedLine> {
        let mut out = Vec::with_capacity(self.total_lines());
        for (msg_index_opt, lines) in self.stream.segments() {
            for line in lines.iter() {
                if let Some(msg_index) = *msg_index_opt {
                    let mut remapped = line.clone();
                    remapped.target = remapped
                        .target
                        .map(|t| remap_hit_target_msg_index(t, msg_index));
                    for (_, _, t) in &mut remapped.inline_targets {
                        *t = remap_hit_target_msg_index(*t, msg_index);
                    }
                    out.push(remapped);
                } else {
                    out.push(line.clone());
                }
            }
        }
        out
    }
}

thread_local! {
    pub(super) static CHAT_LINES_CACHE: RefCell<Option<ChatStream>> = const { RefCell::new(None) };
    pub(super) static MSG_RENDER_CACHE: RefCell<MsgRenderCache> = RefCell::new(MsgRenderCache::new());
    #[cfg(test)]
    pub(super) static RENDERED_MESSAGE_BODIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
