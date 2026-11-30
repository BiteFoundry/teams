//! Mouse hit-testing, click/double-click routing, drag selection, pane divider resize,
//! scrollbar click/drag, hover tracking, wheel scrolling, attachment clicks, and context menus.

use bitefoundry_tui_mouse::{extract_selection_text, ScrollbarAction};
use ratatui::layout::Position;

use crate::parser::effective_attachments;

use super::super::app::{AppState, Focus, NarrowPane, UiState};
use super::super::hitmap::{
    ButtonId, DividerId, HitTarget, InlineActionKind, MessageScope, ScrollId,
};
use super::super::nav_pane;
use super::super::overlays::context_menu::ContextTarget;
use super::super::overlays::file_picker::PickerMode;
use super::super::overlays::html_preview::{adaptive_card_to_html, HtmlPreviewOverlay};
use super::super::overlays::image_preview::ImagePreviewOverlay;
use super::super::overlays::{Overlay, OverlayKind, OverlayOutcome};
use super::{composer, dispatch, navigation, overlays, Action};

pub(super) fn toggle_mouse_capture(ui: &mut UiState) {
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
pub(super) fn handle_up(column: u16, row: u16, _app: &mut AppState, ui: &mut UiState) -> bool {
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

pub(super) fn apply_scrollbar_offset(
    id: ScrollId,
    offset: usize,
    app: &AppState,
    ui: &mut UiState,
) {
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

pub(super) fn handle_mouse_scroll(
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

pub(super) fn handle_click(column: u16, row: u16, app: &mut AppState, ui: &mut UiState) -> bool {
    let pos = Position::new(column, row);
    let target = ui.hitmap.hit(row, column);

    if !ui.overlays.is_empty() {
        match target {
            Some(HitTarget::Scrollbar { id, geom }) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                ui.drag_selection.clear();
                handle_scrollbar_click(id, geom, row, app, ui);
                return false;
            }
            Some(HitTarget::ThemePickerFilter) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                ui.drag_selection.clear();
                if let Some(Overlay::ThemePicker(picker)) = ui.overlays.last_mut() {
                    picker.filter_active = true;
                }
                return false;
            }
            Some(HitTarget::OverlayItem { index }) => {
                ui.drag_selection.clear();
                let clicked_target = HitTarget::OverlayItem { index };
                let prev_target = ui.last_click_target;
                let click_kind = ui.clicks.record(pos);
                let is_double_same = click_kind.is_double() && prev_target == Some(clicked_target);

                if let Some(Overlay::ThemePicker(picker)) = ui.overlays.last_mut() {
                    if picker.selected == index || is_double_same {
                        ui.clicks.reset();
                        ui.last_click_target = None;
                        ui.theme_picker_hover = None;
                        return dispatch(Action::Activate, app, ui);
                    }
                    ui.last_click_target = Some(clicked_target);
                    if let Some(entry) = picker.select_filtered(index) {
                        let tokens = Box::new(entry.tokens.clone());
                        return dispatch(Action::PreviewTheme(tokens), app, ui);
                    }
                    return false;
                }

                let should_activate = match ui.overlays.last() {
                    Some(Overlay::FilePicker(picker)) => match picker.mode {
                        PickerMode::ZoxideJump => true,
                        PickerMode::Browse => {
                            let is_dir = picker
                                .filtered_entries()
                                .get(index)
                                .is_some_and(|e| e.is_dir);
                            if is_dir {
                                true
                            } else {
                                picker.selected == index && is_double_same
                            }
                        }
                    },
                    Some(_) => true,
                    None => false,
                };
                dispatch(Action::OverlaySelect(index), app, ui);
                if should_activate {
                    ui.clicks.reset();
                    ui.last_click_target = None;
                    return dispatch(Action::Activate, app, ui);
                }
                ui.last_click_target = Some(clicked_target);
                return false;
            }
            Some(HitTarget::Button(ButtonId::ConfirmOk)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                ui.drag_selection.clear();
                return dispatch(Action::Input('Y'), app, ui);
            }
            Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                ui.drag_selection.clear();
                ui.close_top_overlay();
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImagePrev)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                    preview.prev_image();
                    return dispatch(Action::LoadPreviewImage, app, ui);
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImageNext)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                    preview.next_image();
                    return dispatch(Action::LoadPreviewImage, app, ui);
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImageZoomOut)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                    preview.zoom_out();
                    return dispatch(Action::LoadPreviewImage, app, ui);
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImageZoomIn)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                    preview.zoom_in();
                    return dispatch(Action::LoadPreviewImage, app, ui);
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImageFit)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                    preview.reset_zoom();
                    return dispatch(Action::LoadPreviewImage, app, ui);
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::ImageProtocol)) => {
                ui.clicks.reset();
                ui.last_click_target = None;
                return dispatch(Action::CycleImageProtocol, app, ui);
            }
            Some(HitTarget::Button(ButtonId::HtmlToggleRaw)) => {
                if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                    preview.toggle_raw_mode();
                }
                return false;
            }
            Some(HitTarget::Button(ButtonId::HtmlOpenBrowser)) => {
                return dispatch(Action::ServeHtmlPreview, app, ui);
            }
            Some(HitTarget::OverlayBody) => {
                if let Some(body_rect) = ui.hitmap.region_of(HitTarget::OverlayBody) {
                    ui.drag_selection.on_down(body_rect, pos);
                }
                if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                    let outcome = preview.handle_screen_click(column, row);
                    if let OverlayOutcome::Dispatch(next) = outcome {
                        return dispatch(next, app, ui);
                    }
                }
                return false;
            }
            // Clicking HitTarget::OverlayBackdrop (or anything outside the topmost modal) closes the top overlay.
            _ => {
                ui.clicks.reset();
                ui.last_click_target = None;
                ui.drag_selection.clear();
                let was_theme_picker = matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_)));
                ui.close_top_overlay();
                if was_theme_picker {
                    return dispatch(Action::RevertThemePreview, app, ui);
                }
                return false;
            }
        }
    }

    // Priority 1: Drag-exclusive workspace targets (PaneDivider, Scrollbar).
    match target {
        Some(HitTarget::PaneDivider(div_id)) => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            let initial_width = match div_id {
                DividerId::Nav => {
                    if ui.nav_area.width > 0 {
                        ui.nav_area.width
                    } else {
                        ui.nav_width_override.unwrap_or(28)
                    }
                }
                DividerId::Thread => {
                    if ui.thread_scroll.area.width > 0 {
                        ui.thread_scroll.area.width
                    } else {
                        ui.thread_width_override.unwrap_or(42)
                    }
                }
            };
            ui.divider_drag.start(div_id, column, initial_width);
            return false;
        }
        Some(HitTarget::Scrollbar { id, geom }) => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            handle_scrollbar_click(id, geom, row, app, ui);
            return false;
        }
        _ => {}
    }

    // Arm universal drag text selection on readable content panes (0-1 cell jitter stays Pending).
    if ui.thread_drawer_open && ui.thread_scroll.area.contains(pos) {
        ui.drag_selection.on_down(ui.thread_scroll.area, pos);
    } else if ui.chat_scroll.area.contains(pos) {
        ui.drag_selection.on_down(ui.chat_scroll.area, pos);
    } else if ui.nav_area.contains(pos) {
        ui.drag_selection.on_down(ui.nav_area, pos);
    } else {
        ui.drag_selection.clear();
    }

    if let Some(hit) = target {
        let prev_target = ui.last_click_target;
        let click_kind = ui.clicks.record(pos);
        let is_double_click = matches!(hit, HitTarget::Message { .. })
            && click_kind.is_double()
            && prev_target == Some(hit);
        if is_double_click {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            if let HitTarget::Message { scope, msg_index } = hit {
                return dispatch(Action::ReplyTo { scope, msg_index }, app, ui);
            }
        }
        ui.last_click_target = Some(hit);

        if hit == HitTarget::ThreadComposer {
            if !ui.composer_target_thread {
                app.stash_and_reset_draft(ui);
                ui.composer_target_thread = true;
                app.restore_draft(ui);
            }
            ui.composer.subject_focused = false;
            return dispatch(Action::OpenComposer, app, ui);
        }
        if hit == HitTarget::Composer {
            if ui.thread_drawer_open && ui.term_width >= 120 && ui.composer_target_thread {
                app.stash_and_reset_draft(ui);
                ui.composer_target_thread = false;
                app.restore_draft(ui);
            }
            ui.composer.subject_focused = false;
            return dispatch(Action::OpenComposer, app, ui);
        }

        if let HitTarget::Attachment {
            scope,
            msg_index,
            attach_index,
        } = hit
        {
            click_attachment(scope, msg_index, attach_index, app, ui);
            return false;
        }

        let act = action_for_target(hit);
        return dispatch(act, app, ui);
    }

    ui.clicks.reset();
    ui.last_click_target = None;
    if ui.thread_drawer_open && ui.thread_scroll.area.contains(pos) {
        ui.set_focus(Focus::Thread);
    } else if ui.chat_scroll.area.contains(pos) {
        ui.set_focus(Focus::Chat);
    } else if ui.nav_area.contains(pos) {
        ui.set_focus(Focus::Nav);
    }
    false
}

