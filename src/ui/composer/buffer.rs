//! Text buffer editing, cursor movement, selection, and undo/redo history.

use std::ops::Range;

use super::{
    layout::{byte_at_col, line_col, line_ranges, next_boundary, normalize, prev_boundary},
    ComposerState, Snapshot, MAX_UNDO,
};

impl ComposerState {
    // ------------------------------------------------------------------
    // Editing
    // ------------------------------------------------------------------

    pub fn insert_char(&mut self, ch: char) {
        if ch == '\r' {
            return;
        }
        if self.subject_focused {
            if ch != '\n' {
                let pos = self.subject_cursor.min(self.subject.len());
                self.subject.insert(pos, ch);
                self.subject_cursor = pos + ch.len_utf8();
            }
            return;
        }
        let mut buf = [0u8; 4];
        self.insert_replacing_selection(ch.encode_utf8(&mut buf));
    }

    pub fn insert_str(&mut self, value: &str) {
        let value = normalize(value);
        if value.is_empty() {
            return;
        }
        if self.subject_focused {
            let single = value.replace('\n', " ");
            let pos = self.subject_cursor.min(self.subject.len());
            self.subject.insert_str(pos, &single);
            self.subject_cursor = pos + single.len();
            return;
        }
        self.insert_replacing_selection(&value);
    }

    fn insert_replacing_selection(&mut self, value: &str) {
        if let Some((start, end)) = self.selection_range() {
            self.record();
            let start_char = self.text[..start].chars().count();
            let removed_chars = self.text[start..end].chars().count();
            let inserted_chars = value.chars().count();
            self.text.replace_range(start..end, value);
            self.cursor = start + value.len();
            self.anchor = None;
            self.adjust_mentions(start_char, removed_chars, inserted_chars);
        } else {
            self.insert_at(self.cursor, value);
        }
    }

    pub fn newline(&mut self) {
        if self.subject_focused {
            self.subject_focused = false;
            return;
        }
        self.insert_char('\n');
    }

    pub fn backspace(&mut self) {
        if self.subject_focused {
            if self.subject_cursor == 0 {
                return;
            }
            if let Some(prev) = prev_boundary(&self.subject, self.subject_cursor) {
                self.subject.replace_range(prev..self.subject_cursor, "");
                self.subject_cursor = prev;
            }
            return;
        }
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let Some(prev) = prev_boundary(&self.text, self.cursor) else {
            return;
        };
        self.delete_range(prev..self.cursor);
    }

    pub fn delete_forward(&mut self) {
        if self.subject_focused {
            if let Some(next) = next_boundary(&self.subject, self.subject_cursor) {
                self.subject.replace_range(self.subject_cursor..next, "");
            }
            return;
        }
        if self.delete_selection() {
            return;
        }
        if let Some(next) = next_boundary(&self.text, self.cursor) {
            self.delete_range(self.cursor..next);
        }
    }

    pub fn delete_word_backward(&mut self) {
        if self.subject_focused {
            if self.subject_cursor == 0 {
                return;
            }
            let head = &self.subject[..self.subject_cursor.min(self.subject.len())];
            let mut idx = head.len();
            while let Some((pos, ch)) = head[..idx].char_indices().next_back() {
                if ch.is_whitespace() {
                    idx = pos;
                } else {
                    break;
                }
            }
            while let Some((pos, ch)) = head[..idx].char_indices().next_back() {
                if !ch.is_whitespace() {
                    idx = pos;
                } else {
                    break;
                }
            }
            self.subject.replace_range(idx..self.subject_cursor, "");
            self.subject_cursor = idx;
            return;
        }
        if self.delete_selection() {
            return;
        }
        let pos = self.cursor.min(self.text.len());
        if pos == 0 {
            return;
        }
        let head = &self.text[..pos];
        let mut idx = head.len();
        while let Some((p, ch)) = head[..idx].char_indices().next_back() {
            if ch.is_whitespace() && ch != '\n' {
                idx = p;
            } else {
                break;
            }
        }
        if idx == head.len() {
            if let Some((p, '\n')) = head.char_indices().next_back() {
                self.delete_range(p..pos);
                return;
            }
        }
        while let Some((p, ch)) = head[..idx].char_indices().next_back() {
            if !ch.is_whitespace() {
                idx = p;
            } else {
                break;
            }
        }
        if idx < pos {
            self.delete_range(idx..pos);
        }
    }

    pub fn clear(&mut self) {
        if self.text.is_empty()
            && self.subject.is_empty()
            && self.mentions.is_empty()
            && self.pending_images.is_empty()
        {
            return;
        }
        self.record();
        self.text.clear();
        self.cursor = 0;
        self.subject.clear();
        self.subject_cursor = 0;
        self.subject_focused = false;
        self.anchor = None;
        self.mentions.clear();
        self.pending_images.clear();
        self.pending_preview = None;
        self.popup.close();
    }

