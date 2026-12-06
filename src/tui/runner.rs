//! TUI session lifecycle and zero-idle-CPU event loop runner.

use std::time::Instant;

use anyhow::Result;
use bitefoundry_media::pixel_layer::{erase_pixel_plan, PixelLayerTracker};
use bitefoundry_tui_chrome::{
    earliest_deadline, event_invalidates_hitmap, install_panic_hook, refresh_cell_px_paused,
    register_panic_cleanup, run_with_suspended_tui, EventReader, FramePacer, PasteBurstDetector,
    TermEventBacklog, TerminalGuard, BATCH_EVENT_CAP, BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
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
    action::{self, Action},
    app::{AppState, UiMsg, UiState},
    composer,
    overlays::Overlay,
};

use super::frame::{cleanup_kitty_on_panic, draw_frame, enter_terminal_session, ResilientTerminal};
use super::input::{process_terminal_event_with_burst, EventLoopState, LoopStep};
use super::supervisor::{spawn_sync_supervisor, SyncSupervisorChannels};
use super::{has_active_spinner, next_ui_deadline, LayoutSnapshot, SPINNER_TICK_INTERVAL};

struct TuiSession {
    guard: TerminalGuard,
    terminal: ResilientTerminal,
    pixel_tracker: PixelLayerTracker,
    app: AppState,
    ui: UiState,
    sync_ctrl: SyncController,
    core_rx: mpsc::UnboundedReceiver<CoreEvent>,
    ui_rx: mpsc::UnboundedReceiver<UiMsg>,
    term_ev_rx: mpsc::UnboundedReceiver<CrosstermEvent>,
    event_reader: EventReader,
    pacer: FramePacer,
    loop_state: EventLoopState,
    force_immediate_draw: bool,
    next_spinner_at: Option<Instant>,
    term_backlog: TermEventBacklog,
}

