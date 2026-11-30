//! Search, modal overlay management, image preview, and HTML preview actions.

use crate::models::ConversationTarget;
use crate::parser::effective_attachments;

use super::super::app::{AppState, Focus, UiMsg, UiState};
use super::super::hitmap::MessageScope;
use super::super::overlays::context_menu::ContextTarget;
use super::super::overlays::html_preview::HtmlPreviewOverlay;
use super::super::overlays::image_preview::{ImagePreviewOverlay, PreviewTarget};
use super::super::overlays::links::{self, LinksOverlay};
use super::super::overlays::search::SearchOverlay;
use super::super::overlays::{Overlay, OverlayKind};
use super::super::theme::Theme;
use super::super::toast::ToastKind;
use super::{dispatch_without_overlay, navigation, Action};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        // Search
        Action::Search(query) => {
            app.search_messages(ui, query);
        }
        Action::OpenSearch => {
            open_overlay(OverlayKind::Search, app, ui);
        }
        Action::OpenSearchWithQuery(query) => {
            ui.close_overlays_of(OverlayKind::Search);
            app.search_results.clear();
            app.search_query.clear();
            app.searching = false;
            let search = SearchOverlay {
                query: query.clone(),
                ..Default::default()
            };
            ui.push_overlay(Overlay::Search(search));
            if !query.trim().is_empty() {
                app.search_messages(ui, query);
            }
        }
        Action::JumpToSearchHit(hit_idx) => {
            if let Some(hit) = app.search_results.get(hit_idx).cloned() {
                if let Some(target) = ConversationTarget::from_conv_key(&hit.conv_key) {
                    app.select_conversation(ui, target);
                    if let Some(root) = hit.parent_msg_id {
                        app.open_thread_by_id_with_reply(ui, root, Some(hit.msg_id));
                    } else {
                        app.reveal_message(ui, &hit.msg_id, &hit.created_at);
                    }
                }
            }
        }

        // Overlays
        Action::OpenOverlay(kind) => {
            open_overlay(kind, app, ui);
        }
        Action::CloseOverlay => {
            if ui.item_drag.cancel() {
                return Ok(false);
            }
            if ui.leader.take().is_some() {
                return Ok(false);
            }
            if ui.close_top_overlay().is_some() {
                return Ok(false);
            }
            if ui.zoomed_pane.take().is_some() {
                return Ok(false);
            }
            if ui.thread_drawer_open && matches!(ui.focus(), Focus::Thread) {
                app.close_thread(ui);
            }
        }
        Action::ContextMenuCurrent => {
            let ctx = match ui.focus() {
                Focus::Nav => ContextTarget::NavRow(ui.nav_selected),
                Focus::Chat => {
                    if let Some(idx) = navigation::selected_chat_index(app, ui) {
                        ContextTarget::Message {
                            scope: MessageScope::Chat,
                            msg_index: idx,
                        }
                    } else {
                        ContextTarget::Global
                    }
                }
                Focus::Thread => {
                    if let Some((scope, idx)) = navigation::selected_thread_scope_and_index(app, ui)
                    {
                        ContextTarget::Message {
                            scope,
                            msg_index: idx,
                        }
                    } else {
                        ContextTarget::Global
                    }
                }
                Focus::Composer => ContextTarget::Composer,
                Focus::Overlay => ContextTarget::Global,
            };
            let menu = app.build_context_menu(ctx, (12, 6), ui);
            ui.push_overlay(Overlay::context_menu(menu));
        }
        Action::OpenConfirm {
            message,
            on_confirm,
        } => {
            ui.push_overlay(Overlay::confirm(message, on_confirm.map(|b| *b)));
        }
        Action::OverlaySelect(index) => {
            if let Some(top) = ui.overlays.last_mut() {
                top.select(index);
            }
        }
        Action::OverlaySubmit => {}
        Action::ShowToast(msg) => {
            ui.info(msg);
        }

        // Inline Images & Interactive HTML Preview
        Action::ToggleInlineImages => {
            ui.inline_images = !ui.inline_images;
            app.config.inline_images = ui.inline_images;
            let _ = app.config.save();
            ui.info(if ui.inline_images {
                "Inline image previews: On"
            } else {
                "Inline image previews: Off"
            });
        }
        Action::OpenImagePreview => {
            open_image_preview(app, ui);
        }
        Action::LoadPreviewImage => {
            let dims = (ui.term_width, ui.term_height);
            let target_and_fit = ui.overlays.last().and_then(|top| {
                if let Overlay::ImagePreview(preview) = top {
                    preview
                        .current()
                        .cloned()
                        .map(|t| (t, preview.fit_box(dims.0, dims.1)))
                } else {
                    None
                }
            });
            if let Some((target, fit)) = target_and_fit {
                let key = AppState::preview_image_cache_key(
                    target.owner_id(),
                    target.att_id(),
                    fit.view_cols,
                    fit.view_rows,
                    fit.zoom_pct,
                    ui.graphics_caps.cell_px,
                    ui.graphics_caps.protocol,
                );
                app.clear_image_error(&key);
                app.request_preview_image(
                    &target,
                    fit,
                    ui.graphics_caps,
                    AppState::modal_image_bg(&ui.theme),
                );
            }
        }
        Action::CycleImageProtocol => {
            ui.graphics_caps.protocol = ui.graphics_caps.protocol.next_manual();
            ui.info(format!(
                "Image protocol: {}",
                ui.graphics_caps.protocol.label()
            ));
            if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
                preview.error = None;
            }
            let _ = dispatch_without_overlay(Action::LoadPreviewImage, app, ui);
        }
        Action::DownloadPreviewImage => {
            let current = ui.overlays.last().and_then(|top| {
                if let Overlay::ImagePreview(preview) = top {
                    preview.current().cloned()
                } else {
                    None
                }
            });
            if let Some(PreviewTarget::Teams { attachment, .. }) = current {
                let graph = app.graph.clone();
                let dir = app.download_dir.clone();
                let tx = app.ui_tx.clone();
                let label = format!(
                    "Save image: {}",
                    attachment.name.as_deref().unwrap_or(&attachment.id)
                );
                ui.tasks.begin(label.clone());
                tokio::spawn(async move {
                    match graph.download_attachment(&attachment, &dir).await {
                        Ok(file) => {
                            let _ = tx.send(UiMsg::TaskDone {
                                label,
                                error: None,
                                toast: Some((
                                    format!("Saved: {}", file.path.display()),
                                    ToastKind::Success,
                                )),
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(UiMsg::TaskDone {
                                label,
                                error: Some(err.to_string()),
                                toast: Some((format!("Save failed: {err}"), ToastKind::Error)),
                            });
                        }
                    }
                });
            }
        }
        Action::OpenHtmlPreview => {
            open_html_preview(app, ui);
        }
        Action::OpenHtmlPreviewForMessage { scope, msg_index } => {
            open_html_preview_for_message(scope, msg_index, app, ui);
        }
        Action::ServeHtmlPreview => {
            serve_active_html_preview(app, ui);
        }
        other => return Err(other),
    }

    Ok(false)
}

