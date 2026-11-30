//! TUI entry shell and zero-idle-CPU event loop backed by `bitefoundry-tui-chrome`
//! and `bitefoundry-media`.

mod frame;
mod input;
mod supervisor;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_media::pixel_layer::{erase_pixel_plan, PixelLayerTracker};
use bitefoundry_tui_chrome::{
    earliest_deadline, event_invalidates_hitmap, install_panic_hook, next_loop_deadline,
    refresh_cell_px_paused, register_panic_cleanup, run_with_suspended_tui, EventReader,
    FramePacer, PasteBurstDetector, TermEventBacklog, BATCH_EVENT_CAP, BATCH_TIME_CAP,
    WHICH_KEY_TIMEOUT,
};
use ratatui::crossterm::event::{Event as CrosstermEvent, MouseEvent, MouseEventKind};
use tokio::sync::{mpsc, watch};

use crate::auth::AuthManager;
use crate::config::{AppConfig, Persona};
use crate::graph::GraphClient;
use crate::img_preview;
use crate::models::CoreEvent;
use crate::storage::Storage;
use crate::sync::{FocusTarget, SyncCommand, SyncController};
use crate::ui::{
    self,
    action::{self, Action},
    app::{AppState, UiMsg, UiState},
    composer,
    overlays::Overlay,
};

#[cfg(test)]
use frame::pixel_graphics_allowed_for_overlays;
use frame::{cleanup_kitty_on_panic, draw_frame, enter_terminal_session};
use input::{process_terminal_event_with_burst, EventLoopState, LoopStep};
use supervisor::{spawn_sync_supervisor, SyncSupervisorChannels};

const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(120);

fn has_active_spinner(app: &AppState, ui: &UiState) -> bool {
    ui.poll_retrying || app.syncing || ui.tasks.first_running().is_some()
}

