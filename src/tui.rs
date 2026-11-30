//! TUI entry shell: terminal raw mode, mouse capture, keyboard enhancement, event loop, external editor.

use std::collections::VecDeque;
use std::io::{self, BufWriter, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_tui_chrome::{
    coalesce_pushed_event, earliest_deadline, is_actionable_key, is_safe_terminal_area,
    printable_text_char, restore_terminal_best_effort, run_with_suspended_tui, EventReader,
    FramePacer, PasteBurstDetector, SyncGuard, TerminalGuard as ChromeTerminalGuard,
    BATCH_EVENT_CAP, BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::crossterm::event::{
    DisableFocusChange, EnableFocusChange, Event as CrosstermEvent, KeyCode, KeyEvent,
    KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::terminal::supports_keyboard_enhancement;
use ratatui::crossterm::{cursor, execute, queue};
use ratatui::layout::{Position, Rect};
use ratatui::Terminal;
use tokio::sync::{mpsc, watch};

use crate::auth::AuthManager;
use crate::config::{AppConfig, ImageProtocolPreference, Persona};
use crate::graph::GraphClient;
use crate::img_preview::{self, ActivePixelGraphic, TerminalGraphicsCaps, TerminalImageProtocol};
use crate::models::CoreEvent;
use crate::storage::Storage;
use crate::sync::{self, FocusTarget, SyncCommand, SyncController};
use crate::ui::{
    self, action,
    action::Action,
    app::{AppState, UiMsg, UiState},
    composer, event,
    overlays::Overlay,
};

static KITTY_USED_GLOBAL: AtomicBool = AtomicBool::new(false);

/// VT DECSET sequences for X10 + button-motion + any-event hover (`?1003h`) + SGR mouse reporting.
/// Provided by `bitefoundry-tui-mouse` so Windows ConPTY / Windows Terminal / xterm.js and Unix
/// terminals consistently emit hover, drag, wheel, and SGR click events.
#[cfg(test)]
use bitefoundry_tui_mouse::{
    write_disable_mouse as write_vt_mouse_disable, write_enable_mouse_any as write_vt_mouse_enable,
    VT_DISABLE_MOUSE, VT_ENABLE_MOUSE_ANY,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct PixelReconcilePlan {
    erase_and_redraw: bool,
    delete_kitty: bool,
    erase_rects: Vec<Rect>,
    emit_desired: bool,
}

#[derive(Debug, Default)]
struct PixelLayerTracker {
    active: Vec<ActivePixelGraphic>,
    last_term_size: (u16, u16),
}

impl PixelLayerTracker {
    fn plan_transition(
        &self,
        desired: &[ActivePixelGraphic],
        term_size: (u16, u16),
        kitty_used: bool,
    ) -> PixelReconcilePlan {
        let term_resized = self.last_term_size != term_size;
        if self.active == desired && !term_resized {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: false,
            };
        }

        // Avoid full `terminal.clear()` flicker when only the `#crop:...` viewport changed
        // on the exact same rect and base image for Sixel without a terminal resize.
        let sixel_crop_only = !term_resized
            && self.active.len() == 1
            && desired.len() == 1
            && self.active[0].protocol == TerminalImageProtocol::Sixel
            && desired[0].protocol == TerminalImageProtocol::Sixel
            && self.active[0].rect == desired[0].rect
            && parse_pixel_key(&self.active[0].cache_key).0
                == parse_pixel_key(&desired[0].cache_key).0;

        if sixel_crop_only {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: true,
            };
        }

        let had_active = !self.active.is_empty();
        let delete_kitty = had_active
            && (kitty_used
                || self
                    .active
                    .iter()
                    .any(|g| g.protocol == TerminalImageProtocol::Kitty));
        let erase_rects = self
            .active
            .iter()
            .map(|prev| {
                Rect::new(
                    prev.rect.x,
                    prev.rect.y,
                    prev.rect.width.max(prev.cols),
                    prev.rect.height.max(prev.rows),
                )
            })
            .collect();

        PixelReconcilePlan {
            erase_and_redraw: had_active,
            delete_kitty,
            erase_rects,
            emit_desired: !desired.is_empty(),
        }
    }

    fn commit(&mut self, desired: Vec<ActivePixelGraphic>, term_size: (u16, u16)) {
        self.active = desired;
        self.last_term_size = term_size;
    }

    fn clear(&mut self) {
        self.active.clear();
    }
}

/// Overlay Z-order guard: pixel graphics are only permitted when `ImagePreview` or `HtmlPreview` is the top-most overlay.
fn pixel_graphics_allowed_for_overlays(overlays: &[Overlay]) -> bool {
    matches!(
        overlays.last(),
        Some(Overlay::ImagePreview(_) | Overlay::HtmlPreview(_))
    )
}

fn parse_pixel_key(key: &str) -> (&str, Option<(u16, u16, u16, u16)>) {
    if let Some((base, crop_str)) = key.rsplit_once("#crop:") {
        let mut parts = crop_str.split(',');
        if let (Some(sx), Some(sy), Some(vw), Some(vh), None) = (
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next(),
        ) {
            return (base, Some((sx, sy, vw, vh)));
        }
    }
    (key, None)
}

struct TerminalGuard {
    chrome: ChromeTerminalGuard,
    keyboard_enhanced: bool,
    kitty_used: bool,
    pixel_tracker: PixelLayerTracker,
}

type TerminalSession = (
    TerminalGuard,
    Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    TerminalGraphicsCaps,
);

impl TerminalGuard {
    fn enter(image_protocol: ImageProtocolPreference) -> Result<TerminalSession> {
        // Enter raw mode & alternate screen (without mouse capture yet) so Windows ConPTY
        // snapshots the original shell mode before probing graphics & cell pixel dimensions.
        let chrome = ChromeTerminalGuard::enter(false, cfg!(not(windows)))?;
        let graphics_caps = crate::img_preview::probe_terminal_graphics_caps(image_protocol);
        chrome.set_mouse_capture(true)?;

        let mut stdout = io::stdout();
        execute!(stdout, EnableFocusChange)?;

        let keyboard_enhanced = if supports_keyboard_enhancement().unwrap_or(false) {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )
            .is_ok()
        } else {
            false
        };

        let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;

        Ok((
            Self {
                chrome,
                keyboard_enhanced,
                kitty_used: false,
                pixel_tracker: PixelLayerTracker::default(),
            },
            terminal,
            graphics_caps,
        ))
    }

    fn set_mouse_capture(&self, enabled: bool) {
        let _ = self.chrome.set_mouse_capture(enabled);
    }

    fn suspend_extensions(&mut self) {
        use std::io::Write;
        let mut stdout = io::stdout();
        if self.kitty_used || KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ =
                stdout.write_all(crate::img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(crate::img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout, DisableFocusChange);
    }

    fn resume_extensions(&mut self, mouse_enabled: bool) {
        let _ = self.chrome.set_mouse_capture(mouse_enabled);
        let mut stdout = io::stdout();
        let _ = execute!(stdout, EnableFocusChange);
        if self.keyboard_enhanced {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            );
        }
    }

    fn restore(&mut self) {
        self.suspend_extensions();
        let _ = self.chrome.restore();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn install_panic_hook(keyboard_enhanced: bool) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let mut stdout = io::stdout();
        if KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ =
                stdout.write_all(crate::img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(crate::img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout, DisableFocusChange);
        restore_terminal_best_effort();
        prev(info);
    }));
}