pub(super) fn open_overlay(kind: OverlayKind, app: &mut AppState, ui: &mut UiState) {
    if kind.is_singleton() {
        ui.close_overlays_of(kind);
    }
    let overlay = match kind {
        OverlayKind::ContextMenu => {
            Overlay::context_menu(app.build_context_menu(ContextTarget::Global, (10, 5), ui))
        }
        OverlayKind::CommandPalette => Overlay::command_palette(),
        OverlayKind::Settings => Overlay::settings(),
        OverlayKind::Search => {
            app.search_results.clear();
            app.search_query.clear();
            app.searching = false;
            Overlay::Search(SearchOverlay::default())
        }
        OverlayKind::Presence => Overlay::presence(),
        OverlayKind::Reactions => {
            let (scope, idx) = navigation::selected_message_scope_and_index(app, ui)
                .unwrap_or((MessageScope::Chat, 0));
            Overlay::reactions(scope, idx)
        }
        OverlayKind::Attachments => Overlay::attachments(),
        OverlayKind::PathInput => Overlay::path_input(),
        OverlayKind::FilePicker => Overlay::file_picker(),
        OverlayKind::Links => {
            open_links_overlay(app, ui);
            return;
        }
        OverlayKind::NewChat => {
            app.user_search_seq = app.user_search_seq.wrapping_add(1);
            app.user_searching = false;
            app.user_search_results.clear();
            Overlay::new_chat()
        }
        OverlayKind::RoomInfo => Overlay::room_info(),
        OverlayKind::ImagePreview => {
            open_image_preview(app, ui);
            return;
        }
        OverlayKind::HtmlPreview => {
            open_html_preview(app, ui);
            return;
        }
        OverlayKind::ThemePicker => {
            if ui.theme_preview_backup.is_none() {
                ui.theme_preview_backup = Some(ui.theme.clone());
            }
            let catalog = Theme::discover_catalog(&crate::config::config_dir());
            let current_id = ui
                .theme_name
                .as_deref()
                .or(app.config.theme_name.as_deref())
                .unwrap_or_else(|| ui.theme_preset.as_theme_id());
            let picker = bitefoundry_theme::ThemePickerState::new(catalog, current_id);
            Overlay::theme_picker(picker)
        }
        OverlayKind::Help => Overlay::help(),
        OverlayKind::Confirm => Overlay::confirm("Confirm?", None),
    };
    ui.push_overlay(overlay);
}

