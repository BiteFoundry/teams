//! Reply context, `@mention` range tracking, and mention popup autocomplete integration.

use crate::models::MemberInfo;

use super::{ComposerState, MentionRef, ReplyPreview};

impl ComposerState {
    pub(super) fn adjust_mentions(&mut self, start_char: usize, removed: usize, inserted: usize) {
        if removed == 0 && inserted == 0 {
            return;
        }
        let end_char = start_char + removed;
        let mut kept = Vec::with_capacity(self.mentions.len());

        for mention in &self.mentions {
            let m_start = mention.start.saturating_sub(1);
            let m_end = m_start + mention.len;

            if removed == 0 {
                let mut next = mention.clone();
                if start_char <= m_start {
                    next.start += inserted;
                    kept.push(next);
                } else if start_char < m_end {
                    continue;
                } else {
                    kept.push(next);
                }
                continue;
            }

            if m_start < end_char && m_end > start_char {
                continue;
            }
            let mut next = mention.clone();
            if m_start >= end_char {
                let shifted = next.start as isize - removed as isize + inserted as isize;
                next.start = shifted.max(1) as usize;
            } else if start_char < m_start {
                let shifted = next.start as isize + inserted as isize;
                next.start = shifted.max(1) as usize;
            }
            kept.push(next);
        }

        self.mentions = kept;
    }

    pub fn clear_reply(&mut self) {
        self.reply = None;
    }

    pub fn set_reply(&mut self, reply: ReplyPreview) {
        self.reply = Some(reply);
    }

    pub fn reference_mentions(&mut self, members: &[MemberInfo]) {
        if self.subject_focused {
            self.popup.close();
            return;
        }
        self.popup.refresh(&self.text, self.cursor, members);
    }

    pub fn mention_active(&self) -> bool {
        self.popup.active
    }

    pub fn mention_next(&mut self) {
        self.popup.next();
    }

    pub fn mention_prev(&mut self) {
        self.popup.prev();
    }

    pub fn close_mentions(&mut self) {
        self.popup.close();
    }

    pub fn accept_mention(&mut self) -> bool {
        if !self.popup.active {
            return false;
        }
        let Some(candidate) = self.popup.current().cloned() else {
            self.popup.close();
            return false;
        };
        let start = self.popup.start;
        let end = self.cursor;
        if start > end
            || end > self.text.len()
            || !self.text.is_char_boundary(start)
            || !self.text.is_char_boundary(end)
        {
            self.popup.close();
            return false;
        }

        let insert = format!("@{} ", candidate.display_name);
        let start_char = self.text[..start].chars().count();
        let removed_chars = self.text[start..end].chars().count();

        self.record();
        self.text.replace_range(start..end, &insert);
        self.cursor = start + insert.len();
        self.anchor = None;
        self.adjust_mentions(start_char, removed_chars, insert.chars().count());
        self.mentions.push(MentionRef {
            user_id: candidate.user_id,
            display_name: candidate.display_name.clone(),
            start: start_char + 1,
            len: candidate.display_name.chars().count(),
        });
        self.popup.close();
        true
    }
}
