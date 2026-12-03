//! Thread, reply, message copy/delete, reactions, attachments, and link-opening actions.

use bitefoundry_tui_chrome::ConfirmSpec;

use crate::models::ConversationTarget;
use crate::parser::effective_attachments;
use crate::safe_text::is_openable_url;

use super::super::app::{AppState, Focus, UiState};
use super::super::composer::ReplyPreview;
use super::super::hitmap::MessageScope;
use super::super::nav_pane::{self, NavRow};
use super::super::overlays::links;
use super::super::overlays::{Overlay, OverlayKind};
use super::{composer, dispatch, mouse, navigation, overlays, Action};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    let action = match try_dispatch_threads_replies(action, app, ui) {
        Ok(quit) => return Ok(quit),
        Err(action) => action,
    };
    let action = match try_dispatch_copy_delete(action, app, ui) {
        Ok(quit) => return Ok(quit),
        Err(action) => action,
    };
    let action = match try_dispatch_reactions(action, app, ui) {
        Ok(quit) => return Ok(quit),
        Err(action) => action,
    };
    try_dispatch_attachments_links(action, app, ui)
}

fn try_dispatch_threads_replies(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::OpenThreadForSelected => {
            if let Some(idx) = navigation::selected_chat_index(app, ui) {
                app.open_thread(ui, idx);
            }
        }
        Action::OpenThread { msg_index } => {
            app.open_thread(ui, msg_index);
        }
        Action::CloseThreadDrawer => {
            app.close_thread(ui);
        }
        Action::ToggleComposerTarget => {
            if app.active_thread.is_some() {
                app.stash_and_reset_draft(ui);
                ui.composer_target_thread = !ui.composer_target_thread;
                app.restore_draft(ui);
            } else {
                ui.composer_target_thread = false;
                ui.info("No open thread; composing in main conversation");
            }
        }
        Action::ReplyToSelected => {
            if let Some((scope, msg_index)) = navigation::selected_message_scope_and_index(app, ui)
            {
                let _ = dispatch(Action::ReplyTo { scope, msg_index }, app, ui);
            }
        }
        Action::ReplyTo { scope, msg_index } => {
            if matches!(scope, MessageScope::Chat)
                && app
                    .active_target
                    .as_ref()
                    .is_some_and(ConversationTarget::is_channel)
            {
                app.open_thread(ui, msg_index);
                ui.set_focus(Focus::Composer);
            } else if let Some(msg) = app.message_at(scope, msg_index) {
                let reply = ReplyPreview {
                    msg_id: msg.msg_id.clone(),
                    author: msg.author_name.clone(),
                    text: msg.body_plain.chars().take(80).collect(),
                };
                if scope != MessageScope::Chat
                    && app
                        .active_target
                        .as_ref()
                        .is_some_and(ConversationTarget::is_channel)
                    && !ui.composer_target_thread
                {
                    app.stash_and_reset_draft(ui);
                    ui.composer_target_thread = true;
                    app.restore_draft(ui);
                }
                ui.composer.set_reply(reply);
                ui.set_focus(Focus::Composer);
            }
        }
        Action::CancelReply => {
            ui.composer.clear_reply();
        }
        other => return Err(other),
    }

    Ok(false)
}

fn try_dispatch_copy_delete(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::CopyMessage { scope, msg_index } => {
            if let Some(msg) = app.message_at(scope, msg_index) {
                let text = if let Some(sub) = &msg.subject {
                    format!("{sub}\n{}", msg.body_plain)
                } else {
                    msg.body_plain.clone()
                };
                composer::copy_to_clipboard(&text, ui);
            }
        }
        Action::CopySelectedMessage | Action::CopyFocused => {
            if let Some((scope, msg_index)) = navigation::selected_message_scope_and_index(app, ui)
            {
                let _ = dispatch(Action::CopyMessage { scope, msg_index }, app, ui);
            }
        }
        Action::CopySelectedDeepLink => copy_selected_deep_link(app, ui),
        Action::CopySelectedId => copy_selected_id(app, ui),
        Action::CopyText(text) => {
            composer::copy_to_clipboard(&text, ui);
        }
        Action::RequestDeleteMessage { scope, msg_index } => {
            request_delete_message(scope, msg_index, app, ui);
        }
        Action::RequestDeleteSelectedMessage => {
            if let Some((scope, msg_index)) = navigation::selected_message_scope_and_index(app, ui)
            {
                let _ = dispatch(Action::RequestDeleteMessage { scope, msg_index }, app, ui);
            }
        }
        Action::DeleteMessage {
            conv_key,
            msg_id,
            parent_msg_id,
        } => {
            app.delete_message(ui, conv_key, msg_id, parent_msg_id);
        }
        other => return Err(other),
    }

    Ok(false)
}