    pub fn reset_after_send(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.subject.clear();
        self.subject_cursor = 0;
        self.subject_focused = false;
        self.anchor = None;
        self.mentions.clear();
        self.pending_images.clear();
        self.pending_preview = None;
        self.reply = None;
        self.popup.close();
        self.undo.clear();
        self.redo.clear();
    }

    pub fn load_text(&mut self, value: &str) {
        self.text = normalize(value);
        self.cursor = self.text.len();
        self.subject.clear();
        self.subject_cursor = 0;
        self.subject_focused = false;
        self.anchor = None;
        self.mentions.clear();
        self.pending_images.clear();
        self.pending_preview = None;
        self.popup.close();
        self.undo.clear();
        self.redo.clear();
    }

    fn insert_at(&mut self, pos: usize, value: &str) {
        if value.is_empty() || pos > self.text.len() || !self.text.is_char_boundary(pos) {
            return;
        }
        self.record();
        let start_char = self.text[..pos].chars().count();
        let inserted_chars = value.chars().count();
        self.text.insert_str(pos, value);
        self.cursor = pos + value.len();
        self.anchor = None;
        self.adjust_mentions(start_char, 0, inserted_chars);
    }

    fn delete_range(&mut self, range: Range<usize>) {
        if range.start >= range.end {
            return;
        }
        self.record();
        let start_char = self.text[..range.start].chars().count();
        let removed_chars = self.text[range.clone()].chars().count();
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = None;
        self.adjust_mentions(start_char, removed_chars, 0);
    }

    // ------------------------------------------------------------------
    // Selection / Cursor
    // ------------------------------------------------------------------

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(if anchor < self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        })
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        self.text.get(start..end)
    }

    pub fn select_all(&mut self) {
        if self.text.is_empty() {
            self.anchor = None;
            return;
        }
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    pub fn delete_selection(&mut self) -> bool {
        match self.selection_range() {
            Some((start, end)) => {
                self.delete_range(start..end);
                true
            }
            None => false,
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if self.subject_focused {
            if let Some(prev) = prev_boundary(&self.subject, self.subject_cursor) {
                self.subject_cursor = prev;
            }
            return;
        }
        if !extend {
            if let Some((start, _)) = self.selection_range() {
                self.anchor = None;
                self.cursor = start;
                return;
            }
        }
        if let Some(prev) = prev_boundary(&self.text, self.cursor) {
            self.move_to(prev, extend);
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if self.subject_focused {
            if let Some(next) = next_boundary(&self.subject, self.subject_cursor) {
                self.subject_cursor = next;
            }
            return;
        }
        if !extend {
            if let Some((_, end)) = self.selection_range() {
                self.anchor = None;
                self.cursor = end;
                return;
            }
        }
        if let Some(next) = next_boundary(&self.text, self.cursor) {
            self.move_to(next, extend);
        }
    }

    pub fn move_up(&mut self, extend: bool) {
        if self.subject_focused {
            return;
        }
        let (line, col) = line_col(&self.text, self.cursor);
        let ranges = line_ranges(&self.text);
        if line == 0 {
            self.move_to(0, extend);
            return;
        }
        let (start, end) = ranges[line - 1];
        let target = byte_at_col(&self.text, start, end, col);
        self.move_to(target, extend);
    }

    pub fn move_down(&mut self, extend: bool) {
        if self.subject_focused {
            self.subject_focused = false;
            return;
        }
        let (line, col) = line_col(&self.text, self.cursor);
        let ranges = line_ranges(&self.text);
        if line + 1 >= ranges.len() {
            self.move_to(self.text.len(), extend);
            return;
        }
        let (start, end) = ranges[line + 1];
        let target = byte_at_col(&self.text, start, end, col);
        self.move_to(target, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        if self.subject_focused {
            self.subject_cursor = 0;
            return;
        }
        let (line, _) = line_col(&self.text, self.cursor);
        let (start, _) = line_ranges(&self.text)[line];
        self.move_to(start, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        if self.subject_focused {
            self.subject_cursor = self.subject.len();
            return;
        }
        let (line, _) = line_col(&self.text, self.cursor);
        let (_, end) = line_ranges(&self.text)[line];
        self.move_to(end, extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        if self.subject_focused {
            self.subject_cursor = 0;
            return;
        }
        self.move_to(0, extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        if self.subject_focused {
            self.subject_cursor = self.subject.len();
            return;
        }
        self.move_to(self.text.len(), extend);
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = pos.min(self.text.len());
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = pos;
    }

    // ------------------------------------------------------------------
    // Undo / Redo
    // ------------------------------------------------------------------

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            mentions: self.mentions.clone(),
        }
    }

    pub(super) fn record(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.popup.close();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.snapshot());
        self.restore(next);
        true
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor = self.cursor.saturating_sub(1);
        }
        self.mentions = snapshot.mentions;
        self.anchor = None;
        self.popup.close();
    }
}
