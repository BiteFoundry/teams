//! Message body block layout, attachment chips, and inline image thumbnails.

use std::collections::HashMap;

use ratatui::{
    style::Modifier,
    text::{Line, Span},
};
use smallvec::smallvec;
use unicode_width::UnicodeWidthStr;

use crate::{
    img_preview::{self, RenderedTerminalImage},
    models::{AttachmentInfo, MentionInfo, MessageItem, RichBlock},
    parser,
    ui::{
        app::AppState,
        hitmap::{HitTarget, MessageScope},
        theme::Theme,
    },
};

#[cfg(test)]
use super::cache::RENDERED_MESSAGE_BODIES;
use super::{
    rich_text::{render_rich_blocks_inner, resolve_attachment_index, truncate},
    RenderedLine,
};

pub(super) struct BodyBlockCtx<'a> {
    pub(super) indent: &'a str,
    pub(super) indent_col: u16,
    pub(super) theme: &'a Theme,
    pub(super) width: usize,
    pub(super) my_user_id: &'a str,
    pub(super) my_display_name: Option<&'a str>,
    pub(super) mentions: &'a [MentionInfo],
    pub(super) scope: MessageScope,
    pub(super) msg_index: usize,
    pub(super) target: HitTarget,
    pub(super) image_cache: Option<&'a HashMap<String, RenderedTerminalImage>>,
    pub(super) thumb_dims: (u16, u16),
    pub(super) cell_px: (u16, u16),
    pub(super) show_hrefs: bool,
}