pub(super) fn push_image_preview(
    preview: ImagePreviewOverlay,
    app: &mut AppState,
    ui: &mut UiState,
) {
    ui.close_overlays_of(OverlayKind::ImagePreview);
    if let Some(target) = preview.current().cloned() {
        let fit = preview.fit_box(ui.term_width, ui.term_height);
        let key = AppState::preview_image_cache_key(
            target.owner_id(),
            target.att_id(),
            fit.view_cols,
            fit.view_rows,
            fit.zoom_pct,
            ui.graphics_caps.cell_px,
            ui.graphics_caps.protocol,
        );
        app.clear_image_error(&key);
        app.request_preview_image(
            &target,
            fit,
            ui.graphics_caps,
            AppState::modal_image_bg(&ui.theme),
        );
    }
    ui.push_overlay(Overlay::ImagePreview(preview));
}

fn open_image_preview(app: &mut AppState, ui: &mut UiState) {
    let in_thread_context =
        ui.focus() == Focus::Thread || (ui.composer_target_thread && ui.thread_drawer_open);
    let thread_preview = if in_thread_context {
        navigation::selected_thread_scope_and_index(app, ui)
            .and_then(|(scope, idx)| app.message_at(scope, idx))
            .filter(|msg| !msg.deleted)
            .and_then(|msg| ImagePreviewOverlay::from_teams_message(msg, Some(ui.attach_index)))
            .or_else(|| {
                app.active_thread.as_ref().and_then(|thread| {
                    thread
                        .replies
                        .iter()
                        .rev()
                        .chain(std::iter::once(&thread.root))
                        .filter(|msg| !msg.deleted)
                        .find_map(|msg| ImagePreviewOverlay::from_teams_message(msg, None))
                })
            })
    } else {
        None
    };

    let preview_opt = thread_preview
        .or_else(|| {
            navigation::selected_message_scope_and_index(app, ui)
                .and_then(|(scope, idx)| app.message_at(scope, idx))
                .filter(|msg| !msg.deleted)
                .and_then(|msg| ImagePreviewOverlay::from_teams_message(msg, Some(ui.attach_index)))
        })
        .or_else(|| {
            app.messages
                .iter()
                .rev()
                .filter(|msg| !msg.deleted)
                .find_map(|msg| ImagePreviewOverlay::from_teams_message(msg, None))
        });

    let Some(preview) = preview_opt else {
        ui.info("No image attachments to preview");
        return;
    };

    push_image_preview(preview, app, ui);
}

fn open_html_preview(app: &mut AppState, ui: &mut UiState) {
    let in_thread_context =
        ui.focus() == Focus::Thread || (ui.composer_target_thread && ui.thread_drawer_open);
    let target = if in_thread_context {
        navigation::selected_thread_scope_and_index(app, ui).or_else(|| {
            app.active_thread
                .as_ref()
                .map(|_| (MessageScope::ThreadRoot, 0))
        })
    } else {
        navigation::selected_message_scope_and_index(app, ui).or_else(|| {
            (!app.messages.is_empty()).then_some((MessageScope::Chat, app.messages.len() - 1))
        })
    };

    let Some((scope, msg_index)) = target else {
        ui.info("No message selected for HTML preview");
        return;
    };

    open_html_preview_for_message(scope, msg_index, app, ui);
}

