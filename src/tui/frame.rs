//! Terminal session initialization, pixel-layer reconciliation, and frame drawing
//! backed by `bitefoundry-tui-chrome` and `bitefoundry-media`.

use std::borrow::Cow;
use std::io::{self, BufWriter, Stdout};

use anyhow::Result;
use bitefoundry_media::pixel_layer::{
    clamp_pixel_rect_above_status, emit_pixel_payloads, erase_pixel_plan,
    flush_kitty_cleanup_if_used, parse_pixel_key, PixelLayerTracker,
};
use bitefoundry_tui_chrome::{
    is_safe_terminal_area, mark_always_update_rects, open_resilient_terminal, SafeCursorBackend,
    SyncGuard, TerminalGuard, TerminalOptions,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Position, Rect};
use ratatui::Terminal;

use crate::config::ImageProtocolPreference;
use crate::img_preview::{self, ActivePixelGraphic, TerminalGraphicsCaps};
use crate::ui::{
    self,
    app::{AppState, PendingPixelGraphic, UiState},
    overlays::Overlay,
};

pub(super) fn cleanup_kitty_on_panic() {
    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), false);
}

/// Overlay Z-order guard: pixel graphics are only permitted when `ImagePreview` or `HtmlPreview`
/// is the top-most overlay.
pub(super) fn pixel_graphics_allowed_for_overlays(overlays: &[Overlay]) -> bool {
    matches!(
        overlays.last(),
        Some(Overlay::ImagePreview(_) | Overlay::HtmlPreview(_))
    )
}

pub(super) type ResilientTerminal =
    Terminal<SafeCursorBackend<CrosstermBackend<BufWriter<Stdout>>>>;

pub(super) type TerminalSession = (TerminalGuard, ResilientTerminal, TerminalGraphicsCaps);

pub(super) fn enter_terminal_session(
    image_protocol: ImageProtocolPreference,
) -> Result<TerminalSession> {
    // Enter raw mode & alternate screen without mouse capture first so graphics & cell-px
    // probing runs cleanly before enabling `?1003h` mouse reporting.
    let guard = TerminalGuard::enter_with_options(TerminalOptions {
        mouse: false,
        bracketed_paste: cfg!(not(windows)),
        focus_change: true,
        keyboard_enhancement: true,
    })?;
    let graphics_caps = img_preview::probe_terminal_graphics_caps(image_protocol);
    guard.set_mouse_capture(true)?;

    let mut terminal = open_resilient_terminal(BufWriter::with_capacity(64 * 1024, io::stdout()))?;
    terminal.hide_cursor()?;
    terminal.clear()?;
    Ok((guard, terminal, graphics_caps))
}

pub(super) fn draw_frame(
    terminal: &mut ResilientTerminal,
    app: &mut AppState,
    ui: &mut UiState,
    pixel_tracker: &mut PixelLayerTracker,
) -> Result<()> {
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
    let mut deferred: Vec<Option<(PendingPixelGraphic, Rect)>> = Vec::new();

    if pixel_graphics_allowed_for_overlays(&ui.overlays) {
        for pg in std::mem::take(&mut ui.pending_pixel_graphics) {
            let Some(clamped_rect) =
                clamp_pixel_rect_above_status(pg.rect, ui.term_width, ui.term_height)
            else {
                continue;
            };
            let fit_w = clamped_rect.width;
            let fit_h = clamped_rect.height;
            let payload_len_opt = if let Some(ref inline_payload) = pg.payload {
                Some(inline_payload.len())
            } else {
                let parsed = parse_pixel_key(&pg.cache_key);
                app.image_cache.get(parsed.base_key).and_then(|rendered| {
                    if !rendered.protocol.is_pixel() {
                        return None;
                    }
                    if parsed.crop.is_some() || rendered.cols > fit_w || rendered.rows > fit_h {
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
                desired.push(ActivePixelGraphic::new(
                    pg.cache_key.clone(),
                    clamped_rect,
                    pg.protocol,
                    payload_len,
                ));
                deferred.push(Some((pg, clamped_rect)));
            }
        }
    }

    let plan = pixel_tracker.plan_transition(&desired, term_size);
    if plan.erase_and_redraw {
        erase_pixel_plan(terminal.backend_mut().inner_mut(), &plan, term_size)?;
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

    let committed = emit_pixel_payloads(
        terminal.backend_mut().inner_mut(),
        &desired,
        &plan,
        |idx, _| {
            let (pg, clamped_rect) = deferred.get_mut(idx)?.take()?;
            if let Some(inline_payload) = pg.payload {
                return Some(Cow::Owned(inline_payload));
            }
            let parsed = parse_pixel_key(&pg.cache_key);
            let rendered = app.image_cache.get(parsed.base_key)?;
            let fit_w = clamped_rect.width;
            let fit_h = clamped_rect.height;
            if let Some((sx, sy, vw, vh)) = parsed.crop {
                rendered
                    .viewport_pixel_payload(sx, sy, vw.min(fit_w), vh.min(fit_h))
                    .map(|(p, _, _)| Cow::Owned(p))
                    .or_else(|| {
                        if rendered.cols <= fit_w && rendered.rows <= fit_h {
                            rendered.pixel_payload.as_deref().map(Cow::Borrowed)
                        } else {
                            None
                        }
                    })
            } else if rendered.cols <= fit_w && rendered.rows <= fit_h {
                rendered.pixel_payload.as_deref().map(Cow::Borrowed)
            } else {
                rendered
                    .viewport_pixel_payload(0, 0, fit_w, fit_h)
                    .map(|(p, _, _)| Cow::Owned(p))
            }
        },
    )?;

    if plan.emit_desired {
        ui.active_pixel_graphics = committed
            .iter()
            .map(|g| (g.cache_key.clone(), g.rect, g.protocol))
            .collect();
        if let Some((cx, cy)) = cursor_pos {
            let _ = terminal.show_cursor();
            let _ = terminal.set_cursor_position((cx, cy));
        }
    } else if desired.is_empty() {
        ui.active_pixel_graphics.clear();
    }

    pixel_tracker.commit_with_plan(committed, term_size, &plan);
    sync_guard.finish()?;
    Ok(())
}
