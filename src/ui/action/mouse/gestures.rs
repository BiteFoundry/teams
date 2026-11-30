//! Hover tracking, divider/scrollbar drags, drag text selection, and wheel scrolling.

use bitefoundry_tui_mouse::extract_selection_text;
use ratatui::layout::Position;

use crate::ui::action::{composer, navigation};
use crate::ui::app::{AppState, UiState};
use crate::ui::hitmap::{DividerId, HitTarget, ScrollId};
use crate::ui::nav_pane;
use crate::ui::overlays::Overlay;

pub(in crate::ui::action) fn toggle_mouse_capture(ui: &mut UiState) {
    let enabled = ui.hover.toggle_capture();
    ui.pending_mouse_capture_sync = Some(enabled);
    if !enabled {
        ui.drag_selection.clear();
        ui.divider_drag.cancel();
        ui.scrollbar_drag.cancel();
        ui.theme_picker_hover = None;
    }
    ui.info(if enabled {
        "Mouse capture: ON (Alt+M to toggle)"
    } else {
        "Mouse capture: OFF — native terminal selection (Alt+M to re-enable)"
    });
}

/// Updates pointer hover position; returns `true` only when a hover-reactive visual changed.
pub fn handle_move(column: u16, row: u16, ui: &mut UiState) -> bool {
    if !ui.hover.capture_enabled {
        return false;
    }
    let prev_pos = ui.hover.pos;
    if !ui.hover.set_coords(column, row) {
        return false;
    }
    if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
        let next_hover = ui.theme_picker_layout.row_at(column, row);
        if next_hover != ui.theme_picker_hover {
            ui.theme_picker_hover = next_hover;
            return true;
        }
        return false;
    }
    let is_hover_reactive =
        |t: HitTarget| matches!(t, HitTarget::PaneDivider(_) | HitTarget::Scrollbar { .. });
    let prev_reactive = prev_pos
        .and_then(|p| ui.hitmap.hit(p.y, p.x))
        .is_some_and(is_hover_reactive);
    let cur_reactive = ui.hitmap.hit(row, column).is_some_and(is_hover_reactive);
    prev_reactive || cur_reactive
}

/// Handles `Drag(Left)` in strict gesture priority order:
/// 1. Active `PaneDividerDrag`
/// 2. Active `ScrollbarDrag`
/// 3. Active/Pending `DragSelectionState`
pub fn handle_drag(column: u16, row: u16, app: &mut AppState, ui: &mut UiState) -> bool {
    if let Some(div_id) = ui.divider_drag.active_id() {
        match div_id {
            DividerId::Nav => {
                let max_w = (ui.term_width / 2).max(16);
                if let Some(new_w) = ui.divider_drag.update(column, 16, max_w) {
                    ui.nav_width_override = Some(new_w);
                    return true;
                }
            }
            DividerId::Thread => {
                let nav_used = if ui.show_nav_rail {
                    ui.nav_area.width.saturating_add(1)
                } else {
                    0
                };
                let avail = ui.term_width.saturating_sub(nav_used);
                let max_w = avail.saturating_sub(24).max(24);
                if let Some(new_w) = ui.divider_drag.update_reversed(column, 24, max_w) {
                    ui.thread_width_override = Some(new_w);
                    return true;
                }
            }
        }
        return false;
    }

    if let Some(scroll_id) = ui.scrollbar_drag.active_id() {
        if let Some(new_offset) = ui.scrollbar_drag.update(row) {
            apply_scrollbar_offset(scroll_id, new_offset, app, ui);
            return true;
        }
        return false;
    }

    ui.drag_selection.on_drag(Position::new(column, row))
}

/// Handles `Up(Left)` in strict gesture priority order:
/// 1. Active `PaneDividerDrag`
/// 2. Active `ScrollbarDrag`
/// 3. Active `DragSelectionState` -> extracts text from `last_frame_buf`, copies via arboard + OSC 52
pub(in crate::ui::action) fn handle_up(
    column: u16,
    row: u16,
    _app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    if let Some(div_id) = ui.divider_drag.active_id() {
        if let Some(final_w) = ui.divider_drag.end() {
            match div_id {
                DividerId::Nav => ui.nav_width_override = Some(final_w),
                DividerId::Thread => ui.thread_width_override = Some(final_w),
            }
            return true;
        }
    }

    if ui.scrollbar_drag.end().is_some() {
        return true;
    }

    if let Some((pane, anchor, cursor)) = ui.drag_selection.on_up(Position::new(column, row)) {
        if let Some(ref buf) = ui.last_frame_buf {
            let text = extract_selection_text(buf, pane, anchor, cursor);
            if !text.is_empty() {
                composer::copy_selection_to_clipboard(&text, ui);
            }
        }
        return true;
    }

    false
}

fn apply_scrollbar_offset(id: ScrollId, offset: usize, app: &AppState, ui: &mut UiState) {
    match id {
        ScrollId::Chat => ui.chat_scroll.set_offset(offset),
        ScrollId::Thread => ui.thread_scroll.set_offset(offset),
        ScrollId::Nav => {
            let rows = nav_pane::nav_rows_cached(app, ui);
            if rows.is_empty() {
                return;
            }
            let height = ui.nav_area.height as usize;
            let raw_idx = if offset == 0 {
                0
            } else {
                offset
                    .saturating_add(height.saturating_sub(1))
                    .min(rows.len() - 1)
            };
            let target_idx = if rows
                .get(raw_idx)
                .is_some_and(nav_pane::NavRow::is_selectable)
            {
                raw_idx
            } else if let Some(next) = (raw_idx + 1..rows.len()).find(|&i| rows[i].is_selectable())
            {
                next
            } else if let Some(prev) = (0..raw_idx).rev().find(|&i| rows[i].is_selectable()) {
                prev
            } else {
                raw_idx
            };
            ui.nav_selected = target_idx;
        }
        ScrollId::ImagePreview => {
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.scroll_y = offset.min(u16::MAX as usize) as u16;
            }
        }
    }
}

pub(super) fn handle_scrollbar_click(
    id: ScrollId,
    geom: bitefoundry_tui_mouse::ScrollbarGeom,
    row: u16,
    app: &AppState,
    ui: &mut UiState,
) {
    if let Some(offset) = ui.scrollbar_drag.handle_click(id, geom, row) {
        apply_scrollbar_offset(id, offset, app, ui);
    }
}

pub(in crate::ui::action) fn handle_mouse_scroll(
    app: &mut AppState,
    ui: &mut UiState,
    delta: i32,
    column: u16,
    row: u16,
) {
    let pos = Position { x: column, y: row };
    if ui.nav_area.contains(pos) {
        navigation::move_nav_selection(app, ui, delta);
    } else if ui.thread_drawer_open
        && (ui.thread_scroll.area.contains(pos)
            || ui.thread_composer_area.contains(pos)
            || (ui.chat_scroll.area.width == 0 && ui.thread_scroll.area.width > 0))
    {
        if delta < 0 {
            ui.thread_scroll.scroll_up((-delta) as u16);
        } else if delta > 0 {
            ui.thread_scroll.scroll_down(delta as u16);
        }
    } else {
        navigation::scroll_chat_with_autoload(app, ui, delta);
    }
}