const ACTIVITY_THROTTLE: Duration = Duration::from_secs(5);
const PASTE_BURST_POLL: Duration = Duration::from_millis(2);
const MAX_PASTE_BURST_EVENTS: usize = 4096;
const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(120);

fn has_active_spinner(app: &AppState, ui: &UiState) -> bool {
    ui.poll_retrying || app.syncing || ui.tasks.first_running().is_some()
}

fn next_ui_deadline(app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    let spinner = has_active_spinner(app, ui).then(|| now + SPINNER_TICK_INTERVAL);
    let toast_or_leader = earliest_deadline(
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
    );
    earliest_deadline(spinner, toast_or_leader)
}

/// Returns `true` when `key` is a candidate for Windows ConPTY paste-burst coalescing.
///
/// Accepts plain `Enter` and any printable character via [`printable_text_char`] (including
/// Windows European AltGr symbols like `@`, `€`, `{`, `}`, `[`, `]`, `\\` and key repeats).
fn is_paste_burst_candidate(key: &KeyEvent) -> bool {
    if !is_actionable_key(*key) {
        return false;
    }
    match key.code {
        KeyCode::Enter => key.modifiers == KeyModifiers::NONE,
        KeyCode::Char(_) => printable_text_char(*key).is_some(),
        _ => false,
    }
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

fn event_invalidates_hitmap(ev: &CrosstermEvent) -> bool {
    matches!(
        ev,
        CrosstermEvent::Resize(_, _)
            | CrosstermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown,
                ..
            })
    )
}

enum LoopStep {
    Continue,
    Quit,
}

struct EventLoopState {
    dirty: bool,
    pending_cell_px_refresh: bool,
    last_activity_sent: Option<Instant>,
    window_focused: Option<bool>,
}

