//! Focus cycling, pane zoom, leader chords, Go jumps, and layout toggles.

use std::time::Instant;

use bitefoundry_tui_chrome::{LeaderState, WHICH_KEY_TIMEOUT};

use crate::models::ConversationTarget;

use super::scroll::selected_chat_index;
use crate::ui::action::registry::{TeamsActionScope, TEAMS_ACTIONS};
use crate::ui::action::{dispatch, Action};
use crate::ui::app::{AppState, Focus, NarrowPane, UiState};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::Focus(focus) => {
            ui.set_focus(focus);
        }
        Action::NextFocus => cycle_focus(app, ui, true),
        Action::PrevFocus => cycle_focus(app, ui, false),
        Action::ToggleZoom => toggle_zoom(app, ui),
        Action::Unzoom => {
            ui.zoomed_pane = None;
        }
        Action::BeginLeader(ch) => {
            let scope = TeamsActionScope::from_focus(ui.focus());
            if TEAMS_ACTIONS.is_leader(ch, scope) {
                ui.leader = Some(LeaderState::new(ch, Instant::now()));
            }
        }
        Action::CancelLeader => {
            ui.leader = None;
        }
        Action::LeaderChord(chord) => {
            if let Some(leader) = ui.leader.take() {
                if !leader.is_expired(Instant::now(), WHICH_KEY_TIMEOUT) {
                    let scope = TeamsActionScope::from_focus(ui.focus());
                    if let Some(action_id) =
                        TEAMS_ACTIONS.resolve_leader_chord(leader.leader, chord, scope)
                    {
                        let quit = dispatch(action_id.to_action(), app, ui);
                        return Ok(quit);
                    }
                }
            }
        }
        Action::GoSidebar => {
            ui.zoomed_pane = None;
            ui.show_nav_rail = true;
            ui.narrow_pane = NarrowPane::List;
            ui.set_focus(Focus::Nav);
        }
        Action::GoChat => {
            if ui.zoomed_pane == Some(Focus::Thread) {
                ui.zoomed_pane = Some(Focus::Chat);
            }
            ui.narrow_pane = NarrowPane::Chat;
            ui.set_focus(Focus::Chat);
        }
        Action::GoThread => handle_go_thread(app, ui),
        Action::ToggleNavRail => {
            ui.show_nav_rail = !ui.show_nav_rail;
            app.config.show_nav_rail = ui.show_nav_rail;
            let _ = app.config.save();
        }
        Action::ToggleAutoThreadPane => {
            ui.auto_thread_pane = !ui.auto_thread_pane;
            app.config.auto_thread_pane = ui.auto_thread_pane;
            let _ = app.config.save();
            ui.info(if ui.auto_thread_pane {
                "Auto thread pane: On"
            } else {
                "Auto thread pane: Off"
            });
        }
        Action::ToggleNarrowPane => toggle_narrow_pane(app, ui),
        Action::SelectNarrowPane(pane) => match pane {
            NarrowPane::List => {
                ui.narrow_pane = NarrowPane::List;
                ui.set_focus(Focus::Nav);
            }
            NarrowPane::Chat => {
                ui.narrow_pane = NarrowPane::Chat;
                ui.set_focus(Focus::Composer);
            }
            NarrowPane::Thread => {
                if ui.thread_drawer_open && app.active_thread.is_some() {
                    ui.narrow_pane = NarrowPane::Thread;
                    ui.set_focus(Focus::Thread);
                }
            }
        },
        other => return Err(other),
    }

    Ok(false)
}

fn toggle_zoom(app: &AppState, ui: &mut UiState) {
    if ui.zoomed_pane.is_some() {
        ui.zoomed_pane = None;
    } else {
        let target = if ui.focus() == Focus::Thread
            && ui.thread_drawer_open
            && app.active_thread.is_some()
        {
            Focus::Thread
        } else {
            if ui.focus() == Focus::Nav {
                ui.set_focus(Focus::Chat);
                ui.narrow_pane = NarrowPane::Chat;
            }
            Focus::Chat
        };
        ui.zoomed_pane = Some(target);
    }
}

fn handle_go_thread(app: &mut AppState, ui: &mut UiState) {
    if ui.thread_drawer_open && app.active_thread.is_some() {
        if ui.zoomed_pane == Some(Focus::Chat) {
            ui.zoomed_pane = Some(Focus::Thread);
        }
        ui.narrow_pane = NarrowPane::Thread;
        ui.set_focus(Focus::Thread);
    } else if let Some(idx) = selected_chat_index(app, ui) {
        if app
            .active_target
            .as_ref()
            .is_some_and(ConversationTarget::is_channel)
        {
            app.open_thread(ui, idx);
            ui.narrow_pane = NarrowPane::Thread;
            ui.set_focus(Focus::Thread);
        } else {
            ui.info("No open thread for this conversation");
        }
    } else {
        ui.info("No open thread");
    }
}

fn toggle_narrow_pane(app: &AppState, ui: &mut UiState) {
    ui.narrow_pane = match ui.narrow_pane {
        NarrowPane::List => NarrowPane::Chat,
        NarrowPane::Chat => {
            if ui.thread_drawer_open && app.active_thread.is_some() {
                NarrowPane::Thread
            } else {
                NarrowPane::List
            }
        }
        NarrowPane::Thread => NarrowPane::Chat,
    };
    match ui.narrow_pane {
        NarrowPane::List => ui.set_focus(Focus::Nav),
        NarrowPane::Chat => ui.set_focus(Focus::Chat),
        NarrowPane::Thread => ui.set_focus(Focus::Thread),
    }
}

fn cycle_focus(app: &AppState, ui: &mut UiState, forward: bool) {
    let mut order = vec![Focus::Nav, Focus::Chat];
    if ui.thread_drawer_open && app.active_thread.is_some() {
        order.push(Focus::Thread);
    }
    order.push(Focus::Composer);

    let pos = order.iter().position(|f| *f == ui.focus).unwrap_or(0);
    let next_pos = if forward {
        (pos + 1) % order.len()
    } else {
        (pos + order.len() - 1) % order.len()
    };
    let next = order[next_pos];
    ui.set_focus(next);
    match next {
        Focus::Nav => ui.narrow_pane = NarrowPane::List,
        Focus::Chat => ui.narrow_pane = NarrowPane::Chat,
        Focus::Thread => ui.narrow_pane = NarrowPane::Thread,
        Focus::Composer | Focus::Overlay => {}
    }
}