fn handle_scrollbar_click(
    id: ScrollId,
    geom: bitefoundry_tui_mouse::ScrollbarGeom,
    row: u16,
    app: &AppState,
    ui: &mut UiState,
) {
    match geom.click_action(row) {
        ScrollbarAction::ThumbGrab { grab_offset } => {
            ui.scrollbar_drag.start(id, geom, grab_offset);
        }
        ScrollbarAction::PageUp => {
            let next = geom.scroll_offset.saturating_sub(geom.page_step());
            apply_scrollbar_offset(id, next, app, ui);
        }
        ScrollbarAction::PageDown => {
            let next = geom
                .scroll_offset
                .saturating_add(geom.page_step())
                .min(geom.max_scroll());
            apply_scrollbar_offset(id, next, app, ui);
        }
        ScrollbarAction::JumpTo(offset) => {
            apply_scrollbar_offset(id, offset, app, ui);
        }
    }
}

pub(super) fn click_attachment(
    scope: MessageScope,
    msg_index: usize,
    attach_index: usize,
    app: &mut AppState,
    ui: &mut UiState,
) {
    let _ = dispatch(Action::SelectMessage { scope, msg_index }, app, ui);
    ui.attach_index = attach_index;

    let clicked_att = app
        .message_at(scope, msg_index)
        .and_then(|msg| effective_attachments(msg).get(attach_index).cloned());

    if let Some(att) = clicked_att {
        if HtmlPreviewOverlay::is_previewable_markup_attachment(&att) {
            if att.content_url.is_some() {
                app.fetch_html_attachment(ui, att);
                return;
            }
            if let Some(inline_src) = att.content_json.as_deref().filter(|s| !s.trim().is_empty()) {
                ui.close_overlays_of(OverlayKind::HtmlPreview);
                if HtmlPreviewOverlay::is_markdown_attachment(&att) {
                    ui.push_overlay(Overlay::markdown_preview(att.name, inline_src.to_string()));
                } else {
                    ui.push_overlay(Overlay::html_preview(att.name, inline_src.to_string()));
                }
                return;
            }
        }
        if HtmlPreviewOverlay::is_card_attachment(&att) {
            if let Some((title, html)) = adaptive_card_to_html(&att) {
                ui.close_overlays_of(OverlayKind::HtmlPreview);
                ui.push_overlay(Overlay::html_preview(Some(title), html));
                return;
            }
        }
    }

    let preview_opt = app.message_at(scope, msg_index).and_then(|msg| {
        let eff = effective_attachments(msg);
        let is_img = eff.get(attach_index).is_some_and(|att| {
            crate::img_preview::is_image_mime_or_name(&att.content_type, att.name.as_deref())
        });
        if is_img {
            ImagePreviewOverlay::from_teams_message(msg, Some(attach_index))
        } else {
            None
        }
    });

    if let Some(preview) = preview_opt {
        overlays::push_image_preview(preview, app, ui);
    } else {
        app.download_attachment(ui, scope, msg_index, attach_index);
    }
}