fn copy_selected_deep_link(app: &AppState, ui: &mut UiState) {
    let url = navigation::selected_message_scope_and_index(app, ui)
        .and_then(|(scope, msg_index)| app.message_at(scope, msg_index))
        .and_then(|msg| {
            msg.web_url
                .clone()
                .filter(|u| !u.trim().is_empty())
                .or_else(|| {
                    links::extract_links_from_message(msg)
                        .into_iter()
                        .next()
                        .map(|l| l.url)
                })
        })
        .or_else(|| {
            app.active_conversation()
                .and_then(|c| c.web_url.clone())
                .filter(|u| !u.trim().is_empty())
        });
    if let Some(link) = url {
        composer::copy_to_clipboard(&link, ui);
    } else {
        ui.info("No deep link or URL available for selection");
    }
}

fn copy_selected_id(app: &AppState, ui: &mut UiState) {
    let id = match ui.focus() {
        Focus::Nav => match nav_pane::nav_row_at(app, ui, ui.nav_selected) {
            Some(NavRow::Chat { conv_key, .. } | NavRow::TeamChannel { conv_key, .. }) => {
                Some(conv_key)
            }
            Some(NavRow::TeamHeader { team_id, .. }) => Some(team_id),
            Some(NavRow::ActivityMention { msg_id, .. }) => Some(msg_id),
            _ => app.active_conv_key.clone(),
        },
        _ => navigation::selected_message_scope_and_index(app, ui)
            .and_then(|(scope, msg_index)| app.message_at(scope, msg_index))
            .map(|msg| msg.msg_id.clone())
            .or_else(|| app.active_conv_key.clone()),
    };
    if let Some(val) = id {
        composer::copy_to_clipboard(&val, ui);
    } else {
        ui.info("No message or conversation ID selected");
    }
}

fn request_delete_message(scope: MessageScope, msg_index: usize, app: &AppState, ui: &mut UiState) {
    if let (Some(conv_key), Some(msg)) = (
        app.active_conv_key.clone(),
        app.message_at(scope, msg_index),
    ) {
        if !msg.is_me {
            ui.info("You can only delete your own messages");
            return;
        }
        let parent_msg_id = match scope {
            MessageScope::ThreadReply => app.active_thread.as_ref().map(|t| t.root.msg_id.clone()),
            _ => msg.parent_msg_id.clone(),
        };
        let conv_name = app.active_title();
        let preview: String = msg.body_plain.chars().take(60).collect();
        let snippet = if preview.trim().is_empty() {
            "(empty message)".to_string()
        } else {
            preview
        };
        let confirm = Action::DeleteMessage {
            conv_key,
            msg_id: msg.msg_id.clone(),
            parent_msg_id,
        };
        let spec = ConfirmSpec::destructive(
            "Delete Message",
            "This permanently deletes the message in Microsoft Teams for all participants.",
        )
        .with_blast_radius("Conversation", conv_name)
        .with_blast_radius("Action", "Delete message permanently")
        .with_blast_radius("Message", snippet);
        ui.push_overlay(Overlay::confirm_spec(spec, Some(confirm)));
    }
}

