//! Multiline Markdown composer: UTF-8 char-boundary cursor/selection/undo/redo,
//! optional Channel Subject field (`Ctrl+S`), `@mention` autocomplete, quoted reply,
//! clipboard image paste (RGBA -> PNG `InlineImageUpload`), and external `$EDITOR`.

mod attachments;
mod buffer;
mod editor;
mod layout;
mod mentions;
mod render;
#[cfg(test)]
mod tests;

use crate::{
    img_preview::RenderedTerminalImage,
    models::{InlineImageUpload, MentionInfo},
    ui::overlays::mentions::MentionPopup,
};

pub use self::attachments::encode_rgba_to_png;
pub use self::editor::external_edit;
pub use self::layout::{normalize, text_layout};
pub use self::render::draw;

const MAX_UNDO: usize = 200;
pub const SUBJECT_PREFIX: &str = "Subject: ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyPreview {
    pub msg_id: String,
    pub author: String,
    pub text: String,
}

impl ReplyPreview {
    pub fn summary(&self, width: usize) -> String {
        layout::truncate_display(&self.text.replace('\n', " "), width)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionRef {
    pub user_id: String,
    pub display_name: String,
    pub start: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Default)]
struct Snapshot {
    text: String,
    cursor: usize,
    mentions: Vec<MentionRef>,
}

#[derive(Debug, Clone)]
pub struct ComposerState {
    text: String,
    cursor: usize,
    pub subject: String,
    pub subject_cursor: usize,
    pub subject_focused: bool,
    pub reply: Option<ReplyPreview>,
    mentions: Vec<MentionRef>,
    pub pending_images: Vec<InlineImageUpload>,
    pub pending_preview: Option<RenderedTerminalImage>,
    pub last_inner_width: u16,
    anchor: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    pub popup: MentionPopup,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            subject: String::new(),
            subject_cursor: 0,
            subject_focused: false,
            reply: None,
            mentions: Vec::new(),
            pending_images: Vec::new(),
            pending_preview: None,
            last_inner_width: 72,
            anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            popup: MentionPopup::default(),
        }
    }
}

impl ComposerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.subject.trim().is_empty()
            && self.pending_images.is_empty()
    }

    /// True when the composer text buffer itself has zero characters (used for empty-composer arrow scroll).
    pub fn has_no_text(&self) -> bool {
        self.text.is_empty()
    }

    pub fn reply(&self) -> Option<&ReplyPreview> {
        self.reply.as_ref()
    }

    pub fn mentions(&self) -> &[MentionRef] {
        &self.mentions
    }

    pub fn compiled_mentions(&self) -> Vec<MentionInfo> {
        self.mentions
            .iter()
            .enumerate()
            .map(|(idx, m)| MentionInfo {
                id: idx as i32,
                user_id: m.user_id.clone(),
                display_name: m.display_name.clone(),
            })
            .collect()
    }

    pub fn subject_to_send(&self) -> Option<String> {
        let s = self.subject.trim();
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    }

    pub fn line_count(&self) -> usize {
        self.text.split('\n').count().max(1)
    }

    pub fn desired_height(&self, show_subject: bool, inline_images: bool) -> u16 {
        let mut extra = 0u16;
        if show_subject {
            extra += 1;
        }
        if self.reply.is_some() && show_subject {
            extra += 1;
        }
        if !self.pending_images.is_empty() {
            extra += 1;
            if inline_images {
                if let Some(ref preview) = self.pending_preview {
                    extra = extra.saturating_add(preview.rows.min(4));
                }
            }
        }
        let wrap_width = self.last_inner_width.max(1) as usize;
        let (visual_lines, _, _) = text_layout(&self.text, wrap_width, self.cursor);
        let body_lines = (visual_lines.len() as u16).clamp(1, 8);
        (1 + extra + body_lines).clamp(2, 13)
    }
}
