//! Frame rendering orchestration, pane dividers, hover scrollbars, and compact top bar.

use bitefoundry_tui_mouse::{divider_hit_rect, render_drag_drop_overlay, ScrollbarGeom};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, Focus, NarrowPane, UiState},
    chat_view,
    chrome::truncate_width,
    composer,
    hitmap::{ButtonId, DividerId, HitMap, HitTarget, ScrollId},
    nav_pane, thread_view,
};

use super::{
    layout::{compute_layout_with_zoom, LayoutMode, LayoutPlan},
    overlays::{draw_leader_popup, draw_overlays, draw_toasts},
    status_bar::draw_status_bar,
};

/// Renders one complete frame, rebuilding `ui.hitmap` cleanly from scratch.
/// Returns the composer terminal cursor position `(x, y)` if focused.
pub fn draw(frame: &mut Frame, app: &mut AppState, ui: &mut UiState) -> Option<(u16, u16)> {
    ui.pending_pixel_graphics.clear();
    let area = frame.area();
    ui.term_width = area.width;
    ui.term_height = area.height;
    ui.hitmap.clear();
    ui.nav_area = Rect::default();
    ui.chat_scroll.area = Rect::default();
    ui.thread_scroll.area = Rect::default();
    ui.thread_composer_area = Rect::default();
    if area.width == 0 || area.height == 0 {
        return None;
    }

    let row_count = nav_pane::nav_row_count(app, ui);
    if row_count == 0 {
        ui.nav_selected = 0;
    } else if ui.nav_selected >= row_count {
        ui.nav_selected = row_count - 1;
    }

    let thread_open = ui.thread_drawer_open && app.active_thread.is_some();
    let effective_zoom = ui.zoomed_pane.map(|z| {
        if z == Focus::Thread && !thread_open {
            Focus::Chat
        } else {
            z
        }
    });
    let show_subject = ui.show_subject
        && app.active_target.as_ref().is_some_and(|t| t.is_channel())
        && !(thread_open && ui.composer_target_thread);
    let comp_h = ui.composer.desired_height(show_subject, ui.inline_images);
    let plan = compute_layout_with_zoom(
        area,
        ui.show_nav_rail,
        thread_open,
        ui.auto_thread_pane,
        ui.narrow_pane,
        comp_h,
        true,
        false,
        ui.nav_width_override,
        ui.thread_width_override,
        effective_zoom,
    );

    let mut hitmap = std::mem::take(&mut ui.hitmap);

    if let Some(bar_area) = plan.compact_bar {
        draw_compact_bar(frame, bar_area, app, ui, thread_open, &mut hitmap);
    }

    if let Some(nav_area) = plan.nav {
        nav_pane::draw(frame, nav_area, app, ui, &mut hitmap);
    }

    let (cursor_pos, thread_anchored_composer) =
        draw_main_panes(frame, &plan, thread_open, app, ui, &mut hitmap);

    draw_pane_dividers(
        frame,
        area,
        &plan,
        thread_anchored_composer,
        ui,
        &mut hitmap,
    );
    draw_pane_scrollbars(frame, row_count, ui, &mut hitmap);

    draw_status_bar(frame, plan.status, app, ui, &mut hitmap);
    draw_toasts(frame, area, ui);
    draw_leader_popup(frame, area, ui);
    draw_drag_drop_overlay(frame, ui);
    draw_overlays(frame, area, app, ui, &mut hitmap);

    let sel_scroll = ui
        .drag_selection
        .pane()
        .map_or(0, |p| ui.selection_scroll_offset(p));
    ui.drag_selection
        .record_and_highlight(frame.buffer_mut(), sel_scroll, Style::default());

    ui.hitmap = hitmap;
    cursor_pos
}

fn draw_drag_drop_overlay(frame: &mut Frame, ui: &UiState) {
    if !ui.item_drag.is_active() {
        return;
    }
    let theme = &ui.theme;
    let (accent_style, ghost_style, invalid_style) = if theme.no_color {
        (
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED),
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED),
            Style::default().add_modifier(Modifier::DIM),
        )
    } else {
        (
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_selected)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.fg_primary)
                .bg(theme.bg_header)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.error)
                .bg(theme.bg_header)
                .add_modifier(Modifier::BOLD),
        )
    };
    render_drag_drop_overlay(
        frame.buffer_mut(),
        &ui.item_drag,
        accent_style,
        ghost_style,
        invalid_style,
    );
}

