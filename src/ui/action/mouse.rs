//! Mouse hit-testing, click/double-click routing, wheel scrolling, attachment clicks, and context menu targeting.

use std::time::{Duration, Instant};

use ratatui::layout::Position;

use crate::parser::effective_attachments;

use super::super::app::{AppState, Focus, NarrowPane, UiState};
use super::super::hitmap::{ButtonId, HitTarget, InlineActionKind, MessageScope};
use super::super::nav_pane;
use super::super::overlays::context_menu::ContextTarget;
use super::super::overlays::file_picker::PickerMode;
use super::super::overlays::html_preview::{adaptive_card_to_html, HtmlPreviewOverlay};
use super::super::overlays::image_preview::ImagePreviewOverlay;
use super::super::overlays::{Overlay, OverlayKind, OverlayOutcome};
use super::{dispatch, navigation, overlays, Action};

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
    let target = ui.hitmap.hit(row, column);

    if !ui.overlays.is_empty() {
        match target {
            Some(HitTarget::OverlayItem { index }) => {
                let clicked_target = HitTarget::OverlayItem { index };
                let now = Instant::now();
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
                                let was_selected = picker.selected == index;
                                let is_repeat_click = ui
                                    .last_click
                                    .is_some_and(|(_, _, _, prev_hit)| prev_hit == clicked_target);
                                was_selected && is_repeat_click
                            }
                        }
                    },
                    Some(_) => true,
                    None => false,
                };
                dispatch(Action::OverlaySelect(index), app, ui);
                if should_activate {
                    ui.last_click = None;
                    return dispatch(Action::Activate, app, ui);
                }
                ui.last_click = Some((now, column, row, clicked_target));
                return false;
            }
            Some(HitTarget::Button(ButtonId::ConfirmOk)) => {
                ui.last_click = None;
                return dispatch(Action::Activate, app, ui);
            }
            Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                ui.last_click = None;
                ui.close_top_overlay();
                return false;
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
                if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                    let outcome = preview.handle_screen_click(column, row);
                    if let OverlayOutcome::Dispatch(next) = outcome {
                        return dispatch(next, app, ui);
                    }
                }
                return false;
            }
            // Clicking outside the modal (either empty background or an underlying pane target) closes the top overlay.
            _ => {
                ui.last_click = None;
                let was_theme_picker = matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_)));
                ui.close_top_overlay();
                if was_theme_picker {
                    return dispatch(Action::RevertThemePreview, app, ui);
                }
                return false;
            }
        }
    }

    if let Some(hit) = target {
        let now = Instant::now();
        let is_double_click = matches!(hit, HitTarget::Message { .. })
            && ui.last_click.is_some_and(|(t, _, _, prev_hit)| {
                prev_hit == hit && now.duration_since(t) <= Duration::from_millis(400)
            });
        if is_double_click {
            ui.last_click = None;
            if let HitTarget::Message { scope, msg_index } = hit {
                return dispatch(Action::ReplyTo { scope, msg_index }, app, ui);
            }
        }
        ui.last_click = Some((now, column, row, hit));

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

    ui.last_click = None;
    let pos = Position { x: column, y: row };
    if ui.thread_drawer_open && ui.thread_scroll.area.contains(pos) {
        ui.set_focus(Focus::Thread);
    } else if ui.chat_scroll.area.contains(pos) {
        ui.set_focus(Focus::Chat);
    } else if ui.nav_area.contains(pos) {
        ui.set_focus(Focus::Nav);
    }
    false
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
            ButtonId::HtmlPreview => Action::OpenHtmlPreview,
            ButtonId::HtmlToggleRaw => Action::Input('m'),
            ButtonId::HtmlOpenBrowser => Action::ServeHtmlPreview,
            ButtonId::CommandPalette => Action::OpenOverlay(OverlayKind::CommandPalette),
            ButtonId::DensityToggle => Action::ToggleDensity,
            ButtonId::Help => Action::OpenOverlay(OverlayKind::Help),
            ButtonId::FilterToggle => Action::ToggleUnreadFilter,
            ButtonId::ConfirmOk => Action::Activate,
            ButtonId::ConfirmCancel => Action::CloseOverlay,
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
        HitTarget::OverlayBody => Action::Noop,
        HitTarget::OverlayItem { index } => Action::OverlaySelect(index),
        HitTarget::MentionCandidate(index) => Action::SelectMention(index),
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
