//! Terminal key, mouse, paste-burst, resize, and window focus event handling.

use std::time::{Duration, Instant};

use bitefoundry_tui_chrome::{is_actionable_key, PasteBurstDetector, TermEventBacklog};
use ratatui::crossterm::event::{
    Event as CrosstermEvent, KeyModifiers, MouseButton, MouseEventKind,
};
use tokio::sync::mpsc;

use crate::sync::SyncCommand;
use crate::ui::{
    action::{self, Action},
    app::{AppState, UiState},
    event,
    overlays::Overlay,
};

const ACTIVITY_THROTTLE: Duration = Duration::from_secs(5);
const PASTE_BURST_POLL: Duration = Duration::from_millis(2);
const MAX_PASTE_BURST_EVENTS: usize = 4096;

pub(super) enum LoopStep {
    Continue,
    Quit,
}

pub(super) struct EventLoopState {
    pub(super) dirty: bool,
    pub(super) pending_cell_px_refresh: bool,
    pub(super) last_activity_sent: Option<Instant>,
    pub(super) window_focused: Option<bool>,
}

fn notify_activity_throttled(app: &AppState, last_activity_sent: &mut Option<Instant>) {
    if last_activity_sent.is_none_or(|t| t.elapsed() >= ACTIVITY_THROTTLE) {
        app.sync_ctrl.request(SyncCommand::NotifyUserActivity);
        *last_activity_sent = Some(Instant::now());
    }
}

pub(super) async fn process_terminal_event_with_burst(
    first_ev: CrosstermEvent,
    backlog: &mut TermEventBacklog,
    events: &mut mpsc::UnboundedReceiver<CrosstermEvent>,
    app: &mut AppState,
    ui: &mut UiState,
    loop_state: &mut EventLoopState,
) -> LoopStep {
    let CrosstermEvent::Key(first_key) = first_ev else {
        return handle_terminal_event(first_ev, app, ui, loop_state);
    };
    if !ui.accepts_text_input() || !PasteBurstDetector::is_candidate_key(&first_key) {
        return handle_terminal_event(CrosstermEvent::Key(first_key), app, ui, loop_state);
    }

    let mut detector = PasteBurstDetector::default();
    detector.push(first_key);
    let mut trailing_event: Option<CrosstermEvent> = None;
    let mut stream_ended = false;

    while detector.len() < MAX_PASTE_BURST_EVENTS {
        let has_enter = detector.has_enter();
        // Events the runner already queued arrived before anything still in the channel.
        let queued = match backlog.pop() {
            Some(ev) => Ok(ev),
            None => events.try_recv(),
        };
        let next_ev = match queued {
            Ok(ev) => Some(ev),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                stream_ended = true;
                break;
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                if !has_enter {
                    break;
                }
                match tokio::time::timeout(PASTE_BURST_POLL, events.recv()).await {
                    Ok(Some(ev)) => Some(ev),
                    Ok(None) => {
                        stream_ended = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
        };
        match next_ev {
            Some(CrosstermEvent::Key(k)) if !is_actionable_key(k) => continue,
            Some(CrosstermEvent::Key(k)) if PasteBurstDetector::is_candidate_key(&k) => {
                detector.push(k);
            }
            Some(other) => {
                trailing_event = Some(other);
                break;
            }
            None => break,
        }
    }

    match detector.into_paste_or_keys() {
        Ok(coalesced) => {
            notify_activity_throttled(app, &mut loop_state.last_activity_sent);
            loop_state.dirty = true;
            if action::dispatch(Action::Paste(coalesced), app, ui) {
                return LoopStep::Quit;
            }
        }
        Err(keys) => {
            for k in keys {
                if matches!(
                    handle_terminal_event(CrosstermEvent::Key(k), app, ui, loop_state),
                    LoopStep::Quit
                ) {
                    return LoopStep::Quit;
                }
            }
        }
    }

    if let Some(extra) = trailing_event {
        if matches!(
            handle_terminal_event(extra, app, ui, loop_state),
            LoopStep::Quit
        ) {
            return LoopStep::Quit;
        }
    }

    if stream_ended {
        LoopStep::Quit
    } else {
        LoopStep::Continue
    }
}

fn handle_terminal_event(
    ev: CrosstermEvent,
    app: &mut AppState,
    ui: &mut UiState,
    loop_state: &mut EventLoopState,
) -> LoopStep {
    match ev {
        CrosstermEvent::Key(key) => {
            if let Some(act) = event::resolve_key_with_leader(key, ui) {
                notify_activity_throttled(app, &mut loop_state.last_activity_sent);
                loop_state.dirty = true;
                if action::dispatch(act, app, ui) {
                    return LoopStep::Quit;
                }
            }
        }
        CrosstermEvent::Mouse(mouse) => match mouse.kind {
            MouseEventKind::Moved => {
                if action::handle_mouse_move(mouse.column, mouse.row, ui) {
                    loop_state.dirty = true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if action::handle_mouse_drag(mouse.column, mouse.row, app, ui) {
                    notify_activity_throttled(app, &mut loop_state.last_activity_sent);
                    loop_state.dirty = true;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                notify_activity_throttled(app, &mut loop_state.last_activity_sent);
                loop_state.dirty = true;
                if action::dispatch(
                    Action::MouseUp {
                        column: mouse.column,
                        row: mouse.row,
                    },
                    app,
                    ui,
                ) {
                    return LoopStep::Quit;
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                notify_activity_throttled(app, &mut loop_state.last_activity_sent);
                loop_state.dirty = true;
                let up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                let act = if mouse.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_)))
                {
                    Action::Input(if up { '+' } else { '-' })
                } else {
                    Action::MouseScroll {
                        delta: if up { -3 } else { 3 },
                        column: mouse.column,
                        row: mouse.row,
                    }
                };
                if action::dispatch(act, app, ui) {
                    return LoopStep::Quit;
                }
            }
            _ => {
                if let Some(act) = event::mouse_to_action(mouse, &ui.hitmap) {
                    notify_activity_throttled(app, &mut loop_state.last_activity_sent);
                    loop_state.dirty = true;
                    if action::dispatch(act, app, ui) {
                        return LoopStep::Quit;
                    }
                }
            }
        },
        CrosstermEvent::Paste(text) => {
            notify_activity_throttled(app, &mut loop_state.last_activity_sent);
            loop_state.dirty = true;
            if action::dispatch(Action::Paste(text), app, ui) {
                return LoopStep::Quit;
            }
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            loop_state.dirty = true;
            loop_state.pending_cell_px_refresh = true;
        }
        CrosstermEvent::FocusGained => {
            if loop_state.window_focused != Some(true) {
                loop_state.window_focused = Some(true);
                app.sync_ctrl.set_window_focus(true);
                loop_state.last_activity_sent = Some(Instant::now());
            }
        }
        CrosstermEvent::FocusLost => {
            if loop_state.window_focused != Some(false) {
                loop_state.window_focused = Some(false);
                app.sync_ctrl.set_window_focus(false);
            }
        }
    }
    LoopStep::Continue
}