fn draw_main_panes(
    frame: &mut Frame,
    plan: &LayoutPlan,
    thread_open: bool,
    app: &mut AppState,
    ui: &mut UiState,
    hitmap: &mut HitMap,
) -> (Option<(u16, u16)>, bool) {
    let thread_anchored_rects =
        if plan.mode == Some(LayoutMode::Wide) && thread_open && ui.composer_target_thread {
            match (plan.chat, plan.composer, plan.thread) {
                (Some(chat_r), Some(comp_r), Some(thread_r)) => Some((chat_r, comp_r, thread_r)),
                _ => None,
            }
        } else {
            None
        };
    let thread_anchored_composer = thread_anchored_rects.is_some();

    let mut cursor_pos = None;
    if let Some((chat_r, comp_r, thread_r)) = thread_anchored_rects {
        let full_chat = Rect::new(
            chat_r.x,
            chat_r.y,
            chat_r.width,
            chat_r.height.saturating_add(comp_r.height),
        );
        if full_chat.height >= 2 {
            let chat_draw = Rect::new(
                full_chat.x,
                full_chat.y,
                full_chat.width,
                full_chat.height - 1,
            );
            let footer_rect = Rect::new(
                full_chat.x,
                full_chat.bottom().saturating_sub(1),
                full_chat.width,
                1,
            );
            chat_view::draw(frame, chat_draw, app, ui, hitmap);
            draw_chat_switch_footer(frame, footer_rect, app, ui, hitmap);
        } else {
            chat_view::draw(frame, full_chat, app, ui, hitmap);
        }

        let t_comp_h = comp_r.height.min(thread_r.height.saturating_sub(2)).max(1);
        if thread_r.height >= 3 {
            let thread_draw = Rect::new(
                thread_r.x,
                thread_r.y,
                thread_r.width,
                thread_r.height - t_comp_h,
            );
            let thread_comp = Rect::new(
                thread_r.x,
                thread_r.bottom().saturating_sub(t_comp_h),
                thread_r.width,
                t_comp_h,
            );
            ui.thread_composer_area = thread_comp;
            thread_view::draw(frame, thread_draw, app, ui, hitmap);
            cursor_pos = composer::draw(frame, thread_comp, app, ui, hitmap);
        } else {
            ui.thread_composer_area = Rect::default();
            thread_view::draw(frame, thread_r, app, ui, hitmap);
        }
    } else {
        ui.thread_composer_area = Rect::default();
        if let Some(chat_area) = plan.chat {
            chat_view::draw(frame, chat_area, app, ui, hitmap);
        }
        if let Some(thread_area) = plan.thread {
            thread_view::draw(frame, thread_area, app, ui, hitmap);
        }
        if let Some(comp_area) = plan.composer {
            cursor_pos = composer::draw(frame, comp_area, app, ui, hitmap);
        }
    }

    (cursor_pos, thread_anchored_composer)
}