impl TuiSession {
    fn start(
        config: AppConfig,
        auth: AuthManager,
        graph: GraphClient,
        storage: Storage,
        theme_override: Option<&str>,
        no_nerd_fonts: bool,
    ) -> Result<Self> {
        register_panic_cleanup(cleanup_kitty_on_panic);
        install_panic_hook();

        let (guard, mut terminal, graphics_caps) = enter_terminal_session(config.image_protocol)?;
        let mut pixel_tracker = PixelLayerTracker::new();

        let (core_tx, core_rx) = mpsc::unbounded_channel::<CoreEvent>();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiMsg>();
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

        let (term_ev_tx, term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
        let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
        let mut pacer = FramePacer::default();
        pacer.mark_rendered(Instant::now());

        Ok(Self {
            guard,
            terminal,
            pixel_tracker,
            app,
            ui,
            sync_ctrl,
            core_rx,
            ui_rx,
            term_ev_rx,
            event_reader,
            pacer,
            loop_state: EventLoopState {
                dirty: false,
                pending_cell_px_refresh: false,
                last_activity_sent: None,
                window_focused: None,
            },
            force_immediate_draw: false,
            next_spinner_at: None,
            term_backlog: TermEventBacklog::new(),
        })
    }

    fn handle_cell_px_refresh(&mut self) {
        if !self.loop_state.pending_cell_px_refresh {
            return;
        }
        self.loop_state.pending_cell_px_refresh = false;
        let graphics_caps = &mut self.ui.graphics_caps;
        refresh_cell_px_paused(Some(&self.event_reader), &self.guard, || {
            let _ = img_preview::refresh_cell_pixel_size(graphics_caps);
        });
        let _ = self.guard.set_mouse_capture(self.ui.hover.capture_enabled);
        if matches!(self.ui.overlays.last(), Some(Overlay::ImagePreview(_))) {
            let _ = action::dispatch(Action::LoadPreviewImage, &mut self.app, &mut self.ui);
        }
    }

    fn handle_external_editor(&mut self) {
        if !self.ui.editor_requested {
            return;
        }
        self.ui.editor_requested = false;
        let term_size = (self.ui.term_width, self.ui.term_height);
        let clear_plan = self.pixel_tracker.plan_transition(&[], term_size);
        if clear_plan.erase_and_redraw {
            let _ = erase_pixel_plan(
                self.terminal.backend_mut().inner_mut(),
                &clear_plan,
                term_size,
            );
        }
        self.ui.active_pixel_graphics.clear();
        self.pixel_tracker.clear();
        let draft_before = self.ui.composer.text().to_string();
        let result = run_with_suspended_tui(
            &mut self.terminal,
            &mut self.guard,
            Some(&self.event_reader),
            || composer::external_edit(&draft_before),
        );
        let _ = self.guard.set_mouse_capture(self.ui.hover.capture_enabled);
        self.loop_state.dirty = true;
        self.force_immediate_draw = true;

        match result {
            Ok(edited) => {
                self.ui.composer.load_text(&edited);
                self.ui.info("Updated draft from external editor");
            }
            Err(err) => self.ui.error(format!("External editor error: {err}")),
        }
    }

    fn flush_pending_render(&mut self) -> Result<()> {
        if let Some(enabled) = self.ui.pending_mouse_capture_sync.take() {
            let _ = self.guard.set_mouse_capture(enabled);
        }
        if self.loop_state.dirty {
            let now = Instant::now();
            if self.force_immediate_draw || self.pacer.next_render_delay(now).is_none() {
                draw_frame(
                    &mut self.terminal,
                    &mut self.app,
                    &mut self.ui,
                    &mut self.pixel_tracker,
                )?;
                self.pacer.mark_rendered(Instant::now());
                self.loop_state.dirty = false;
                self.force_immediate_draw = false;
            }
        }
        Ok(())
    }

    fn compute_wake_deadline(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if !has_active_spinner(&self.app, &self.ui) {
            self.next_spinner_at = None;
        } else if self.next_spinner_at.is_none() {
            self.next_spinner_at = Some(now + SPINNER_TICK_INTERVAL);
        }
        let render_deadline = self
            .loop_state
            .dirty
            .then(|| self.pacer.next_render_deadline(now).unwrap_or(now));
        let ui_deadline = if let Some(sp_at) = self.next_spinner_at {
            earliest_deadline(
                Some(sp_at),
                earliest_deadline(
                    self.ui.toasts.next_expiry(),
                    self.ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
                ),
            )
        } else {
            next_ui_deadline(&self.app, &self.ui, now)
        };
        earliest_deadline(ui_deadline, render_deadline)
    }

    fn handle_timer_tick(&mut self) {
        let tick_now = Instant::now();
        if self.ui.toasts.tick(tick_now) {
            self.loop_state.dirty = true;
        }
        if self.ui.tasks.prune_stale(tick_now) > 0 {
            self.loop_state.dirty = true;
        }
        if self
            .ui
            .leader
            .is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT))
        {
            self.ui.leader = None;
            self.loop_state.dirty = true;
        }
        if has_active_spinner(&self.app, &self.ui) {
            if self.next_spinner_at.is_none_or(|at| tick_now >= at) {
                self.ui.spinner_tick = self.ui.spinner_tick.wrapping_add(1);
                self.next_spinner_at = Some(tick_now + SPINNER_TICK_INTERVAL);
                self.loop_state.dirty = true;
            }
        } else {
            self.next_spinner_at = None;
        }
    }

    fn coalesce_mouse_moved_events(&mut self, first_ev: CrosstermEvent) -> bool {
        self.term_backlog.push(first_ev);
        while matches!(
            self.term_backlog.peek(),
            Some(CrosstermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                ..
            }))
        ) {
            match self.term_ev_rx.try_recv() {
                Ok(next_ev) => {
                    let is_moved = matches!(
                        next_ev,
                        CrosstermEvent::Mouse(MouseEvent {
                            kind: MouseEventKind::Moved,
                            ..
                        })
                    );
                    self.term_backlog.push(next_ev);
                    if !is_moved {
                        break;
                    }
                }
                Err(mpsc::error::TryRecvError::Disconnected) => return true,
                Err(mpsc::error::TryRecvError::Empty) => break,
            }
        }
        false
    }

    async fn wait_for_next_event(&mut self) -> (bool, bool) {
        let mut should_quit = false;
        let mut need_redraw_before_coalesce = false;
        let wake_deadline = self.compute_wake_deadline();

        tokio::select! {
            () = async {
                match wake_deadline {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                self.handle_timer_tick();
            }
            maybe_core = self.core_rx.recv() => match maybe_core {
                Some(ev) => {
                    let before = LayoutSnapshot::capture(&self.app, &self.ui);
                    self.app.handle_core_event(&mut self.ui, ev);
                    self.loop_state.dirty = true;
                    if LayoutSnapshot::capture(&self.app, &self.ui) != before {
                        need_redraw_before_coalesce = true;
                    }
                }
                None => should_quit = true,
            },
            maybe_ui = self.ui_rx.recv() => if let Some(msg) = maybe_ui {
                let before = LayoutSnapshot::capture(&self.app, &self.ui);
                self.app.handle_ui_msg(&mut self.ui, msg);
                self.loop_state.dirty = true;
                if LayoutSnapshot::capture(&self.app, &self.ui) != before {
                    need_redraw_before_coalesce = true;
                }
            },
            maybe_ev = self.term_ev_rx.recv() => match maybe_ev {
                Some(ev) => {
                    should_quit = self.coalesce_mouse_moved_events(ev);
                }
                None => should_quit = true,
            },
        }
        (should_quit, need_redraw_before_coalesce)
    }

    async fn process_one_backlog_event(&mut self) -> (bool, bool) {
        let Some(ev) = self.term_backlog.pop() else {
            return (false, false);
        };
        let invalidates = event_invalidates_hitmap(&ev);
        let before = LayoutSnapshot::capture(&self.app, &self.ui);
        let quit = matches!(
            process_terminal_event_with_burst(
                ev,
                &mut self.term_backlog,
                &mut self.term_ev_rx,
                &mut self.app,
                &mut self.ui,
                &mut self.loop_state,
            )
            .await,
            LoopStep::Quit
        );
        let need_redraw = invalidates || LayoutSnapshot::capture(&self.app, &self.ui) != before;
        (quit, need_redraw)
    }

    fn drain_core_events(
        &mut self,
        batch_start: Instant,
        drained: &mut usize,
        progressed: &mut bool,
    ) -> (bool, bool) {
        while *drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
            match self.core_rx.try_recv() {
                Ok(ev) => {
                    let before = LayoutSnapshot::capture(&self.app, &self.ui);
                    self.app.handle_core_event(&mut self.ui, ev);
                    self.loop_state.dirty = true;
                    *drained += 1;
                    *progressed = true;
                    if LayoutSnapshot::capture(&self.app, &self.ui) != before {
                        return (false, true);
                    }
                }
                Err(mpsc::error::TryRecvError::Disconnected) => return (true, false),
                Err(mpsc::error::TryRecvError::Empty) => break,
            }
        }
        (false, false)
    }

    fn drain_ui_msgs(
        &mut self,
        batch_start: Instant,
        drained: &mut usize,
        progressed: &mut bool,
    ) -> bool {
        while *drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
            match self.ui_rx.try_recv() {
                Ok(msg) => {
                    let before = LayoutSnapshot::capture(&self.app, &self.ui);
                    self.app.handle_ui_msg(&mut self.ui, msg);
                    self.loop_state.dirty = true;
                    *drained += 1;
                    *progressed = true;
                    if LayoutSnapshot::capture(&self.app, &self.ui) != before {
                        return true;
                    }
                }
                Err(_) => break,
            }
        }
        false
    }

    fn pull_term_events(
        &mut self,
        batch_start: Instant,
        drained: &mut usize,
        progressed: &mut bool,
    ) -> bool {
        while *drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
            match self.term_ev_rx.try_recv() {
                Ok(ev) => {
                    let is_paste_key = matches!(
                        ev,
                        CrosstermEvent::Key(ref k)
                            if self.ui.accepts_text_input()
                                && PasteBurstDetector::is_candidate_key(k)
                    );
                    let stops_pull = event_invalidates_hitmap(&ev) || is_paste_key;
                    self.term_backlog.push(ev);
                    *drained += 1;
                    *progressed = true;
                    if stops_pull {
                        break;
                    }
                }
                Err(mpsc::error::TryRecvError::Disconnected) => return true,
                Err(mpsc::error::TryRecvError::Empty) => break,
            }
        }
        false
    }

    async fn drain_term_backlog(
        &mut self,
        batch_start: Instant,
        progressed: &mut bool,
    ) -> (bool, bool) {
        while !self.ui.editor_requested {
            let Some(ev) = self.term_backlog.pop() else {
                break;
            };
            let invalidates = event_invalidates_hitmap(&ev);
            let before = LayoutSnapshot::capture(&self.app, &self.ui);
            *progressed = true;
            if matches!(
                process_terminal_event_with_burst(
                    ev,
                    &mut self.term_backlog,
                    &mut self.term_ev_rx,
                    &mut self.app,
                    &mut self.ui,
                    &mut self.loop_state,
                )
                .await,
                LoopStep::Quit
            ) {
                return (true, false);
            }
            if invalidates || LayoutSnapshot::capture(&self.app, &self.ui) != before {
                return (false, true);
            }
            if batch_start.elapsed() >= BATCH_TIME_CAP {
                break;
            }
        }
        (false, false)
    }

    async fn drain_event_batch(
        &mut self,
        should_quit: &mut bool,
        need_redraw_before_coalesce: &mut bool,
    ) {
        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && !self.ui.editor_requested
            && !*need_redraw_before_coalesce
        {
            let mut progressed = false;
            let (core_quit, core_redraw) =
                self.drain_core_events(batch_start, &mut drained, &mut progressed);
            *should_quit |= core_quit;
            *need_redraw_before_coalesce |= core_redraw;
            if *should_quit || *need_redraw_before_coalesce {
                break;
            }

            if self.drain_ui_msgs(batch_start, &mut drained, &mut progressed) {
                *need_redraw_before_coalesce = true;
                break;
            }

            if self.term_backlog.is_empty()
                && self.pull_term_events(batch_start, &mut drained, &mut progressed)
            {
                *should_quit = true;
            }

            let (term_quit, term_redraw) =
                self.drain_term_backlog(batch_start, &mut progressed).await;
            *should_quit |= term_quit;
            *need_redraw_before_coalesce |= term_redraw;

            if *should_quit || *need_redraw_before_coalesce || !progressed {
                break;
            }
        }
    }

    async fn run_loop(&mut self) -> Result<()> {
        loop {
            self.handle_cell_px_refresh();
            self.handle_external_editor();
            self.flush_pending_render()?;

            let (mut should_quit, mut need_redraw_before_coalesce) = if self.term_backlog.is_empty()
            {
                self.wait_for_next_event().await
            } else {
                (false, false)
            };
            if should_quit {
                break;
            }

            let (backlog_quit, backlog_redraw) = self.process_one_backlog_event().await;
            should_quit |= backlog_quit;
            need_redraw_before_coalesce |= backlog_redraw;
            if should_quit {
                break;
            }

            self.drain_event_batch(&mut should_quit, &mut need_redraw_before_coalesce)
                .await;
            if need_redraw_before_coalesce {
                self.force_immediate_draw = true;
            }
            if should_quit {
                break;
            }
        }
        Ok(())
    }

    fn shutdown(self) {
        let Self {
            guard,
            mut app,
            ui,
            sync_ctrl,
            event_reader,
            ..
        } = self;
        sync_ctrl.request(SyncCommand::Shutdown);
        event_reader.pause();
        drop(event_reader);
        drop(guard);
        app.flush_draft_on_exit(&ui);
    }
}

pub(super) async fn run_with_persona_and_theme(
    config: AppConfig,
    _persona: Persona,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    let mut session =
        TuiSession::start(config, auth, graph, storage, theme_override, no_nerd_fonts)?;
    let result = session.run_loop().await;
    session.shutdown();
    result
}
