//! Text layout, soft-wrapping, UTF-8 char boundary navigation, and display window slicing.

use unicode_width::UnicodeWidthChar;

pub fn text_layout(text: &str, width: usize, cursor: usize) -> (Vec<(usize, usize)>, usize, usize) {
    let width = width.max(1);
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut row = 0usize;
    let mut col = 0usize;
    let mut line_start = 0usize;
    let mut cursor_pos: Option<(usize, usize)> = None;

    for (index, ch) in text.char_indices() {
        if ch == '\n' {
            if index == cursor {
                cursor_pos = Some((row, col));
            }
            lines.push((line_start, index));
            row += 1;
            col = 0;
            line_start = index + 1;
            continue;
        }
        let char_width = if ch == '\t' {
            4
        } else {
            UnicodeWidthChar::width(ch).unwrap_or(0)
        };
        if col > 0 && col + char_width > width {
            lines.push((line_start, index));
            row += 1;
            col = 0;
            line_start = index;
        }
        if index == cursor {
            cursor_pos = Some((row, col));
        }
        col += char_width;
    }
    if cursor >= text.len() {
        cursor_pos = Some((row, col));
    }
    lines.push((line_start, text.len()));

    let (cursor_row, cursor_col) = cursor_pos.unwrap_or((row, col));
    (lines, cursor_row, cursor_col)
}

pub(super) fn line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, index));
            start = index + 1;
        }
    }
    ranges.push((start, text.len()));
    ranges
}

pub(super) fn line_col(text: &str, cursor: usize) -> (usize, usize) {
    let ranges = line_ranges(text);
    let cursor = cursor.min(text.len());
    let mut line = 0;
    for (index, &(start, end)) in ranges.iter().enumerate() {
        if cursor <= end && cursor >= start {
            line = index;
            break;
        }
    }
    let (start, _) = ranges[line];
    (line, text[start..cursor.min(text.len())].chars().count())
}

pub(super) fn byte_at_col(text: &str, start: usize, end: usize, col: usize) -> usize {
    let mut pos = start;
    for (count, ch) in text[start..end].chars().enumerate() {
        if count >= col {
            break;
        }
        pos += ch.len_utf8();
    }
    pos
}

pub(super) fn prev_boundary(text: &str, cursor: usize) -> Option<usize> {
    if cursor == 0 || cursor > text.len() {
        return None;
    }
    let mut prev = cursor - 1;
    while !text.is_char_boundary(prev) {
        if prev == 0 {
            return None;
        }
        prev -= 1;
    }
    Some(prev)
}

pub(super) fn next_boundary(text: &str, cursor: usize) -> Option<usize> {
    if cursor >= text.len() {
        return None;
    }
    let ch = text[cursor..].chars().next()?;
    Some(cursor + ch.len_utf8())
}

pub fn normalize(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

pub(super) fn truncate_display(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = if ch == '\t' {
            4
        } else {
            UnicodeWidthChar::width(ch).unwrap_or(0)
        };
        if used + w > width {
            break;
        }
        if ch == '\t' {
            out.push_str("    ");
        } else {
            out.push(ch);
        }
        used += w;
    }
    out
}

pub(super) fn slice_display_window(text: &str, cursor: usize, max_width: usize) -> (String, usize) {
    if max_width == 0 {
        return (String::new(), 0);
    }
    let mut safe_cursor = cursor.min(text.len());
    while safe_cursor > 0 && !text.is_char_boundary(safe_cursor) {
        safe_cursor -= 1;
    }
    let cursor_total_col: usize = text[..safe_cursor]
        .chars()
        .map(|ch| {
            if ch == '\t' {
                1
            } else {
                UnicodeWidthChar::width(ch).unwrap_or(0)
            }
        })
        .sum();
    let scroll_col = if cursor_total_col < max_width {
        0
    } else {
        cursor_total_col.saturating_sub(max_width.saturating_sub(1))
    };

    let mut out = String::new();
    let mut col = 0usize;
    let mut start_col: Option<usize> = None;
    let mut vis_w = 0usize;
    for ch in text.chars() {
        let display_ch = if ch == '\t' { ' ' } else { ch };
        let cw = UnicodeWidthChar::width(display_ch).unwrap_or(0);
        if col < scroll_col {
            col += cw;
            continue;
        }
        if start_col.is_none() {
            start_col = Some(col);
        }
        if vis_w + cw > max_width {
            break;
        }
        out.push(display_ch);
        vis_w += cw;
        col += cw;
    }
    let origin = start_col.unwrap_or(col);
    let cursor_col = cursor_total_col
        .saturating_sub(origin)
        .min(max_width.saturating_sub(1));
    (out, cursor_col)
}