fn action_for_target(target: HitTarget) -> Action {
    match target {
        HitTarget::NavTab(tab) => Action::SelectNavTab(tab),
        HitTarget::NavRow(row) => Action::SelectNavRow(row),
        HitTarget::Message { scope, msg_index } => Action::SelectMessage { scope, msg_index },
        HitTarget::Attachment {
            scope,
            msg_index,
            attach_index,
        } => Action::DownloadAttachment {
            scope,
            msg_index,
            attach_index,
        },
        HitTarget::Reaction {
            scope,
            msg_index,
            reaction_index,
        } => Action::ToggleReactionByIndex {
            scope,
            msg_index,
            reaction_index,
        },
        HitTarget::OpenThread { msg_index } => Action::OpenThread { msg_index },
        HitTarget::LoadOlderMessages => Action::LoadOlder,
        HitTarget::Button(btn) => match btn {
            ButtonId::Search => Action::OpenOverlay(OverlayKind::Search),
            ButtonId::SendFile => Action::OpenOverlay(OverlayKind::PathInput),
            ButtonId::Attachments => Action::OpenOverlay(OverlayKind::Attachments),
            ButtonId::RoomInfo => Action::OpenOverlay(OverlayKind::RoomInfo),
            ButtonId::Refresh => Action::RefreshAll,
            ButtonId::Settings => Action::OpenOverlay(OverlayKind::Settings),
            ButtonId::NewChat => Action::OpenOverlay(OverlayKind::NewChat),
            ButtonId::Presence => Action::OpenOverlay(OverlayKind::Presence),
            ButtonId::CloseThread => Action::CloseThreadDrawer,
            ButtonId::ComposerTargetToggle => Action::ToggleComposerTarget,
            ButtonId::SubjectToggle => Action::ToggleSubject,
            ButtonId::NarrowToggle => Action::ToggleNarrowPane,
            ButtonId::NarrowList => Action::SelectNarrowPane(NarrowPane::List),
            ButtonId::NarrowChat => Action::SelectNarrowPane(NarrowPane::Chat),
            ButtonId::NarrowThread => Action::SelectNarrowPane(NarrowPane::Thread),
            ButtonId::ImagePreview => Action::OpenImagePreview,
            ButtonId::ImagePrev => Action::Input('['),
            ButtonId::ImageNext => Action::Input(']'),
            ButtonId::ImageZoomOut => Action::Input('-'),
            ButtonId::ImageZoomIn => Action::Input('+'),
            ButtonId::ImageFit => Action::Input('0'),
            ButtonId::ImageProtocol => Action::CycleImageProtocol,
            ButtonId::HtmlPreview => Action::OpenHtmlPreview,
            ButtonId::HtmlToggleRaw => Action::Input('m'),
            ButtonId::HtmlOpenBrowser => Action::ServeHtmlPreview,
            ButtonId::CommandPalette => Action::OpenOverlay(OverlayKind::CommandPalette),
            ButtonId::DensityToggle => Action::ToggleDensity,
            ButtonId::Help => Action::OpenOverlay(OverlayKind::Help),
            ButtonId::FilterToggle => Action::ToggleUnreadFilter,
            ButtonId::ConfirmOk => Action::Activate,
            ButtonId::ConfirmCancel => Action::CloseOverlay,
            ButtonId::ZoomToggle => Action::ToggleZoom,
        },
        HitTarget::InlineAction {
            scope,
            msg_index,
            action,
        } => match action {
            InlineActionKind::Reply => Action::ReplyTo { scope, msg_index },
            InlineActionKind::Thread => Action::OpenThread { msg_index },
            InlineActionKind::React => Action::OpenReactions { scope, msg_index },
            InlineActionKind::HtmlPreview => Action::OpenHtmlPreviewForMessage { scope, msg_index },
            InlineActionKind::More => Action::SelectMessage { scope, msg_index },
        },
        HitTarget::SubjectInput => Action::FocusSubject,
        HitTarget::Composer => Action::OpenComposer,
        HitTarget::ThreadComposer => Action::OpenComposer,
        HitTarget::OverlayBackdrop => Action::CloseOverlay,
        HitTarget::OverlayBody => Action::Noop,
        HitTarget::ThemePickerFilter => Action::Noop,
        HitTarget::OverlayItem { index } => Action::OverlaySelect(index),
        HitTarget::MentionCandidate(index) => Action::SelectMention(index),
        HitTarget::PaneDivider(_) | HitTarget::Scrollbar { .. } => Action::Noop,
    }
}

