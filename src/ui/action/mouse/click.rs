//! Left-click routing across overlays, workspace drag handles, panes, and attachments.

use ratatui::layout::Position;

use crate::parser::effective_attachments;

use super::drag_drop::{is_chat_pinned, TeamsDragPayload};
use super::gestures::handle_scrollbar_click;
use super::targets::action_for_target;
use crate::ui::action::{dispatch, overlays, Action};
use crate::ui::app::{AppState, Focus, UiState};
use crate::ui::hitmap::{ButtonId, DividerId, HitTarget, MessageScope};
use crate::ui::nav_pane::{self, NavRow, TAB_CHATS};
use crate::ui::overlays::file_picker::PickerMode;
use crate::ui::overlays::html_preview::{adaptive_card_to_html, HtmlPreviewOverlay};
use crate::ui::overlays::image_preview::ImagePreviewOverlay;
use crate::ui::overlays::{Overlay, OverlayKind, OverlayOutcome};

pub(in crate::ui::action) fn handle_click(
    column: u16,
    row: u16,
    alt_held: bool,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    let pos = Position::new(column, row);
    let target = ui.hitmap.hit(row, column);

    if !ui.overlays.is_empty() {
        ui.item_drag.cancel();
        return handle_overlay_click(target, pos, app, ui);
    }

    // Priority 1: Drag-exclusive workspace targets (PaneDivider, Scrollbar).
    if try_start_workspace_drag(target, column, row, app, ui) {
        ui.item_drag.cancel();
        return false;
    }

    // Priority 2: Sidebar Chats item drag-and-drop (unless Alt is held for text selection).
    if !alt_held && ui.active_nav_tab == TAB_CHATS {
        if let Some(HitTarget::NavRow(idx)) = target {
            if let Some(NavRow::Chat {
                conv_key, title, ..
            }) = nav_pane::nav_row_at(app, ui, idx)
            {
                ui.drag_selection.clear();
                ui.nav_selected = idx;
                ui.set_focus(Focus::Nav);
                let was_pinned = is_chat_pinned(app, ui, &conv_key);
                ui.item_drag.begin_pending(
                    TeamsDragPayload {
                        conv_key,
                        title: title.clone(),
                        was_pinned,
                    },
                    title,
                    pos,
                );
                return false;
            }
        }
    }

    ui.item_drag.cancel();

    // Arm universal drag text selection on readable content panes (0-1 cell jitter stays Pending).
    let sel_pane = if ui.thread_drawer_open && ui.thread_scroll.area.contains(pos) {
        Some(ui.thread_scroll.area)
    } else if ui.chat_scroll.area.contains(pos) {
        Some(ui.chat_scroll.area)
    } else {
        Some(ui.nav_area).filter(|a| a.contains(pos))
    };
    match sel_pane {
        Some(pane) => {
            let scroll = ui.selection_scroll_offset(pane);
            ui.drag_selection.on_down_at(pane, pos, scroll);
        }
        None => ui.drag_selection.clear(),
    }

    if let Some(hit) = target {
        return handle_workspace_hit(hit, pos, app, ui);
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

fn handle_overlay_click(
    target: Option<HitTarget>,
    pos: Position,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    match target {
        Some(HitTarget::Scrollbar { id, geom }) => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            handle_scrollbar_click(id, geom, pos.y, app, ui);
            false
        }
        Some(HitTarget::ThemePickerFilter) => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            if let Some(Overlay::ThemePicker(picker)) = ui.overlays.last_mut() {
                picker.filter_active = true;
            }
            false
        }
        Some(HitTarget::OverlayItem { index }) => handle_overlay_item_click(index, pos, app, ui),
        Some(HitTarget::Button(
            btn @ (ButtonId::ConfirmOk
            | ButtonId::ConfirmCancel
            | ButtonId::ImagePrev
            | ButtonId::ImageNext
            | ButtonId::ImageZoomOut
            | ButtonId::ImageZoomIn
            | ButtonId::ImageFit
            | ButtonId::ImageProtocol
            | ButtonId::HtmlToggleRaw
            | ButtonId::HtmlOpenBrowser),
        )) => handle_overlay_button_click(btn, app, ui),
        Some(HitTarget::OverlayBody) => {
            if let Some(body_rect) = ui.hitmap.region_of(HitTarget::OverlayBody) {
                ui.drag_selection.on_down(body_rect, pos);
            }
            if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                let outcome = preview.handle_screen_click(pos.x, pos.y);
                if let OverlayOutcome::Dispatch(next) = outcome {
                    return dispatch(next, app, ui);
                }
            }
            false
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
            false
        }
    }
}