fn draw_pane_dividers(
    frame: &mut Frame,
    area: Rect,
    plan: &LayoutPlan,
    thread_anchored_composer: bool,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    // 1-cell vertical hairline separators between adjacent panes (with 3-cell drag hit targets).
    // On tonal surfaces, hide static unfocused hairlines and reveal only on hover/drag.
    let tonal = ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii();
    if let Some(nav_r) = plan.nav {
        if let Some(right_r) = plan.chat.or(plan.thread) {
            let sep_x = nav_r.right();
            if sep_x < right_r.x && sep_x < area.right() {
                let hit = divider_hit_rect(sep_x, nav_r.y, nav_r.height, 1);
                let dragging_or_hover =
                    ui.divider_drag.active_id() == Some(DividerId::Nav) || ui.hover.is_hovered(hit);
                if !tonal || dragging_or_hover {
                    let sep_focused = match ui.focus() {
                        Focus::Nav => true,
                        Focus::Chat => plan.chat.is_some(),
                        Focus::Thread => {
                            plan.mode == Some(LayoutMode::Medium) && plan.chat.is_none()
                        }
                        Focus::Composer => !thread_anchored_composer,
                        Focus::Overlay => false,
                    };
                    let sep_active = sep_focused || dragging_or_hover;
                    let sep_style = if sep_active {
                        ui.theme.accent_style()
                    } else {
                        ui.theme.subtle_style()
                    };
                    let sep_glyph = if ui.icons.is_ascii() { "|" } else { "│" };
                    draw_vertical_hairline(
                        frame,
                        sep_x,
                        nav_r.y,
                        nav_r.height,
                        sep_style,
                        sep_glyph,
                    );
                }
                hitmap.add(hit, HitTarget::PaneDivider(DividerId::Nav));
            }
        }
    }

    if let (Some(chat_r), Some(thread_r)) = (plan.chat, plan.thread) {
        let sep_x = chat_r.right();
        if sep_x < thread_r.x && sep_x < area.right() {
            let hit = divider_hit_rect(sep_x, thread_r.y, thread_r.height, 1);
            let dragging_or_hover =
                ui.divider_drag.active_id() == Some(DividerId::Thread) || ui.hover.is_hovered(hit);
            if !tonal || dragging_or_hover {
                let sep_focused =
                    matches!(ui.focus(), Focus::Chat | Focus::Thread | Focus::Composer);
                let sep_active = sep_focused || dragging_or_hover;
                let sep_style = if sep_active {
                    ui.theme.accent_style()
                } else {
                    ui.theme.subtle_style()
                };
                let sep_glyph = if ui.icons.is_ascii() { "|" } else { "│" };
                draw_vertical_hairline(
                    frame,
                    sep_x,
                    thread_r.y,
                    thread_r.height,
                    sep_style,
                    sep_glyph,
                );
            }
            hitmap.add(hit, HitTarget::PaneDivider(DividerId::Thread));
        }
    }
}

fn draw_pane_scrollbars(frame: &mut Frame, row_count: usize, ui: &UiState, hitmap: &mut HitMap) {
    // Register clickable/draggable scrollbars after PaneDividers so a scrollable pane's
    // rightmost 1-column track always wins over an adjacent divider's left pad cell.
    if ui.nav_area.width > 1 && ui.nav_area.height > 0 && row_count > ui.nav_area.height as usize {
        let nav_h = ui.nav_area.height as usize;
        let nav_off = nav_pane::selection_offset(ui.nav_selected, nav_h, row_count);
        register_and_draw_hover_scrollbar(
            frame,
            ui.nav_area,
            row_count,
            nav_h,
            nav_off,
            ScrollId::Nav,
            ui,
            hitmap,
        );
    }
    if ui.chat_scroll.area.width > 1 && ui.chat_scroll.area.height > 0 {
        register_and_draw_hover_scrollbar(
            frame,
            ui.chat_scroll.area,
            ui.chat_scroll.total_lines,
            ui.chat_scroll.area.height as usize,
            ui.chat_scroll.offset,
            ScrollId::Chat,
            ui,
            hitmap,
        );
    }
    if ui.thread_scroll.area.width > 1 && ui.thread_scroll.area.height > 0 {
        register_and_draw_hover_scrollbar(
            frame,
            ui.thread_scroll.area,
            ui.thread_scroll.total_lines,
            ui.thread_scroll.area.height as usize,
            ui.thread_scroll.offset,
            ScrollId::Thread,
            ui,
            hitmap,
        );
    }
}

/// Registers a clickable/draggable rightmost 1-column scrollbar track in `hitmap` whenever
/// `content_len > viewport_len`, and renders a crisp scrollbar indicator on hover or active drag.
/// In non-hovered steady state, zero cells are overwritten so baseline snapshots remain unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn register_and_draw_hover_scrollbar(
    frame: &mut Frame,
    pane: Rect,
    content_len: usize,
    viewport_len: usize,
    scroll_offset: usize,
    id: ScrollId,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    if pane.width < 2 || pane.height == 0 || content_len <= viewport_len {
        return;
    }
    let track = Rect::new(pane.right().saturating_sub(1), pane.y, 1, pane.height);
    let geom = ScrollbarGeom::new(track, content_len, viewport_len, scroll_offset);
    if !geom.is_scrollable() {
        return;
    }
    hitmap.add(track, HitTarget::Scrollbar { id, geom });
    if ui.hover.is_hovered(track) || ui.scrollbar_drag.active_id() == Some(id) {
        let track_style = ui.theme.subtle_style();
        let thumb_style = ui.theme.accent_style();
        bitefoundry_tui_mouse::render_scrollbar(
            frame.buffer_mut(),
            geom,
            track_style,
            thumb_style,
            bitefoundry_tui_mouse::ScrollbarStyle::TrackAndThumb,
        );
    }
}

