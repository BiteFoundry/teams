//! Workspace preferences, theming, sync/history, read state, people, presence, and updater actions.

use crate::config::MarkReadMode;
use crate::sync::SyncCommand;

use super::super::app::{AppState, Focus, UiState};
use super::super::theme::Theme;
use super::Action;

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        // Preferences & theming
        Action::ToggleNotify => {
            ui.notify = !ui.notify;
            app.config.notify = ui.notify;
            let _ = app.config.save();
            ui.info(if ui.notify {
                "Desktop notifications: On"
            } else {
                "Desktop notifications: Off"
            });
        }
        Action::ToggleDensity => {
            ui.density = ui.density.toggle();
            app.config.density = ui.density;
            let _ = app.config.save();
            ui.info(format!("Message density: {}", ui.density.label()));
        }
        Action::CycleTheme => {
            ui.theme_preset = ui.theme_preset.next();
            ui.theme_name = None;
            ui.theme = Theme::detect(ui.theme_preset);
            app.config.theme = ui.theme_preset;
            app.config.theme_name = None;
            let _ = app.config.save();
            app.clear_rendered_image_cache();
            ui.info(format!("Theme: {}", ui.theme_preset.label()));
        }
        Action::PreviewTheme(tokens) => {
            ui.theme = Theme::from_tokens(&tokens);
        }
        Action::ApplyTheme { id, label, tokens } => {
            ui.theme_preview_backup = None;
            ui.theme = Theme::from_tokens(&tokens);
            ui.theme_name = Some(id.clone());
            app.config.theme_name = Some(id);
            let _ = app.config.save();
            app.clear_rendered_image_cache();
            ui.info(format!("Theme saved: {label}"));
        }
        Action::RevertThemePreview => {
            if let Some(orig) = ui.theme_preview_backup.take() {
                ui.theme = orig;
            }
        }
        Action::ShowDownloadDir => {
            ui.info(format!("Downloads folder: {}", app.download_dir.display()));
        }

        // Sync, history & read state
        Action::RefreshAll => {
            app.sync_ctrl.request(SyncCommand::RefreshConversations);
            app.sync_ctrl.request(SyncCommand::SyncActiveNow);
            ui.info("Refreshing Teams conversations...");
        }
        Action::SyncHistory => {
            if matches!(ui.focus(), Focus::Thread) && app.active_thread.is_some() {
                app.refresh_active_thread(ui);
            } else {
                app.load_older_with_depth(ui, 150);
            }
        }
        Action::LoadOlder => {
            app.load_older(ui);
        }
        Action::MarkActiveRead => {
            if let Some(conv) = app.active_conversation() {
                app.set_conversation_read(ui, &conv.conv_key.clone(), conv.unread_count > 0, true);
            }
        }
        Action::CycleMarkReadMode => {
            let previous = app.config.mark_read_mode;
            app.config.mark_read_mode = match previous {
                MarkReadMode::OnOpen => MarkReadMode::Manual,
                MarkReadMode::Manual => MarkReadMode::Immediate,
                MarkReadMode::Immediate => MarkReadMode::OnOpen,
            };
            if let Err(err) = app.config.save() {
                app.config.mark_read_mode = previous;
                ui.error(format!("Could not save read mode: {err}"));
            }
        }

        // People, chats & presence
        Action::SearchUsers(query) => {
            app.search_users(ui, query);
        }
        Action::CreateChat { peers, topic } => {
            app.create_chat(ui, peers, topic);
        }
        Action::SetPresence {
            availability,
            activity,
        } => {
            app.set_presence(ui, availability, activity);
        }

        // Updater
        Action::CheckForUpdates => {
            app.check_for_updates(ui, true, false);
        }
        Action::ApplySelfUpdate => {
            app.check_for_updates(ui, false, false);
        }
        other => return Err(other),
    }

    Ok(false)
}