fn handle_overlay_item_click(
    index: usize,
    pos: Position,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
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
    false
}

fn handle_overlay_button_click(btn: ButtonId, app: &mut AppState, ui: &mut UiState) -> bool {
    match btn {
        ButtonId::ConfirmOk => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            dispatch(Action::Input('Y'), app, ui)
        }
        ButtonId::ConfirmCancel => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            ui.close_top_overlay();
            false
        }
        ButtonId::ImagePrev => {
            ui.clicks.reset();
            ui.last_click_target = None;
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.prev_image();
                return dispatch(Action::LoadPreviewImage, app, ui);
            }
            false
        }
        ButtonId::ImageNext => {
            ui.clicks.reset();
            ui.last_click_target = None;
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.next_image();
                return dispatch(Action::LoadPreviewImage, app, ui);
            }
            false
        }
        ButtonId::ImageZoomOut => {
            ui.clicks.reset();
            ui.last_click_target = None;
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.zoom_out();
                return dispatch(Action::LoadPreviewImage, app, ui);
            }
            false
        }
        ButtonId::ImageZoomIn => {
            ui.clicks.reset();
            ui.last_click_target = None;
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.zoom_in();
                return dispatch(Action::LoadPreviewImage, app, ui);
            }
            false
        }
        ButtonId::ImageFit => {
            ui.clicks.reset();
            ui.last_click_target = None;
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.reset_zoom();
                return dispatch(Action::LoadPreviewImage, app, ui);
            }
            false
        }
        ButtonId::ImageProtocol => {
            ui.clicks.reset();
            ui.last_click_target = None;
            dispatch(Action::CycleImageProtocol, app, ui)
        }
        ButtonId::HtmlToggleRaw => {
            if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                preview.toggle_raw_mode();
            }
            false
        }
        ButtonId::HtmlOpenBrowser => dispatch(Action::ServeHtmlPreview, app, ui),
        _ => unreachable!("non-overlay button routed to handle_overlay_button_click"),
    }
}

fn try_start_workspace_drag(
    target: Option<HitTarget>,
    column: u16,
    row: u16,
    app: &AppState,
    ui: &mut UiState,
) -> bool {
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
            true
        }
        Some(HitTarget::Scrollbar { id, geom }) => {
            ui.clicks.reset();
            ui.last_click_target = None;
            ui.drag_selection.clear();
            handle_scrollbar_click(id, geom, row, app, ui);
            true
        }
        _ => false,
    }
}

fn handle_workspace_hit(
    hit: HitTarget,
    pos: Position,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    let prev_target = ui.last_click_target;
    let click_kind = ui.clicks.record(pos);
    if let HitTarget::NavRow(idx) = hit {
        if click_kind.is_double()
            && prev_target == Some(hit)
            && matches!(
                nav_pane::nav_row_at(app, ui, idx),
                Some(NavRow::Chat { .. } | NavRow::TeamChannel { .. })
            )
        {
            ui.clicks.reset();
            ui.last_click_target = None;
            app.open_nav_row(ui, idx);
            return false;
        }
    }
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
    dispatch(act, app, ui)
}

pub(in crate::ui::action) fn click_attachment(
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