fn draw_vertical_hairline(
    frame: &mut Frame,
    x: u16,
    y: u16,
    height: u16,
    style: Style,
    glyph: &str,
) {
    let buf_area = frame.area();
    if height == 0 || x < buf_area.left() || x >= buf_area.right() {
        return;
    }
    let start_y = y.max(buf_area.top());
    let end_y = y.saturating_add(height).min(buf_area.bottom());
    let buf = frame.buffer_mut();
    for row_y in start_y..end_y {
        buf[(x, row_y)].set_symbol(glyph).set_style(style);
    }
}

fn draw_chat_switch_footer(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let target_name = app.active_title();
    let label = format!("─ Message {target_name} (Alt+T to switch) ");
    let mut line = truncate_width(&label, area.width as usize);
    let used = UnicodeWidthStr::width(line.as_str());
    for _ in used..(area.width as usize) {
        line.push('─');
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(line, ui.theme.subtle_style()))),
        area,
    );
    hitmap.add(area, HitTarget::Button(ButtonId::ComposerTargetToggle));
}

fn draw_compact_bar(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    thread_open: bool,
    hitmap: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let bar_bg = ui.theme.bar_surface_bg();
    let tonal = ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii();
    let header_style = if ui.theme.no_color {
        Style::default()
    } else {
        Style::default().bg(bar_bg).fg(ui.theme.fg_primary)
    };
    frame.render_widget(Paragraph::new("").style(header_style), area);

    let mut pills: Vec<(&'static str, HitTarget, bool)> = vec![
        (
            " List ",
            HitTarget::Button(ButtonId::NarrowList),
            ui.narrow_pane == NarrowPane::List,
        ),
        (
            " Chat ",
            HitTarget::Button(ButtonId::NarrowChat),
            ui.narrow_pane == NarrowPane::Chat,
        ),
    ];
    if thread_open {
        pills.push((
            " Thread ",
            HitTarget::Button(ButtonId::NarrowThread),
            ui.narrow_pane == NarrowPane::Thread,
        ));
    }
    pills.push((" ⇄ ", HitTarget::Button(ButtonId::NarrowToggle), false));
    pills.push((
        if tonal { " Jump " } else { " [Jump] " },
        HitTarget::Button(ButtonId::CommandPalette),
        false,
    ));
    pills.push((
        if tonal { " Search " } else { " [Search] " },
        HitTarget::Button(ButtonId::Search),
        false,
    ));

    let mut x = area.x;
    for (label, target, active) in pills {
        let w = label.width() as u16;
        if x.saturating_add(w) > area.right() {
            break;
        }
        let r = Rect {
            x,
            y: area.y,
            width: w,
            height: 1,
        };
        let st = if active {
            if ui.theme.no_color {
                Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                Style::default()
                    .fg(ui.theme.accent)
                    .bg(ui.theme.bg_selected)
                    .add_modifier(Modifier::BOLD)
            }
        } else {
            header_style
        };
        frame.render_widget(Paragraph::new(label).style(st), r);
        hitmap.add(r, target);
        x = x.saturating_add(w + 1);
    }

    if x + 4 < area.right() {
        let title = truncate_width(&app.active_title(), (area.right() - x) as usize);
        let title_style = if ui.theme.no_color {
            ui.theme.muted_style()
        } else {
            ui.theme.muted_style().bg(bar_bg)
        };
        frame.render_widget(
            Paragraph::new(title).style(title_style),
            Rect {
                x,
                y: area.y,
                width: area.right() - x,
                height: 1,
            },
        );
    }
}