async fn process_terminal_event_with_burst(
    first_ev: CrosstermEvent,
    events: &mut mpsc::UnboundedReceiver<CrosstermEvent>,
    app: &mut AppState,
    ui: &mut UiState,
    loop_state: &mut EventLoopState,
) -> LoopStep {
    let CrosstermEvent::Key(first_key) = first_ev else {
        return handle_terminal_event(
            first_ev,
            app,
            ui,
            &mut loop_state.dirty,
            &mut loop_state.pending_cell_px_refresh,
            &mut loop_state.last_activity_sent,
            &mut loop_state.window_focused,
        );
    };
    if !ui.accepts_text_input() || !is_paste_burst_candidate(&first_key) {
        return handle_terminal_event(
            CrosstermEvent::Key(first_key),
            app,
            ui,
            &mut loop_state.dirty,
            &mut loop_state.pending_cell_px_refresh,
            &mut loop_state.last_activity_sent,
            &mut loop_state.window_focused,
        );
    }

    let mut detector = PasteBurstDetector::default();
    detector.push(first_key);
    let mut trailing_event: Option<CrosstermEvent> = None;
    let mut stream_ended = false;

    while detector.len() < MAX_PASTE_BURST_EVENTS {
        let has_enter = detector.has_enter();
        let next_ev = match events.try_recv() {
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
            Some(CrosstermEvent::Key(k)) if !is_actionable_key(k) => {
                continue;
            }
            Some(CrosstermEvent::Key(k)) if is_paste_burst_candidate(&k) => {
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
                    handle_terminal_event(
                        CrosstermEvent::Key(k),
                        app,
                        ui,
                        &mut loop_state.dirty,
                        &mut loop_state.pending_cell_px_refresh,
                        &mut loop_state.last_activity_sent,
                        &mut loop_state.window_focused
                    ),
                    LoopStep::Quit
                ) {
                    return LoopStep::Quit;
                }
            }
        }
    }

    if let Some(extra) = trailing_event {
        if matches!(
            handle_terminal_event(
                extra,
                app,
                ui,
                &mut loop_state.dirty,
                &mut loop_state.pending_cell_px_refresh,
                &mut loop_state.last_activity_sent,
                &mut loop_state.window_focused
            ),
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

fn notify_activity_throttled(app: &AppState, last_activity_sent: &mut Option<Instant>) {
    if last_activity_sent.is_none_or(|t| t.elapsed() >= ACTIVITY_THROTTLE) {
        app.sync_ctrl.request(SyncCommand::NotifyUserActivity);
        *last_activity_sent = Some(Instant::now());
    }
}

/// Forces Ratatui 0.30's diff engine to repaint every cell inside `rects` on the current pass
/// (expanding 1 column left for CJK wide-glyph edge safety), replacing full `terminal.clear()` +
/// double `ui::draw` on pixel graphic dismissal.
fn mark_always_update_rects(buf: &mut Buffer, rects: &[Rect]) {
    let area = buf.area;
    for rect in rects {
        let mut clipped = rect.intersection(area);
        if clipped.width == 0 || clipped.height == 0 {
            continue;
        }
        if clipped.x > area.x {
            clipped.x -= 1;
            clipped.width = clipped
                .width
                .saturating_add(1)
                .min(area.right() - clipped.x);
        }
        for y in clipped.top()..clipped.bottom() {
            for x in clipped.left()..clipped.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                }
            }
        }
    }
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut AppState,
    ui: &mut UiState,
    guard: &mut TerminalGuard,
) -> Result<()> {
    use std::io::Write;

    let size = terminal.size()?;
    if !is_safe_terminal_area(Rect::new(0, 0, size.width, size.height)) {
        return Ok(());
    }

    let sync_guard = SyncGuard::begin()?;

    terminal.autoresize()?;
    let cursor_pos = {
        let mut frame = terminal.get_frame();
        ui::draw(&mut frame, app, ui)
    };

    let term_size = (ui.term_width, ui.term_height);
    let mut desired: Vec<ActivePixelGraphic> = Vec::new();
    struct DeferredPixelGraphic {
        pg: crate::ui::app::PendingPixelGraphic,
        clamped_rect: Rect,
    }
    let mut deferred: Vec<DeferredPixelGraphic> = Vec::new();

    if pixel_graphics_allowed_for_overlays(&ui.overlays) {
        let pending = std::mem::take(&mut ui.pending_pixel_graphics);
        for pg in pending {
            let safe_max_h = ui.term_height.saturating_sub(1).saturating_sub(pg.rect.y);
            let safe_max_w = ui.term_width.saturating_sub(pg.rect.x);
            let fit_w = pg.rect.width.min(safe_max_w);
            let fit_h = pg.rect.height.min(safe_max_h);
            if fit_w == 0 || fit_h == 0 {
                continue;
            }
            let clamped_rect = Rect::new(pg.rect.x, pg.rect.y, fit_w, fit_h);
            // Check availability & metadata WITHOUT encoding or cloning the pixel payload
            // until `plan_transition` confirms `plan.emit_desired == true`.
            let payload_len_opt: Option<usize> = if let Some(ref inline_payload) = pg.payload {
                Some(inline_payload.len())
            } else {
                let (base_key, crop) = parse_pixel_key(&pg.cache_key);
                app.image_cache.get(base_key).and_then(|rendered| {
                    if !rendered.protocol.is_pixel() {
                        return None;
                    }
                    if crop.is_some() || rendered.cols > fit_w || rendered.rows > fit_h {
                        if rendered.has_scroll_backing()
                            || (rendered.cols <= fit_w
                                && rendered.rows <= fit_h
                                && rendered.pixel_payload.is_some())
                        {
                            Some(rendered.pixel_payload.as_ref().map_or(0, String::len))
                        } else {
                            None
                        }
                    } else {
                        rendered.pixel_payload.as_ref().map(String::len)
                    }
                })
            };
            if let Some(payload_len) = payload_len_opt {
                desired.push(ActivePixelGraphic {
                    cache_key: pg.cache_key.clone(),
                    rect: clamped_rect,
                    protocol: pg.protocol,
                    cols: clamped_rect.width,
                    rows: clamped_rect.height,
                    payload_len,
                });
                deferred.push(DeferredPixelGraphic { pg, clamped_rect });
            }
        }
    }

    let plan = guard
        .pixel_tracker
        .plan_transition(&desired, term_size, guard.kitty_used);

    if plan.erase_and_redraw {
        if plan.delete_kitty {
            terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_preview_sequence().as_bytes())?;
            terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_all_sequence().as_bytes())?;
        }
        for rect in &plan.erase_rects {
            let erase = img_preview::erase_pixel_rect_sequence(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                ui.term_width,
                ui.term_height,
            );
            if !erase.is_empty() {
                terminal.backend_mut().write_all(erase.as_bytes())?;
            }
        }
        terminal.backend_mut().flush()?;
        ui.active_pixel_graphics.clear();
        mark_always_update_rects(terminal.current_buffer_mut(), &plan.erase_rects);
    }

    let apply_cursor = (!plan.emit_desired)
        .then_some(cursor_pos)
        .flatten()
        .map(|(cx, cy)| Position::new(cx, cy));
    let completed = terminal.apply_buffer_with_cursor(apply_cursor)?;

    if ui.drag_selection.is_pending()
        || ui.drag_selection.is_active()
        || ui.last_frame_buf.is_none()
    {
        ui.last_frame_buf = Some(completed.buffer.clone());
    }

    let committed = if plan.emit_desired {
        // Materialize viewport-cropped / full pixel payloads ONLY when actually emitting.
        let mut materialized: Vec<(ActivePixelGraphic, String)> =
            Vec::with_capacity(deferred.len());
        for (graphic, def) in desired.into_iter().zip(deferred) {
            let fit_w = def.clamped_rect.width;
            let fit_h = def.clamped_rect.height;
            let payload_opt: Option<String> = if let Some(inline_payload) = def.pg.payload {
                Some(inline_payload)
            } else {
                let (base_key, crop) = parse_pixel_key(&def.pg.cache_key);
                app.image_cache.get(base_key).and_then(|rendered| {
                    if let Some((sx, sy, vw, vh)) = crop {
                        rendered
                            .viewport_pixel_payload(sx, sy, vw.min(fit_w), vh.min(fit_h))
                            .map(|(p, _, _)| p)
                            .or_else(|| {
                                if rendered.cols <= fit_w && rendered.rows <= fit_h {
                                    rendered.pixel_payload.clone()
                                } else {
                                    None
                                }
                            })
                    } else if rendered.cols <= fit_w && rendered.rows <= fit_h {
                        rendered.pixel_payload.clone()
                    } else {
                        rendered
                            .viewport_pixel_payload(0, 0, fit_w, fit_h)
                            .map(|(p, _, _)| p)
                    }
                })
            };
            if let Some(payload) = payload_opt {
                materialized.push((graphic, payload));
            }
        }

        let any_kitty = materialized
            .iter()
            .any(|(g, _)| g.protocol == TerminalImageProtocol::Kitty);
        if any_kitty {
            terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_all_sequence().as_bytes())?;
            guard.kitty_used = true;
            KITTY_USED_GLOBAL.store(true, Ordering::Relaxed);
        }
        let multi_kitty = materialized
            .iter()
            .filter(|(g, _)| g.protocol == TerminalImageProtocol::Kitty)
            .count()
            > 1;
        let mut new_active = Vec::with_capacity(materialized.len());
        let mut committed_vec = Vec::with_capacity(materialized.len());
        for (idx, (graphic, payload)) in materialized.into_iter().enumerate() {
            queue!(
                terminal.backend_mut(),
                cursor::MoveTo(graphic.rect.x, graphic.rect.y)
            )?;
            if multi_kitty && graphic.protocol == TerminalImageProtocol::Kitty {
                let unique_id = img_preview::KITTY_PREVIEW_IMAGE_ID.saturating_add(idx as u32);
                let rewritten = payload.replacen(
                    &format!("i={},", img_preview::KITTY_PREVIEW_IMAGE_ID),
                    &format!("i={unique_id},"),
                    1,
                );
                terminal.backend_mut().write_all(rewritten.as_bytes())?;
            } else {
                terminal.backend_mut().write_all(payload.as_bytes())?;
            }
            new_active.push((graphic.cache_key.clone(), graphic.rect, graphic.protocol));
            committed_vec.push(graphic);
        }
        terminal.backend_mut().flush()?;
        ui.active_pixel_graphics = new_active;
        if let Some((cx, cy)) = cursor_pos {
            let _ = terminal.show_cursor();
            let _ = terminal.set_cursor_position((cx, cy));
        }
        committed_vec
    } else {
        if desired.is_empty() {
            ui.active_pixel_graphics.clear();
            if plan.delete_kitty {
                guard.kitty_used = false;
            }
        }
        desired
    };

    guard.pixel_tracker.commit(committed, term_size);
    sync_guard.finish()?;
    Ok(())
}