/// Renders parsed `RichBlock`s + attachments + thumbnails.
/// Returns `true` if the last emitted line is plain body text suitable for inline suffixing.
pub(super) fn render_message_body_and_attachments(
    out: &mut Vec<RenderedLine>,
    msg: &MessageItem,
    bctx: &BodyBlockCtx<'_>,
) -> bool {
    #[cfg(test)]
    RENDERED_MESSAGE_BODIES.set(RENDERED_MESSAGE_BODIES.get() + 1);

    let eff_attachments = crate::parser::effective_attachments(msg);
    let attachments = eff_attachments.as_ref();
    let parsed_blocks =
        parser::parse_message_blocks_arc(&msg.body_html, attachments, &msg.mentions);
    let fallback_blocks: Vec<RichBlock>;
    let blocks: &[RichBlock] = if parsed_blocks.is_empty() && !msg.body_plain.trim().is_empty() {
        fallback_blocks = parser::html_in::parse_plain_markdown_blocks(&msg.body_plain);
        &fallback_blocks
    } else {
        &parsed_blocks
    };

    let mut emitted_attach_indices: Vec<usize> = Vec::new();
    let mut emitted_thumb_ids: Vec<String> = Vec::new();
    let mut ended_with_text = false;

    for block in blocks {
        match block {
            RichBlock::AttachmentChip { id, name } => {
                ended_with_text = false;
                let attach_idx =
                    resolve_attachment_index(attachments, Some(id.as_str()), None).unwrap_or(0);
                emitted_attach_indices.push(attach_idx);
                let display_name = name
                    .as_deref()
                    .or_else(|| attachments.get(attach_idx).and_then(|a| a.name.as_deref()))
                    .unwrap_or("attachment");
                let is_img = attachments.get(attach_idx).is_some_and(|a| {
                    img_preview::is_image_mime_or_name(&a.content_type, a.name.as_deref())
                });
                let is_html = !is_img
                    && attachments.get(attach_idx).is_some_and(
                        crate::ui::overlays::html_preview::HtmlPreviewOverlay::is_html_attachment,
                    );
                let is_md = !is_img
                    && !is_html
                    && attachments.get(attach_idx).is_some_and(
                        crate::ui::overlays::html_preview::HtmlPreviewOverlay::is_markdown_attachment,
                    );
                let tag = if is_img {
                    "IMG "
                } else if is_html {
                    "HTML "
                } else if is_md {
                    "MD "
                } else {
                    "FILE "
                };
                let chip = format!("[{tag} {display_name}]");
                let max_chip_w = bctx.width.saturating_sub(bctx.indent_col as usize);
                let trunc_chip = truncate(&chip, max_chip_w);
                let chip_w = UnicodeWidthStr::width(trunc_chip.as_str()) as u16;
                let mut spans = Vec::new();
                if !bctx.indent.is_empty() {
                    spans.push(Span::raw(bctx.indent.to_string()));
                }
                spans.push(Span::styled(
                    trunc_chip,
                    bctx.theme.accent_style().add_modifier(Modifier::BOLD),
                ));
                out.push(RenderedLine::with_inline(
                    Line::from(spans),
                    Some(bctx.target),
                    smallvec![(
                        bctx.indent_col,
                        chip_w,
                        HitTarget::Attachment {
                            scope: bctx.scope,
                            msg_index: bctx.msg_index,
                            attach_index: attach_idx,
                        },
                    )],
                ));
                if let (Some(cache), Some(att)) = (bctx.image_cache, attachments.get(attach_idx)) {
                    if is_img && !emitted_thumb_ids.contains(&att.id) {
                        emitted_thumb_ids.push(att.id.clone());
                        emit_inline_thumb(
                            out,
                            &msg.msg_id,
                            att,
                            cache,
                            bctx.thumb_dims,
                            bctx.cell_px,
                            bctx.indent,
                            bctx.width,
                            bctx.theme,
                            bctx.scope,
                            bctx.msg_index,
                            attach_idx,
                        );
                    }
                }
            }
            RichBlock::InlineImageChip { src, index } => {
                ended_with_text = false;
                let attach_idx = resolve_attachment_index(attachments, None, Some(src.as_str()))
                    .unwrap_or(*index);
                emitted_attach_indices.push(attach_idx);
                let chip = format!("[IMG #{}]", index + 1);
                let max_chip_w = bctx.width.saturating_sub(bctx.indent_col as usize);
                let trunc_chip = truncate(&chip, max_chip_w);
                let chip_w = UnicodeWidthStr::width(trunc_chip.as_str()) as u16;
                let mut spans = Vec::new();
                if !bctx.indent.is_empty() {
                    spans.push(Span::raw(bctx.indent.to_string()));
                }
                spans.push(Span::styled(trunc_chip, bctx.theme.accent_style()));
                out.push(RenderedLine::with_inline(
                    Line::from(spans),
                    Some(bctx.target),
                    smallvec![(
                        bctx.indent_col,
                        chip_w,
                        HitTarget::Attachment {
                            scope: bctx.scope,
                            msg_index: bctx.msg_index,
                            attach_index: attach_idx,
                        },
                    )],
                ));
                if let (Some(cache), Some(att)) = (bctx.image_cache, attachments.get(attach_idx)) {
                    if !emitted_thumb_ids.contains(&att.id) {
                        emitted_thumb_ids.push(att.id.clone());
                        emit_inline_thumb(
                            out,
                            &msg.msg_id,
                            att,
                            cache,
                            bctx.thumb_dims,
                            bctx.cell_px,
                            bctx.indent,
                            bctx.width,
                            bctx.theme,
                            bctx.scope,
                            bctx.msg_index,
                            attach_idx,
                        );
                    }
                }
            }
            other => {
                ended_with_text = matches!(
                    other,
                    RichBlock::Paragraph(_)
                        | RichBlock::Heading { .. }
                        | RichBlock::Quote(_)
                        | RichBlock::BulletList(_)
                );
                render_rich_blocks_inner(
                    out,
                    std::slice::from_ref(other),
                    bctx.indent,
                    Some(bctx.target),
                    bctx.theme,
                    bctx.width,
                    bctx.my_user_id,
                    bctx.my_display_name,
                    bctx.mentions,
                    bctx.show_hrefs,
                );
            }
        }
    }

    // Emit any remaining file/reference attachments not already emitted by parser blocks
    for (idx, att) in attachments.iter().enumerate() {
        if emitted_attach_indices.contains(&idx) {
            continue;
        }
        if att
            .content_type
            .to_ascii_lowercase()
            .contains("card.adaptive")
        {
            continue;
        }
        ended_with_text = false;
        let name = att.name.as_deref().unwrap_or(&att.id);
        let is_img = img_preview::is_image_mime_or_name(&att.content_type, att.name.as_deref());
        let is_html = !is_img
            && crate::ui::overlays::html_preview::HtmlPreviewOverlay::is_html_attachment(att);
        let is_md = !is_img
            && !is_html
            && crate::ui::overlays::html_preview::HtmlPreviewOverlay::is_markdown_attachment(att);
        let tag = if is_img {
            "IMG "
        } else if is_html {
            "HTML "
        } else if is_md {
            "MD "
        } else {
            "FILE "
        };
        let chip = format!("[{tag} {name}]");
        let max_chip_w = bctx.width.saturating_sub(bctx.indent_col as usize);
        let trunc_chip = truncate(&chip, max_chip_w);
        let chip_w = UnicodeWidthStr::width(trunc_chip.as_str()) as u16;
        let mut spans = Vec::new();
        if !bctx.indent.is_empty() {
            spans.push(Span::raw(bctx.indent.to_string()));
        }
        spans.push(Span::styled(
            trunc_chip,
            bctx.theme.accent_style().add_modifier(Modifier::BOLD),
        ));
        out.push(RenderedLine::with_inline(
            Line::from(spans),
            Some(bctx.target),
            smallvec![(
                bctx.indent_col,
                chip_w,
                HitTarget::Attachment {
                    scope: bctx.scope,
                    msg_index: bctx.msg_index,
                    attach_index: idx,
                },
            )],
        ));
        if let Some(cache) = bctx.image_cache {
            if is_img && !emitted_thumb_ids.contains(&att.id) {
                emitted_thumb_ids.push(att.id.clone());
                emit_inline_thumb(
                    out,
                    &msg.msg_id,
                    att,
                    cache,
                    bctx.thumb_dims,
                    bctx.cell_px,
                    bctx.indent,
                    bctx.width,
                    bctx.theme,
                    bctx.scope,
                    bctx.msg_index,
                    idx,
                );
            }
        }
    }

    ended_with_text
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_thumb(
    out: &mut Vec<RenderedLine>,
    msg_id: &str,
    att: &AttachmentInfo,
    cache: &HashMap<String, RenderedTerminalImage>,
    thumb_dims: (u16, u16),
    cell_px: (u16, u16),
    indent: &str,
    width: usize,
    theme: &Theme,
    scope: MessageScope,
    msg_index: usize,
    attach_idx: usize,
) {
    let bg_rgb = AppState::inline_image_bg(theme);
    let key =
        AppState::image_cache_key(msg_id, &att.id, thumb_dims.0, thumb_dims.1, cell_px, bg_rgb);
    if let Some(rendered) = cache.get(&key) {
        let target = HitTarget::Attachment {
            scope,
            msg_index,
            attach_index: attach_idx,
        };
        for thumb_line in &rendered.lines {
            let mut full = Vec::new();
            if !indent.is_empty() {
                full.push(Span::raw(indent.to_string()));
            }
            full.extend(thumb_line.spans.clone());
            out.push(RenderedLine::clickable(Line::from(full), target));
        }
        let meta = format!(
            "↳ {}x{} ({}) · click or Alt+v for HD preview",
            rendered.width_px, rendered.height_px, rendered.format_label
        );
        let max_w = width.saturating_sub(UnicodeWidthStr::width(indent));
        let mut full = Vec::new();
        if !indent.is_empty() {
            full.push(Span::raw(indent.to_string()));
        }
        full.push(Span::styled(truncate(&meta, max_w), theme.muted_style()));
        out.push(RenderedLine::clickable(Line::from(full), target));
    }
}
