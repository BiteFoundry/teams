//! Sync, bootstrap, presence, daemon lifecycle, and task completion `UiMsg` handlers.

use std::collections::HashMap;

use crate::models::{
    ConversationKind, ConversationSummary, MessageItem, PresenceStatus, TeamSummary, UserProfile,
};

use super::super::helpers::preserve_nav_selection;
use super::super::{AppState, UiMsg, UiState};
use crate::ui::nav_pane;
use crate::ui::toast::ToastKind;

struct BootstrapPayload {
    error: Option<String>,
    me: Option<UserProfile>,
    presence: Option<PresenceStatus>,
    conversations: Vec<ConversationSummary>,
    teams: Vec<TeamSummary>,
    mentions: Vec<MessageItem>,
    presences: HashMap<String, PresenceStatus>,
    scope_warning: Option<String>,
}

impl AppState {
    pub(super) fn handle_sync_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::BootstrapDone {
                error,
                me,
                presence,
                conversations,
                teams,
                mentions,
                presences,
                scope_warning,
            } => self.handle_bootstrap_done(
                ui,
                BootstrapPayload {
                    error,
                    me,
                    presence,
                    conversations,
                    teams,
                    mentions,
                    presences,
                    scope_warning,
                },
            ),
            UiMsg::PeerPresencesLoaded(presences) => {
                if !presences.is_empty() {
                    self.presences.extend(presences);
                    self.bump_presences_gen();
                }
            }
            UiMsg::OlderChatsLoaded {
                conversations,
                reached_eof,
            } => self.handle_older_chats_loaded(ui, conversations, reached_eof),
            UiMsg::OlderChatsFailed => {
                self.loading_older_chats = false;
            }
            UiMsg::PresenceUpdated(status) => self.handle_presence_updated(status),
            UiMsg::DaemonAttached { pid, sync_busy } => {
                self.handle_daemon_attached(ui, pid, sync_busy);
            }
            UiMsg::DaemonDetached => self.handle_daemon_detached(),
            UiMsg::StartLocalBootstrap => {
                self.daemon_attached = false;
                self.daemon_pid = None;
                self.spawn_bootstrap(ui);
            }
            UiMsg::ProfileLoaded {
                me,
                presence,
                scope_warning,
            } => self.handle_profile_loaded(ui, me, presence, scope_warning),
            UiMsg::TaskDone {
                label,
                error,
                toast,
            } => self.handle_task_done(ui, label, error, toast),
            _ => unreachable!("non-sync UiMsg routed to handle_sync_ui_msg"),
        }
    }

    fn handle_bootstrap_done(&mut self, ui: &mut UiState, payload: BootstrapPayload) {
        let BootstrapPayload {
            error,
            me,
            presence,
            mut conversations,
            teams,
            mentions,
            presences,
            scope_warning,
        } = payload;
        if let Some(u) = me {
            self.my_user_id = u.id.clone();
            self.my_profile = Some(u);
        }
        if let Some(p) = presence {
            self.my_presence = Some(p);
        }
        let prev_row = nav_pane::nav_row_at(self, ui, ui.nav_selected);
        self.apply_active_read_guard(&mut conversations);
        self.conversations = conversations;
        self.teams = teams;
        self.activity_mentions = mentions;
        self.presences.extend(presences);
        self.bump_conversations_gen();
        self.bump_teams_gen();
        self.bump_mentions_gen();
        self.bump_presences_gen();
        preserve_nav_selection(self, ui, prev_row);
        self.syncing = false;
        self.emit_scope_warning_once(ui, scope_warning);
        self.sync_summary = if let Some(error) = error {
            ui.error(format!("Initial sync failed: {error}"));
            "Initial sync failed".to_string()
        } else {
            "Synced".to_string()
        };

        if self.active_conv_key.is_none() {
            if let Some(first) = self.conversations.first().cloned() {
                self.select_conversation_internal(ui, first.target, true, false);
            }
        }
    }

    fn handle_older_chats_loaded(
        &mut self,
        ui: &mut UiState,
        mut conversations: Vec<ConversationSummary>,
        reached_eof: bool,
    ) {
        self.loading_older_chats = false;
        self.chats_oldest_reached = reached_eof;
        if !conversations.is_empty() {
            let prev_row = nav_pane::nav_row_at(self, ui, ui.nav_selected);
            self.apply_active_read_guard(&mut conversations);
            self.conversations = conversations;
            self.bump_conversations_gen();
            preserve_nav_selection(self, ui, prev_row);
        }
    }

    fn handle_presence_updated(&mut self, status: PresenceStatus) {
        let uid = if status.user_id.is_empty() {
            self.my_user_id.clone()
        } else {
            status.user_id.clone()
        };
        self.my_presence = Some(PresenceStatus {
            user_id: uid.clone(),
            availability: status.availability.clone(),
            activity: status.activity.clone(),
        });
        if !uid.is_empty() {
            self.presences.insert(uid, status);
        }
        self.bump_presences_gen();
    }

    fn handle_daemon_attached(&mut self, ui: &mut UiState, pid: Option<u32>, sync_busy: bool) {
        self.daemon_attached = true;
        self.daemon_pid = pid;
        self.syncing = sync_busy;
        self.sync_summary = "Daemon connected".to_string();
        self.load_cached_teams();
        if self.active_conv_key.is_none() && self.active_target.is_none() {
            if let Some(first) = self
                .conversations
                .iter()
                .find(|c| c.kind != ConversationKind::Channel)
                .or_else(|| self.conversations.first())
                .cloned()
            {
                self.select_conversation_internal(ui, first.target, true, false);
            } else {
                self.sync_ctrl.set_focus(
                    self.active_target.clone(),
                    self.active_thread.as_ref().map(|t| t.root.msg_id.clone()),
                );
            }
        } else {
            self.sync_ctrl.set_focus(
                self.active_target.clone(),
                self.active_thread.as_ref().map(|t| t.root.msg_id.clone()),
            );
        }
        if self.my_profile.is_none() {
            self.spawn_me_profile_if_needed();
        }
    }

    fn handle_daemon_detached(&mut self) {
        self.daemon_attached = false;
        self.daemon_pid = None;
        if !self.syncing {
            self.sync_summary = "Local sync".to_string();
        }
        self.sync_ctrl.set_focus(
            self.active_target.clone(),
            self.active_thread.as_ref().map(|t| t.root.msg_id.clone()),
        );
    }

    fn handle_profile_loaded(
        &mut self,
        ui: &mut UiState,
        me: Option<UserProfile>,
        presence: Option<PresenceStatus>,
        scope_warning: Option<String>,
    ) {
        if let Some(u) = me {
            self.my_user_id = u.id.clone();
            self.my_profile = Some(u);
        }
        if let Some(p) = presence {
            self.my_presence = Some(p);
            self.bump_presences_gen();
        }
        self.emit_scope_warning_once(ui, scope_warning);
        if !self.my_user_id.is_empty() && self.activity_mentions.is_empty() {
            if let Ok(mentions) = self.storage.list_mentions_for_user(&self.my_user_id, 50) {
                self.activity_mentions = mentions;
                self.bump_mentions_gen();
            }
        }
    }

    fn handle_task_done(
        &mut self,
        ui: &mut UiState,
        label: String,
        error: Option<String>,
        toast: Option<(String, ToastKind)>,
    ) {
        ui.tasks.finish(&label, error);
        if let Some((text, kind)) = toast {
            match kind {
                ToastKind::Info => ui.toasts.info(text),
                ToastKind::Success => ui.toasts.success(text),
                ToastKind::Warning => ui.toasts.warn(text),
                ToastKind::Error => ui.toasts.error(text),
            }
        }
    }
}