fn handle_terminal_event(
    ev: CrosstermEvent,
    app: &mut AppState,
    ui: &mut UiState,
    dirty: &mut bool,
    pending_cell_px_refresh: &mut bool,
    last_activity_sent: &mut Option<Instant>,
    window_focused: &mut Option<bool>,
) -> LoopStep {
    match ev {
        CrosstermEvent::Key(key) => {
            if let Some(act) = event::resolve_key_with_leader(key, ui) {
                notify_activity_throttled(app, last_activity_sent);
                *dirty = true;
                if action::dispatch(act, app, ui) {
                    return LoopStep::Quit;
                }
            }
        }
        CrosstermEvent::Mouse(mouse) => match mouse.kind {
            MouseEventKind::Moved => {
                if action::handle_mouse_move(mouse.column, mouse.row, ui) {
                    *dirty = true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if action::handle_mouse_drag(mouse.column, mouse.row, app, ui) {
                    notify_activity_throttled(app, last_activity_sent);
                    *dirty = true;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                notify_activity_throttled(app, last_activity_sent);
                *dirty = true;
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
            MouseEventKind::ScrollUp => {
                notify_activity_throttled(app, last_activity_sent);
                *dirty = true;
                let act = if mouse.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_)))
                {
                    Action::Input('+')
                } else {
                    Action::MouseScroll {
                        delta: -3,
                        column: mouse.column,
                        row: mouse.row,
                    }
                };
                if action::dispatch(act, app, ui) {
                    return LoopStep::Quit;
                }
            }
            MouseEventKind::ScrollDown => {
                notify_activity_throttled(app, last_activity_sent);
                *dirty = true;
                let act = if mouse.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_)))
                {
                    Action::Input('-')
                } else {
                    Action::MouseScroll {
                        delta: 3,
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
                    notify_activity_throttled(app, last_activity_sent);
                    *dirty = true;
                    if action::dispatch(act, app, ui) {
                        return LoopStep::Quit;
                    }
                }
            }
        },
        CrosstermEvent::Paste(text) => {
            notify_activity_throttled(app, last_activity_sent);
            *dirty = true;
            if action::dispatch(Action::Paste(text), app, ui) {
                return LoopStep::Quit;
            }
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            *dirty = true;
            *pending_cell_px_refresh = true;
        }
        CrosstermEvent::FocusGained => {
            if *window_focused != Some(true) {
                *window_focused = Some(true);
                app.sync_ctrl.set_window_focus(true);
                *last_activity_sent = Some(Instant::now());
            }
        }
        CrosstermEvent::FocusLost => {
            if *window_focused != Some(false) {
                *window_focused = Some(false);
                app.sync_ctrl.set_window_focus(false);
            }
        }
    }
    LoopStep::Continue
}