fn try_dispatch_reactions(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::OpenReactionsForSelected => {
            if let Some((scope, msg_index)) = navigation::selected_message_scope_and_index(app, ui)
            {
                ui.push_overlay(Overlay::reactions(scope, msg_index));
            }
        }
        Action::OpenReactions { scope, msg_index } => {
            ui.push_overlay(Overlay::reactions(scope, msg_index));
        }
        Action::ToggleReaction {
            scope,
            msg_index,
            reaction_type,
        } => {
            app.toggle_reaction(ui, scope, msg_index, reaction_type);
        }
        Action::ToggleReactionByIndex {
            scope,
            msg_index,
            reaction_index,
        } => {
            let reaction_type = app
                .message_at(scope, msg_index)
                .and_then(|m| m.reactions.get(reaction_index))
                .map(|r| r.reaction_type.clone());
            if let Some(rt) = reaction_type {
                app.toggle_reaction(ui, scope, msg_index, rt);
            }
        }
        other => return Err(other),
    }

    Ok(false)
}

fn try_dispatch_attachments_links(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::DownloadAttachment {
            scope,
            msg_index,
            attach_index,
        } => {
            app.download_attachment(ui, scope, msg_index, attach_index);
        }
        Action::PreviewAttachment {
            scope,
            msg_index,
            attach_index,
        } => {
            mouse::click_attachment(scope, msg_index, attach_index, app, ui);
        }
        Action::DownloadLatest => {
            if let Some((scope, msg_index)) = navigation::selected_message_scope_and_index(app, ui)
            {
                if app
                    .message_at(scope, msg_index)
                    .is_some_and(|m| !m.deleted && !effective_attachments(m).is_empty())
                {
                    app.download_attachment(ui, scope, msg_index, 0);
                    return Ok(false);
                }
            }
            if let Some((idx, _)) = app
                .messages
                .iter()
                .enumerate()
                .rev()
                .find(|(_, m)| !m.deleted && !effective_attachments(m).is_empty())
            {
                app.download_attachment(ui, MessageScope::Chat, idx, 0);
            } else {
                ui.info("No attachments to download");
            }
        }
        Action::OpenSendFile => {
            overlays::open_overlay(OverlayKind::PathInput, app, ui);
        }
        Action::OpenFilePicker => {
            overlays::open_overlay(OverlayKind::FilePicker, app, ui);
        }
        Action::AttachPickedFile(path) => {
            let caption = ui.composer.text().trim().to_string();
            if !caption.is_empty() {
                app.clear_current_draft(ui);
            }
            app.send_file(ui, path, caption);
        }
        Action::SendAttachmentPath { path, caption } => {
            app.send_file(ui, path, caption);
        }
        Action::AttachmentNext => {
            ui.attach_index = ui.attach_index.saturating_add(1);
        }
        Action::AttachmentPrev => {
            ui.attach_index = ui.attach_index.saturating_sub(1);
        }
        Action::OpenLinks => {
            overlays::open_links_overlay(app, ui);
        }
        Action::OpenLinksForMessage { scope, msg_index } => {
            overlays::open_links_overlay_for_message(scope, msg_index, app, ui);
        }
        Action::OpenUrl(url) => match open_url_decision(&url) {
            Err(reason) => ui.error(reason),
            Ok(()) => match open::that_detached(url.trim()) {
                Ok(()) => ui.info(format!("Opened link: {url}")),
                Err(err) => ui.error(format!("Failed to open link: {err}")),
            },
        },
        Action::ToggleShowHrefs => {
            ui.show_hrefs = !ui.show_hrefs;
            ui.info(if ui.show_hrefs {
                "Link URLs (href): Shown"
            } else {
                "Link URLs (href): Hidden"
            });
        }
        other => return Err(other),
    }

    Ok(false)
}

/// Decides whether `Action::OpenUrl` may launch `url`. Every overlay dispatches through
/// this sink, so `file:`, `javascript:`, `ms-*:`, UNC and local paths are refused here
/// regardless of where the link came from.
pub(crate) fn open_url_decision(url: &str) -> Result<(), &'static str> {
    if is_openable_url(url) {
        Ok(())
    } else {
        Err("Blocked link with unsupported scheme")
    }
}