fn next_ui_deadline(app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    next_loop_deadline(
        has_active_spinner(app, ui),
        SPINNER_TICK_INTERVAL,
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
        None,
        None,
        now,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutSnapshot {
    overlays_len: usize,
    top_overlay: Option<ui::overlays::OverlayKind>,
    active_nav_tab: usize,
    show_nav_rail: bool,
    narrow_pane: ui::app::NarrowPane,
    thread_drawer_open: bool,
    zoomed_pane: Option<ui::app::Focus>,
    leader: Option<char>,
    composer_target_thread: bool,
    show_subject: bool,
    mention_active: bool,
    active_conv_epoch: u64,
    nav_width_override: Option<u16>,
    thread_width_override: Option<u16>,
    term_size: (u16, u16),
}

impl LayoutSnapshot {
    fn capture(app: &AppState, ui: &UiState) -> Self {
        Self {
            overlays_len: ui.overlays.len(),
            top_overlay: ui.overlays.last().map(Overlay::kind),
            active_nav_tab: ui.active_nav_tab,
            show_nav_rail: ui.show_nav_rail,
            narrow_pane: ui.narrow_pane,
            thread_drawer_open: ui.thread_drawer_open,
            zoomed_pane: ui.zoomed_pane,
            leader: ui.leader.map(|l| l.leader),
            composer_target_thread: ui.composer_target_thread,
            show_subject: ui.show_subject,
            mention_active: ui.composer.mention_active(),
            active_conv_epoch: app.active_conv_epoch,
            nav_width_override: ui.nav_width_override,
            thread_width_override: ui.thread_width_override,
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

pub async fn run(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
) -> Result<()> {
    run_with_theme(config, auth, graph, storage, None).await
}

pub async fn run_with_theme(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
) -> Result<()> {
    run_with_options(config, auth, graph, storage, theme_override, false).await
}

pub async fn run_with_options(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    run_with_persona_and_theme(
        config,
        Persona::detect(),
        auth,
        graph,
        storage,
        theme_override,
        no_nerd_fonts,
    )
    .await
}

async fn run_with_persona_and_theme(
    config: AppConfig,
    _persona: Persona,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    register_panic_cleanup(cleanup_kitty_on_panic);
    install_panic_hook();

    let (mut guard, mut terminal, graphics_caps) = enter_terminal_session(config.image_protocol)?;
    let mut pixel_tracker = PixelLayerTracker::new();

    let (core_tx, mut core_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiMsg>();
    let (proxy_focus_tx, proxy_focus_rx) = watch::channel(FocusTarget::default());
    let (proxy_nudge_tx, proxy_nudge_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let sync_ctrl = SyncController::from_channels(proxy_focus_tx, proxy_nudge_tx, false);

    let mut ui = UiState::from_config_with_options(&config, theme_override, no_nerd_fonts);
    if let Ok(sz) = terminal.size() {
        ui.term_width = sz.width;
        ui.term_height = sz.height;
    }
    ui.graphics_caps = graphics_caps;
    ui.kitty_keyboard_supported = guard.keyboard_enhancement_enabled();
    let mut app = AppState::new(
        config.clone(),
        auth.clone(),
        graph.clone(),
        storage.clone(),
        sync_ctrl.clone(),
        ui_tx.clone(),
    );
    app.load_cached_teams();
    app.select_initial_cached_conversation(&mut ui);
    draw_frame(&mut terminal, &mut app, &mut ui, &mut pixel_tracker)?;

    spawn_sync_supervisor(
        config,
        auth,
        graph,
        storage,
        SyncSupervisorChannels {
            core_tx,
            ui_tx,
            proxy_focus_rx,
            proxy_nudge_rx,
        },
    );

    let (term_ev_tx, mut term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
    let mut pacer = FramePacer::default();
    pacer.mark_rendered(Instant::now());
    let mut loop_state = EventLoopState {
        dirty: false,
        pending_cell_px_refresh: false,
        last_activity_sent: None,
        window_focused: None,
    };
    let mut force_immediate_draw = false;
    let mut next_spinner_at: Option<Instant> = None;
    let mut term_backlog = TermEventBacklog::new();

    loop {
        if loop_state.pending_cell_px_refresh {
            loop_state.pending_cell_px_refresh = false;
            refresh_cell_px_paused(Some(&event_reader), &guard, || {
                let _ = img_preview::refresh_cell_pixel_size(&mut ui.graphics_caps);
            });
            let _ = guard.set_mouse_capture(ui.hover.capture_enabled);
            if matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_))) {
                let _ = action::dispatch(Action::LoadPreviewImage, &mut app, &mut ui);
            }
        }

        if ui.editor_requested {
            ui.editor_requested = false;
            let term_size = (ui.term_width, ui.term_height);
            let clear_plan = pixel_tracker.plan_transition(&[], term_size);
            if clear_plan.erase_and_redraw {
                let _ = erase_pixel_plan(terminal.backend_mut(), &clear_plan, term_size);
            }
            ui.active_pixel_graphics.clear();
            pixel_tracker.clear();
            let draft_before = ui.composer.text().to_string();
            let result =
                run_with_suspended_tui(&mut terminal, &mut guard, Some(&event_reader), || {
                    composer::external_edit(&draft_before)
                });
            let _ = guard.set_mouse_capture(ui.hover.capture_enabled);
            loop_state.dirty = true;
            force_immediate_draw = true;

            match result {
                Ok(edited) => {
                    ui.composer.load_text(&edited);
                    ui.info("Updated draft from external editor");
                }
                Err(err) => ui.error(format!("External editor error: {err}")),
            }
        }

        if let Some(enabled) = ui.pending_mouse_capture_sync.take() {
            let _ = guard.set_mouse_capture(enabled);
        }

        if loop_state.dirty {
            let now = Instant::now();
            if force_immediate_draw || pacer.next_render_delay(now).is_none() {
                draw_frame(&mut terminal, &mut app, &mut ui, &mut pixel_tracker)?;
                pacer.mark_rendered(Instant::now());
                loop_state.dirty = false;
                force_immediate_draw = false;
            }
        }

        let mut should_quit = false;
        let mut need_redraw_before_coalesce = false;
        if term_backlog.is_empty() {
            let now = Instant::now();
            if !has_active_spinner(&app, &ui) {
                next_spinner_at = None;
            } else if next_spinner_at.is_none() {
                next_spinner_at = Some(now + SPINNER_TICK_INTERVAL);
            }
            let render_deadline = loop_state
                .dirty
                .then(|| pacer.next_render_deadline(now))
                .flatten();
            let ui_deadline = if let Some(sp_at) = next_spinner_at {
                earliest_deadline(
                    Some(sp_at),
                    earliest_deadline(
                        ui.toasts.next_expiry(),
                        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
                    ),
                )
            } else {
                next_ui_deadline(&app, &ui, now)
            };
            let wake_deadline = earliest_deadline(ui_deadline, render_deadline);

            tokio::select! {
                () = async {
                    match wake_deadline {
                        Some(deadline) => {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let tick_now = Instant::now();
                    if ui.toasts.tick(tick_now) {
                        loop_state.dirty = true;
                    }
                    if ui.tasks.prune_stale(tick_now) > 0 {
                        loop_state.dirty = true;
                    }
                    if ui.leader.is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT)) {
                        ui.leader = None;
                        loop_state.dirty = true;
                    }
                    if has_active_spinner(&app, &ui) {
                        if next_spinner_at.is_none_or(|at| tick_now >= at) {
                            ui.spinner_tick = ui.spinner_tick.wrapping_add(1);
                            next_spinner_at = Some(tick_now + SPINNER_TICK_INTERVAL);
                            loop_state.dirty = true;
                        }
                    } else {
                        next_spinner_at = None;
                    }
                }
                maybe_core = core_rx.recv() => match maybe_core {
                    Some(ev) => {
                        let before = LayoutSnapshot::capture(&app, &ui);
                        app.handle_core_event(&mut ui, ev);
                        loop_state.dirty = true;
                        if LayoutSnapshot::capture(&app, &ui) != before {
                            need_redraw_before_coalesce = true;
                        }
                    }
                    None => should_quit = true,
                },
                maybe_ui = ui_rx.recv() => if let Some(msg) = maybe_ui {
                    let before = LayoutSnapshot::capture(&app, &ui);
                    app.handle_ui_msg(&mut ui, msg);
                    loop_state.dirty = true;
                    if LayoutSnapshot::capture(&app, &ui) != before {
                        need_redraw_before_coalesce = true;
                    }
                },
                maybe_ev = term_ev_rx.recv() => match maybe_ev {
                    Some(ev) => {
                        term_backlog.push(ev);
                        while matches!(
                            term_backlog.peek(),
                            Some(CrosstermEvent::Mouse(MouseEvent {
                                kind: MouseEventKind::Moved,
                                ..
                            }))
                        ) {
                            match term_ev_rx.try_recv() {
                                Ok(next_ev) => {
                                    let is_moved = matches!(
                                        next_ev,
                                        CrosstermEvent::Mouse(MouseEvent {
                                            kind: MouseEventKind::Moved,
                                            ..
                                        })
                                    );
                                    term_backlog.push(next_ev);
                                    if !is_moved {
                                        break;
                                    }
                                }
                                Err(mpsc::error::TryRecvError::Disconnected) => {
                                    should_quit = true;
                                    break;
                                }
                                Err(mpsc::error::TryRecvError::Empty) => break,
                            }
                        }
                    }
                    None => should_quit = true,
                },
            }
        }
        if should_quit {
            break;
        }

        if let Some(ev) = term_backlog.pop() {
            let invalidates = event_invalidates_hitmap(&ev);
            let before = LayoutSnapshot::capture(&app, &ui);
            if matches!(
                process_terminal_event_with_burst(
                    ev,
                    &mut term_ev_rx,
                    &mut app,
                    &mut ui,
                    &mut loop_state
                )
                .await,
                LoopStep::Quit
            ) {
                should_quit = true;
            }
            if invalidates || LayoutSnapshot::capture(&app, &ui) != before {
                need_redraw_before_coalesce = true;
            }
        }
        if should_quit {
            break;
        }

        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && !ui.editor_requested
            && !need_redraw_before_coalesce
        {
            let mut progressed = false;
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match core_rx.try_recv() {
                    Ok(ev) => {
                        let before = LayoutSnapshot::capture(&app, &ui);
                        app.handle_core_event(&mut ui, ev);
                        loop_state.dirty = true;
                        drained += 1;
                        progressed = true;
                        if LayoutSnapshot::capture(&app, &ui) != before {
                            need_redraw_before_coalesce = true;
                            break;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        should_quit = true;
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            if should_quit || need_redraw_before_coalesce {
                break;
            }
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match ui_rx.try_recv() {
                    Ok(msg) => {
                        let before = LayoutSnapshot::capture(&app, &ui);
                        app.handle_ui_msg(&mut ui, msg);
                        loop_state.dirty = true;
                        drained += 1;
                        progressed = true;
                        if LayoutSnapshot::capture(&app, &ui) != before {
                            need_redraw_before_coalesce = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            if need_redraw_before_coalesce {
                break;
            }
            if term_backlog.is_empty() {
                while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                    match term_ev_rx.try_recv() {
                        Ok(ev) => {
                            let is_paste_key = matches!(
                                ev,
                                CrosstermEvent::Key(ref k)
                                    if ui.accepts_text_input()
                                        && PasteBurstDetector::is_candidate_key(k)
                            );
                            let stops_pull = event_invalidates_hitmap(&ev) || is_paste_key;
                            term_backlog.push(ev);
                            drained += 1;
                            progressed = true;
                            if stops_pull {
                                break;
                            }
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            should_quit = true;
                            break;
                        }
                        Err(mpsc::error::TryRecvError::Empty) => break,
                    }
                }
            }
            while !ui.editor_requested {
                let Some(ev) = term_backlog.pop() else {
                    break;
                };
                let invalidates = event_invalidates_hitmap(&ev);
                let before = LayoutSnapshot::capture(&app, &ui);
                progressed = true;
                if matches!(
                    process_terminal_event_with_burst(
                        ev,
                        &mut term_ev_rx,
                        &mut app,
                        &mut ui,
                        &mut loop_state
                    )
                    .await,
                    LoopStep::Quit
                ) {
                    should_quit = true;
                    break;
                }
                if invalidates || LayoutSnapshot::capture(&app, &ui) != before {
                    need_redraw_before_coalesce = true;
                    break;
                }
                if batch_start.elapsed() >= BATCH_TIME_CAP {
                    break;
                }
            }
            if should_quit || need_redraw_before_coalesce || !progressed {
                break;
            }
        }
        if need_redraw_before_coalesce {
            force_immediate_draw = true;
        }
        if should_quit {
            break;
        }
    }

    app.stash_draft(&ui);
    sync_ctrl.request(SyncCommand::Shutdown);
    event_reader.pause();
    drop(event_reader);
    drop(guard);
    Ok(())
}