pub(super) fn open_context_menu_at(column: u16, row: u16, app: &mut AppState, ui: &mut UiState) {
    let ctx = match ui.hitmap.hit(row, column) {
        Some(HitTarget::NavRow(idx)) => ContextTarget::NavRow(idx),
        Some(HitTarget::Message { scope, msg_index })
        | Some(HitTarget::Attachment {
            scope, msg_index, ..
        })
        | Some(HitTarget::Reaction {
            scope, msg_index, ..
        })
        | Some(HitTarget::InlineAction {
            scope, msg_index, ..
        }) => ContextTarget::Message { scope, msg_index },
        Some(HitTarget::OpenThread { msg_index }) => ContextTarget::Message {
            scope: MessageScope::Chat,
            msg_index,
        },
        Some(HitTarget::Composer)
        | Some(HitTarget::ThreadComposer)
        | Some(HitTarget::SubjectInput) => ContextTarget::Composer,
        _ => ContextTarget::Global,
    };
    ui.close_overlays_of(OverlayKind::ContextMenu);
    match ctx {
        ContextTarget::Message { scope, msg_index } => {
            let _ = dispatch(Action::SelectMessage { scope, msg_index }, app, ui);
        }
        ContextTarget::NavRow(idx) => {
            if idx < nav_pane::nav_row_count(app, ui) {
                ui.nav_selected = idx;
                ui.set_focus(Focus::Nav);
            }
        }
        ContextTarget::Composer | ContextTarget::Global => {}
    }
    let menu = app.build_context_menu(ctx, (column, row), ui);
    ui.push_overlay(Overlay::context_menu(menu));
}
