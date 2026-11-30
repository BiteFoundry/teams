//! Overlay stack, toast notification, and which-key leader popup rendering.

use ratatui::{
    layout::Rect,
    style::Style,
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    action::{leader_title, TeamsActionScope, TEAMS_ACTIONS},
    app::{AppState, UiState},
    chrome::truncate_width,
    hitmap::{HitMap, HitTarget},
    overlays,
    toast::ToastKind,
};

pub(super) fn draw_toasts(frame: &mut Frame, area: Rect, ui: &UiState) {
    let Some(toast) = ui.toasts.current() else {
        return;
    };
    if area.width < 24 || area.height < 5 {
        return;
    }
    let width = (toast.message.width() + 4).clamp(20, (area.width / 2) as usize) as u16;
    let rect = Rect {
        x: area.right().saturating_sub(width + 2),
        y: area.bottom().saturating_sub(4),
        width,
        height: 3,
    };
    let color = match toast.level {
        ToastKind::Info => ui.theme.toast,
        ToastKind::Success => ui.theme.success,
        ToastKind::Warning => ui.theme.warning,
        ToastKind::Error => ui.theme.error,
    };
    let surface = if ui.theme.no_color {
        Style::default()
    } else {
        Style::default()
            .bg(ui.theme.bg_elevated)
            .fg(ui.theme.fg_primary)
    };
    let border_st = if ui.theme.no_color {
        Style::default()
    } else {
        Style::default().fg(color).bg(ui.theme.bg_elevated)
    };
    bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
    frame.render_widget(
        Paragraph::new(truncate_width(
            &toast.message,
            width.saturating_sub(2) as usize,
        ))
        .style(surface)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .style(surface)
                .border_style(border_st),
        ),
        rect,
    );
}

/// Docked `which-key` leader popup when awaiting follow-up chord (`g`, `y`).
pub(super) fn draw_leader_popup(frame: &mut Frame, area: Rect, ui: &UiState) {
    if !ui.overlays.is_empty() {
        return;
    }
    let Some(leader) = ui.leader else {
        return;
    };
    let scope = TeamsActionScope::from_focus(ui.focus());
    let title = leader_title(leader.leader);
    let popup_area = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(1));
    let _ = bitefoundry_tui_chrome::render_which_key_for_leader(
        frame.buffer_mut(),
        popup_area,
        &TEAMS_ACTIONS,
        leader.leader,
        scope,
        title,
        &ui.theme.styles,
    );
}

pub(super) fn draw_overlays(
    frame: &mut Frame,
    area: Rect,
    app: &mut AppState,
    ui: &mut UiState,
    hitmap: &mut HitMap,
) {
    let mut overlays = std::mem::take(&mut ui.overlays);
    let top_overlay_idx = overlays.len().checked_sub(1);
    let top_is_theme_picker = matches!(overlays.last(), Some(overlays::Overlay::ThemePicker(_)));
    if !top_is_theme_picker {
        ui.theme_picker_hover = None;
        ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
    }
    for (idx, overlay) in overlays.iter_mut().enumerate() {
        // M0-4: Isolate the topmost modal's hitmap from lower overlays and workspace panes.
        if Some(idx) == top_overlay_idx {
            hitmap.clear();
            hitmap.add(area, HitTarget::OverlayBackdrop);
        }
        match overlay {
            overlays::Overlay::ImagePreview(preview) => {
                ui.pending_pixel_graphics.clear();
                preview.draw_sync(frame, area, app, ui, hitmap);
            }
            overlays::Overlay::HtmlPreview(preview) => {
                ui.pending_pixel_graphics.clear();
                preview.draw(frame, area, ui, hitmap);
            }
            overlays::Overlay::ThemePicker(picker) => {
                ui.pending_pixel_graphics.clear();
                let tokens = ui.theme.to_tokens();
                let layout = bitefoundry_theme::draw_theme_picker_layout(
                    frame,
                    area,
                    picker,
                    &tokens,
                    ui.theme_picker_hover,
                );
                hitmap.add(layout.modal_area, HitTarget::OverlayBody);
                hitmap.add(layout.filter_area, HitTarget::ThemePickerFilter);
                for &(filtered_idx, row_rect) in &layout.row_rects {
                    hitmap.add(
                        row_rect,
                        HitTarget::OverlayItem {
                            index: filtered_idx,
                        },
                    );
                }
                ui.theme_picker_layout = layout;
            }
            other => {
                ui.pending_pixel_graphics.clear();
                other.draw(frame, area, app, ui, hitmap);
            }
        }
    }
    ui.overlays = overlays;
}