fn open_html_preview_for_message(
    scope: MessageScope,
    msg_index: usize,
    app: &mut AppState,
    ui: &mut UiState,
) {
    let Some(msg) = app.message_at(scope, msg_index).cloned() else {
        ui.info("No message selected for HTML preview");
        return;
    };
    if msg.deleted {
        ui.info("Cannot preview a deleted message");
        return;
    }

    let eff = effective_attachments(&msg);
    if let Some(markup_att) = eff
        .iter()
        .find(|att| {
            HtmlPreviewOverlay::is_previewable_markup_attachment(att) && att.content_url.is_some()
        })
        .cloned()
    {
        let body_trimmed = msg.body_html.trim();
        let body_is_empty_or_placeholder = body_trimmed.is_empty()
            || (body_trimmed.starts_with("<attachment")
                && body_trimmed.ends_with("</attachment>")
                && !body_trimmed.contains("<p")
                && !body_trimmed.contains("<div"));
        if body_is_empty_or_placeholder {
            app.fetch_html_attachment(ui, markup_att);
            return;
        }
    }

    if let Some(overlay) = HtmlPreviewOverlay::from_teams_message(&msg) {
        ui.close_overlays_of(OverlayKind::HtmlPreview);
        ui.push_overlay(Overlay::HtmlPreview(Box::new(overlay)));
    } else {
        ui.info("No HTML content or Adaptive Card in this message");
    }
}

fn serve_active_html_preview(app: &mut AppState, ui: &mut UiState) {
    let payload = ui.overlays.last().and_then(|top| {
        if let Overlay::HtmlPreview(preview) = top {
            Some((preview.title().to_string(), preview.serve_html()))
        } else {
            None
        }
    });
    let Some((title, html)) = payload else {
        return;
    };
    app.serve_html_preview(ui, title, html);
}

pub(super) fn open_links_overlay_for_message(
    scope: MessageScope,
    msg_index: usize,
    app: &AppState,
    ui: &mut UiState,
) {
    let Some(msg) = app.message_at(scope, msg_index).filter(|m| !m.deleted) else {
        ui.info("No links found in focused message");
        return;
    };
    let extracted = links::extract_links_from_message(msg);
    if extracted.is_empty() {
        ui.info("No links found in focused message");
        return;
    }
    ui.close_overlays_of(OverlayKind::Links);
    ui.push_overlay(Overlay::links(LinksOverlay::new(
        extracted,
        msg.author_name.clone(),
    )));
}

pub(super) fn open_links_overlay(app: &AppState, ui: &mut UiState) {
    let in_thread_context =
        ui.focus() == Focus::Thread || (ui.composer_target_thread && ui.thread_drawer_open);

    let (extracted, source_label) = if in_thread_context {
        let mut found = navigation::selected_thread_scope_and_index(app, ui)
            .and_then(|(scope, idx)| app.message_at(scope, idx))
            .map(|msg| {
                (
                    links::extract_links_from_message(msg),
                    msg.author_name.clone(),
                )
            })
            .unwrap_or_else(|| (Vec::new(), String::new()));
        if found.0.is_empty() {
            if let Some(ref thread) = app.active_thread {
                let mut msgs = Vec::with_capacity(1 + thread.replies.len());
                msgs.push(&thread.root);
                msgs.extend(thread.replies.iter());
                found = (
                    links::extract_links_from_messages(&msgs),
                    "Thread".to_string(),
                );
            }
        }
        found
    } else {
        navigation::selected_message_scope_and_index(app, ui)
            .and_then(|(scope, idx)| app.message_at(scope, idx))
            .map(|msg| {
                (
                    links::extract_links_from_message(msg),
                    msg.author_name.clone(),
                )
            })
            .unwrap_or_else(|| (Vec::new(), String::new()))
    };

    if extracted.is_empty() {
        ui.info("No links found in focused message");
        return;
    }

    ui.close_overlays_of(OverlayKind::Links);
    ui.push_overlay(Overlay::links(LinksOverlay::new(extracted, source_label)));
}