struct SyncSupervisorChannels {
    core_tx: mpsc::UnboundedSender<CoreEvent>,
    ui_tx: mpsc::UnboundedSender<UiMsg>,
    proxy_focus_rx: watch::Receiver<FocusTarget>,
    proxy_nudge_rx: mpsc::UnboundedReceiver<SyncCommand>,
}

fn spawn_sync_supervisor(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    channels: SyncSupervisorChannels,
) {
    let SyncSupervisorChannels {
        core_tx,
        ui_tx,
        mut proxy_focus_rx,
        mut proxy_nudge_rx,
    } = channels;
    tokio::spawn(async move {
        let expected_user_id = auth
            .current_tokens()
            .await
            .and_then(|t| t.user_id)
            .filter(|id| !id.is_empty());

        if core_tx.is_closed() {
            return;
        }

        if config.auto_daemon {
            let _ =
                crate::daemon::ensure_daemon_started(&config, expected_user_id.as_deref()).await;
        }

        if core_tx.is_closed() {
            return;
        }

        let mut fell_back_from_daemon = false;

        if let Some(mut conn) =
            crate::daemon::try_connect_tui(&config, expected_user_id.as_deref()).await
        {
            let _ = ui_tx.send(UiMsg::DaemonAttached {
                pid: conn.status.pid,
                sync_busy: conn.status.sync_busy,
            });
            let initial_focus = proxy_focus_rx.borrow_and_update().clone();
            if initial_focus.target.is_some() || initial_focus.thread_root_id.is_some() {
                conn.sync_ctrl
                    .set_focus(initial_focus.target, initial_focus.thread_root_id);
            }

            loop {
                tokio::select! {
                    ev = conn.events_rx.recv() => {
                        match ev {
                            Some(core_ev) => {
                                if core_tx.send(core_ev).is_err() {
                                    return;
                                }
                            }
                            None => {
                                fell_back_from_daemon = true;
                                break;
                            }
                        }
                    }
                    cmd = proxy_nudge_rx.recv() => {
                        match cmd {
                            None | Some(SyncCommand::Shutdown) => return,
                            Some(cmd) => conn.sync_ctrl.request(cmd),
                        }
                    }
                    changed = proxy_focus_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let focus = proxy_focus_rx.borrow_and_update().clone();
                        conn.sync_ctrl.set_focus(focus.target, focus.thread_root_id);
                    }
                }
            }
        }

        if core_tx.is_closed() {
            return;
        }

        let local_ctrl = sync::spawn_sync_engine(config, graph, storage, core_tx);
        if fell_back_from_daemon {
            let _ = ui_tx.send(UiMsg::DaemonDetached);
        } else {
            let _ = ui_tx.send(UiMsg::StartLocalBootstrap);
        }

        let current_focus = proxy_focus_rx.borrow_and_update().clone();
        if current_focus.target.is_some() || current_focus.thread_root_id.is_some() {
            local_ctrl.set_focus(current_focus.target, current_focus.thread_root_id);
        }

        loop {
            tokio::select! {
                cmd = proxy_nudge_rx.recv() => {
                    match cmd {
                        None | Some(SyncCommand::Shutdown) => {
                            local_ctrl.request(SyncCommand::Shutdown);
                            break;
                        }
                        Some(cmd) => local_ctrl.request(cmd),
                    }
                }
                changed = proxy_focus_rx.changed() => {
                    if changed.is_err() {
                        local_ctrl.request(SyncCommand::Shutdown);
                        break;
                    }
                    let focus = proxy_focus_rx.borrow_and_update().clone();
                    local_ctrl.set_focus(focus.target, focus.thread_root_id);
                }
            }
        }
    });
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
    // Enter raw mode, probe graphics caps BEFORE mouse capture, then enter TUI.
    let (mut guard, mut terminal, graphics_caps) = TerminalGuard::enter(config.image_protocol)?;
    install_panic_hook(guard.keyboard_enhanced);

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
    ui.kitty_keyboard_supported = guard.keyboard_enhanced;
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
    draw_frame(&mut terminal, &mut app, &mut ui, &mut guard)?;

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
    let mut term_backlog: VecDeque<CrosstermEvent> = VecDeque::new();

    loop {
        if loop_state.pending_cell_px_refresh {
            loop_state.pending_cell_px_refresh = false;
            #[cfg(windows)]
            {
                event_reader.pause();
                let _ = img_preview::refresh_cell_pixel_size(&mut ui.graphics_caps);
                guard.set_mouse_capture(ui.hover.capture_enabled);
                event_reader.resume();
            }
            #[cfg(not(windows))]
            {
                let _ = img_preview::refresh_cell_pixel_size(&mut ui.graphics_caps);
            }
            if matches!(
                ui.overlays.last(),
                Some(ui::overlays::Overlay::ImagePreview(_))
            ) {
                let _ = action::dispatch(Action::LoadPreviewImage, &mut app, &mut ui);
            }
        }

        if ui.editor_requested {
            ui.editor_requested = false;
            let active = std::mem::take(&mut ui.active_pixel_graphics);
            if !active.is_empty() {
                use std::io::Write;
                let mut deleted_kitty = false;
                for (_, rect, proto) in active {
                    if proto == TerminalImageProtocol::Kitty {
                        if !deleted_kitty {
                            let _ = terminal
                                .backend_mut()
                                .write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
                            let _ = terminal
                                .backend_mut()
                                .write_all(img_preview::kitty_delete_all_sequence().as_bytes());
                            deleted_kitty = true;
                        }
                    } else {
                        let erase = img_preview::erase_pixel_rect_sequence(
                            rect.x,
                            rect.y,
                            rect.width,
                            rect.height,
                            ui.term_width,
                            ui.term_height,
                        );
                        if !erase.is_empty() {
                            let _ = terminal.backend_mut().write_all(erase.as_bytes());
                        }
                    }
                }
                let _ = terminal.backend_mut().flush();
            }
            guard.pixel_tracker.clear();
            guard.suspend_extensions();
            let draft_before = ui.composer.text().to_string();
            let result = run_with_suspended_tui(
                &mut terminal,
                &mut guard.chrome,
                Some(&event_reader),
                || composer::external_edit(&draft_before),
            );
            guard.resume_extensions(ui.hover.capture_enabled);
            loop_state.dirty = true;
            force_immediate_draw = true;

            match result {
                Ok(edited) => {
                    ui.composer.load_text(&edited);
                    ui.info("Updated draft from external editor");
                }
                Err(err) => {
                    ui.error(format!("External editor error: {err}"));
                }
            }
        }

        if let Some(enabled) = ui.pending_mouse_capture_sync.take() {
            guard.set_mouse_capture(enabled);
        }

        if loop_state.dirty {
            let now = Instant::now();
            if force_immediate_draw || pacer.next_render_delay(now).is_none() {
                draw_frame(&mut terminal, &mut app, &mut ui, &mut guard)?;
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
            let toast_or_leader = earliest_deadline(
                ui.toasts.next_expiry(),
                ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
            );
            let ui_deadline = if let Some(sp_at) = next_spinner_at {
                earliest_deadline(Some(sp_at), toast_or_leader)
            } else {
                next_ui_deadline(&app, &ui, now)
            };
            let render_deadline = if loop_state.dirty {
                pacer.next_render_deadline(now)
            } else {
                None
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
                    let before = ui.toasts.len();
                    ui.toasts.tick(tick_now);
                    if ui.toasts.len() != before {
                        loop_state.dirty = true;
                    }
                    if ui
                        .leader
                        .is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT))
                    {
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
                maybe_core = core_rx.recv() => {
                    match maybe_core {
                        Some(ev) => {
                            let before = LayoutSnapshot::capture(&app, &ui);
                            app.handle_core_event(&mut ui, ev);
                            loop_state.dirty = true;
                            if LayoutSnapshot::capture(&app, &ui) != before {
                                need_redraw_before_coalesce = true;
                            }
                        }
                        None => should_quit = true,
                    }
                }
                maybe_ui = ui_rx.recv() => {
                    if let Some(msg) = maybe_ui {
                        let before = LayoutSnapshot::capture(&app, &ui);
                        app.handle_ui_msg(&mut ui, msg);
                        loop_state.dirty = true;
                        if LayoutSnapshot::capture(&app, &ui) != before {
                            need_redraw_before_coalesce = true;
                        }
                    }
                }
                maybe_ev = term_ev_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => {
                            let mut coalesced = Vec::with_capacity(1);
                            coalesce_pushed_event(&mut coalesced, ev);
                            while matches!(
                                coalesced.last(),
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
                                        coalesce_pushed_event(&mut coalesced, next_ev);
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
                            term_backlog.extend(coalesced);
                        }
                        None => should_quit = true,
                    }
                }
            }
        }
        if should_quit {
            break;
        }

        if let Some(ev) = term_backlog.pop_front() {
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

        // Dual-bounded event draining (BATCH_EVENT_CAP = 4096, BATCH_TIME_CAP = 16ms) with
        // hover-storm coalescing, stopping immediately after clicks, wheel scrolls, resizes,
        // or any layout/overlay/tab change so subsequent clicks hit-test a fresh hitmap.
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
                let mut coalesced: Vec<CrosstermEvent> = Vec::new();
                while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                    match term_ev_rx.try_recv() {
                        Ok(ev) => {
                            let is_paste_key = matches!(
                                ev,
                                CrosstermEvent::Key(ref k)
                                    if ui.accepts_text_input() && is_paste_burst_candidate(k)
                            );
                            let stops_pull = event_invalidates_hitmap(&ev) || is_paste_key;
                            coalesce_pushed_event(&mut coalesced, ev);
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
                term_backlog.extend(coalesced);
            }
            while let Some(ev) = term_backlog.pop_front() {
                if ui.editor_requested {
                    term_backlog.push_front(ev);
                    break;
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn paste_burst_detector_coalesces_multiline_burst() {
        let mut d = PasteBurstDetector::default();
        for ch in ['h', 'i'] {
            let k = press(KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(is_paste_burst_candidate(&k));
            d.push(k);
        }
        let altgr_at = press(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert!(is_paste_burst_candidate(&altgr_at));
        d.push(altgr_at);
        d.push(press(KeyCode::Enter, KeyModifiers::NONE));
        d.push(press(KeyCode::Char('b'), KeyModifiers::SHIFT));
        assert_eq!(d.into_paste_or_keys(), Ok("hi@\nb".to_string()));
    }

    #[test]
    fn paste_burst_detector_preserves_single_enter_and_plain_typing() {
        let mut single_enter = PasteBurstDetector::default();
        single_enter.push(press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(single_enter.into_paste_or_keys().is_err());

        let mut plain_typing = PasteBurstDetector::default();
        plain_typing.push(press(KeyCode::Char('a'), KeyModifiers::NONE));
        plain_typing.push(press(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(plain_typing.into_paste_or_keys().is_err());

        let mut only_enters = PasteBurstDetector::default();
        only_enters.push(press(KeyCode::Enter, KeyModifiers::NONE));
        only_enters.push(press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(only_enters.into_paste_or_keys().is_err());

        assert!(!is_paste_burst_candidate(&press(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_paste_burst_candidate(&press(
            KeyCode::Enter,
            KeyModifiers::ALT
        )));
    }

    #[test]
    fn mark_always_update_rects_forces_diff_for_identical_cells() {
        let prev = Buffer::with_lines(["hello world", "second line"]);
        let mut next = Buffer::with_lines(["hello world", "second line"]);
        assert!(prev.diff(&next).is_empty());

        mark_always_update_rects(&mut next, &[Rect::new(2, 0, 3, 1)]);
        let diff = prev.diff(&next);
        // Expanded 1 col left for CJK edge safety -> cols 1..5 on row 0 (4 cells).
        assert_eq!(diff.len(), 4);
        assert!(diff.iter().all(|&(_, y, _)| y == 0));
    }

    #[test]
    fn test_parse_pixel_key_extracts_base_and_crop() {
        assert_eq!(
            parse_pixel_key("m1:att1:92x140:sixel#crop:2,10,80,25"),
            ("m1:att1:92x140:sixel", Some((2, 10, 80, 25)))
        );
        assert_eq!(
            parse_pixel_key("m1:att1:92x140:sixel"),
            ("m1:att1:92x140:sixel", None)
        );
        assert_eq!(
            parse_pixel_key("m1:att1:92x140:sixel#crop:bad"),
            ("m1:att1:92x140:sixel#crop:bad", None)
        );
    }

    #[test]
    fn test_pixel_tracker_erase_switch_sixel_crop_and_resize() {
        let mut tracker = PixelLayerTracker::default();
        let img_a = ActivePixelGraphic {
            cache_key: "m1:att1:80x120:sixel#crop:0,0,80,24".to_string(),
            rect: Rect::new(4, 2, 80, 24),
            protocol: TerminalImageProtocol::Sixel,
            cols: 80,
            rows: 24,
            payload_len: 4096,
        };
        tracker.commit(vec![img_a.clone()], (120, 36));

        // Same graphic & size -> skip erase and emit
        let noop = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36), false);
        assert!(!noop.erase_and_redraw);
        assert!(!noop.emit_desired);

        // Sixel crop-only scroll on exact same rect -> emit without full-screen clear flicker
        let img_a_scrolled = ActivePixelGraphic {
            cache_key: "m1:att1:80x120:sixel#crop:0,6,80,24".to_string(),
            ..img_a.clone()
        };
        let scroll_plan = tracker.plan_transition(&[img_a_scrolled], (120, 36), false);
        assert!(!scroll_plan.erase_and_redraw);
        assert!(scroll_plan.emit_desired);

        // Closing modal / switching chat -> erase previous rect and redraw
        let close_plan = tracker.plan_transition(&[], (120, 36), false);
        assert!(close_plan.erase_and_redraw);
        assert!(!close_plan.delete_kitty);
        assert_eq!(close_plan.erase_rects, vec![img_a.rect]);
        assert!(!close_plan.emit_desired);

        // Terminal resize with same graphic still forces erase + redraw + re-emit
        let resize_plan = tracker.plan_transition(&[img_a], (130, 36), false);
        assert!(resize_plan.erase_and_redraw);
        assert!(resize_plan.emit_desired);
    }

    #[test]
    fn test_overlay_z_order_guard_blocks_pixels_under_other_modals() {
        assert!(!pixel_graphics_allowed_for_overlays(&[]));
        assert!(!pixel_graphics_allowed_for_overlays(&[
            Overlay::command_palette()
        ]));

        let preview = crate::ui::overlays::image_preview::ImagePreviewOverlay {
            items: Vec::new(),
            index: 0,
            zoom_pct: 100,
            scroll_y: 0,
            scroll_x: 0,
            error: None,
        };
        assert!(pixel_graphics_allowed_for_overlays(&[
            Overlay::ImagePreview(preview.clone())
        ]));
        assert!(pixel_graphics_allowed_for_overlays(&[
            Overlay::html_preview(None, "<p>hi</p>".to_string())
        ]));
        assert!(!pixel_graphics_allowed_for_overlays(&[
            Overlay::ImagePreview(preview),
            Overlay::confirm("Quit?", None),
        ]));
        assert!(!pixel_graphics_allowed_for_overlays(&[
            Overlay::html_preview(None, "<p>hi</p>".to_string()),
            Overlay::confirm("Quit?", None),
        ]));
    }

    #[test]
    fn test_vt_mouse_enable_and_disable_ansi_sequences() {
        let mut enable_buf = Vec::new();
        write_vt_mouse_enable(&mut enable_buf).unwrap();
        assert_eq!(String::from_utf8(enable_buf).unwrap(), VT_ENABLE_MOUSE_ANY);
        assert!(VT_ENABLE_MOUSE_ANY.contains("\x1b[?1003h"));

        let mut disable_buf = Vec::new();
        write_vt_mouse_disable(&mut disable_buf).unwrap();
        assert_eq!(String::from_utf8(disable_buf).unwrap(), VT_DISABLE_MOUSE);
        assert!(VT_DISABLE_MOUSE.contains("\x1b[?1003l"));
    }

    #[test]
    fn event_invalidates_hitmap_for_clicks_scrolls_and_resizes() {
        let click = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        let wheel = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        let moved = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(event_invalidates_hitmap(&click));
        assert!(event_invalidates_hitmap(&wheel));
        assert!(event_invalidates_hitmap(&CrosstermEvent::Resize(100, 30)));
        assert!(!event_invalidates_hitmap(&moved));
        assert!(!event_invalidates_hitmap(&CrosstermEvent::Key(press(
            KeyCode::Char('a'),
            KeyModifiers::NONE
        ))));
    }

    #[tokio::test]
    async fn event_reader_channel_try_recv_is_non_blocking_and_wakes_immediately() {
        let (tx, mut rx) = mpsc::unbounded_channel::<CrosstermEvent>();

        // Empty queue returns immediately without blocking.
        let t0 = Instant::now();
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(t0.elapsed() < Duration::from_millis(5));

        // Async recv wakes immediately on single keystroke without waiting for any tick.
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = tx_bg.send(CrosstermEvent::Key(press(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            )));
        });
        let t1 = Instant::now();
        let ev = tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .expect("recv must wake immediately");
        assert!(matches!(
            ev,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('a'),
                ..
            }))
        ));
        assert!(t1.elapsed() < Duration::from_millis(80));

        // Subsequent try_recv does not poison future async recv wakers.
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let _ = tx.send(CrosstermEvent::Key(press(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        )));
        let ev2 = tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .expect("second recv must wake immediately after try_recv");
        assert!(matches!(
            ev2,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('b'),
                ..
            }))
        ));

        // Dropping all senders reports clean EOF.
        drop(tx);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn next_ui_deadline_returns_none_when_idle_and_earliest_when_active() {
        let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
        let now = Instant::now();

        // Completely idle: no spinner, no running task, no toasts -> None (0 wakeups/sec).
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Syncing active -> 120ms spinner deadline.
        app.syncing = true;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );
        app.syncing = false;

        // Poll retrying active -> 120ms spinner deadline.
        ui.poll_retrying = true;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );
        ui.poll_retrying = false;

        // Running background task -> 120ms spinner deadline.
        ui.tasks.begin("Loading history");
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );
        ui.tasks.finish("Loading history", None);
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Toast active while otherwise idle -> exact toast expiry deadline.
        let toast_expiry = now + Duration::from_secs(4);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Saved".to_string(),
            kind: crate::ui::toast::ToastKind::Success,
            created: now,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(toast_expiry));

        // Both spinner (120ms) and toast (4s) active -> earliest deadline (spinner).
        app.syncing = true;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );

        // Toast expiring sooner than 120ms wins over spinner.
        let soon_expiry = now + Duration::from_millis(40);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Urgent".to_string(),
            kind: crate::ui::toast::ToastKind::Info,
            created: now,
            ttl: Duration::from_millis(40),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(soon_expiry));

        // Leader popup expiry is wired into `next_ui_deadline` (0% idle CPU when cleared).
        app.syncing = false;
        ui.toasts.clear();
        assert_eq!(next_ui_deadline(&app, &ui, now), None);
        ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new('g', now));
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + WHICH_KEY_TIMEOUT)
        );
        ui.leader = None;
        assert_eq!(next_ui_deadline(&app, &ui, now), None);
        app.sync_ctrl.request(SyncCommand::Shutdown);
    }

    #[tokio::test]
    async fn layout_snapshot_is_copy_and_tracks_active_conv_epoch() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<LayoutSnapshot>();

        let (mut app, mut ui) = crate::ui::app::tests::make_test_app();
        let snap1 = LayoutSnapshot::capture(&app, &ui);
        let snap1_copy = snap1;
        assert_eq!(snap1, snap1_copy);

        app.set_active_conv_key(Some("chat:alpha".to_string()));
        let snap2 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap1, snap2);
        assert_eq!(snap2.active_conv_epoch, snap1.active_conv_epoch + 1);

        // Setting the exact same key does not spuriously bump the epoch.
        app.set_active_conv_key(Some("chat:alpha".to_string()));
        assert_eq!(LayoutSnapshot::capture(&app, &ui), snap2);

        app.set_active_conv_key(Some("chat:beta".to_string()));
        let snap3 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap2, snap3);

        // Toggling zoom or opening a leader popup forces immediate hitmap refresh.
        ui.zoomed_pane = Some(ui::app::Focus::Chat);
        let snap4 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap3, snap4);

        ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new(
            'g',
            Instant::now(),
        ));
        let snap5 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap4, snap5);
        app.sync_ctrl.request(SyncCommand::Shutdown);
    }
}
