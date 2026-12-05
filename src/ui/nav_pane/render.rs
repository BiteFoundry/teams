//! Navigation pane layout rendering: tab strip, filter strip, scrollable row list, and loading bar.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::ConversationKind,
    ui::{
        app::{AppState, UiState},
        hitmap::{ButtonId, HitMap, HitTarget},
    },
};

use super::{
    items::nav_rows_cached,
    row::{render_nav_row, truncate},
    NavRow, TAB_ACTIVITY, TAB_CHATS, TAB_TEAMS,
};

pub fn draw(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState, hitmap: &mut HitMap) {
    if area.width == 0 || area.height == 0 {
        ui.nav_area = Rect::default();
        return;
    }

    let theme = &ui.theme;
    let sidebar_style = if theme.no_color {
        Style::default()
    } else {
        Style::default()
            .bg(theme.sidebar_surface_bg())
            .fg(theme.fg_primary)
    };
    frame.render_widget(Paragraph::new("").style(sidebar_style), area);

    draw_tab_strip(frame, area, app, ui, hitmap);

    if area.height < 2 {
        ui.nav_area = Rect::default();
        return;
    }

    draw_filter_strip(frame, area, ui, hitmap);

    let show_loading = ui.active_nav_tab == TAB_CHATS && app.loading_older_chats && area.height > 3;
    let list_y = area.y.saturating_add(2);
    let list_h = area
        .height
        .saturating_sub(2 + if show_loading { 1 } else { 0 });
    let list_area = Rect::new(area.x, list_y, area.width, list_h);
    ui.nav_area = list_area;

    let rows = nav_rows_cached(app, ui);

    if list_area.width > 0 && list_area.height > 0 {
        let show_empty_pin_drop_zone = ui.active_nav_tab == TAB_CHATS
            && ui.item_drag.is_active()
            && !matches!(
                rows.first(),
                Some(NavRow::SectionHeader { label: "PINNED" })
            );

        let rows_area = if show_empty_pin_drop_zone {
            let zone_rect = Rect::new(list_area.x, list_area.y, list_area.width, 1);
            let zone_label = if ui.icons.is_ascii() {
                if list_area.width >= 32 {
                    " [PIN] PINNED (Drop here to pin)"
                } else {
                    " [PIN] PINNED (Drop to pin)"
                }
            } else if list_area.width >= 30 {
                " 📌 PINNED (Drop here to pin)"
            } else {
                " 📌 PINNED (Drop to pin)"
            };
            let zone_style = if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.bg_selected)
                    .add_modifier(Modifier::BOLD)
            };
            bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), zone_rect);
            frame.render_widget(
                Paragraph::new(truncate(zone_label, list_area.width as usize)).style(zone_style),
                zone_rect,
            );
            hitmap.add(zone_rect, HitTarget::NavPinDropZone);
            Rect::new(
                list_area.x,
                list_area.y.saturating_add(1),
                list_area.width,
                list_area.height.saturating_sub(1),
            )
        } else {
            list_area
        };

        if rows.is_empty() {
            let empty_msg = match ui.active_nav_tab {
                TAB_CHATS => {
                    if ui.nav_unread_only {
                        "No unread chats"
                    } else {
                        "No chats yet"
                    }
                }
                TAB_TEAMS => {
                    if ui.nav_unread_only {
                        "No unread channels"
                    } else {
                        "No teams joined"
                    }
                }
                TAB_ACTIVITY => "No @mentions yet",
                _ => "No items",
            };
            let empty_style = if theme.no_color {
                theme.muted_style()
            } else {
                theme.muted_style().bg(theme.bg_sidebar)
            };
            if rows_area.height > 0 {
                frame.render_widget(
                    Paragraph::new(format!(
                        " {}",
                        truncate(empty_msg, (rows_area.width as usize).saturating_sub(1))
                    ))
                    .style(empty_style),
                    rows_area,
                );
            }
        } else if rows_area.height > 0 {
            let selected = ui.nav_selected.min(rows.len().saturating_sub(1));
            let height = rows_area.height as usize;
            let offset = selection_offset(selected, height, rows.len());
            ui.nav_offset = offset;
            let width = rows_area.width as usize;

            let mut lines = Vec::with_capacity(height);
            for (idx, row) in rows.iter().enumerate().skip(offset).take(height) {
                let is_selected = idx == selected && row.is_selectable();
                let is_active = match row {
                    NavRow::Chat { conv_key, .. } | NavRow::TeamChannel { conv_key, .. } => {
                        app.active_conv_key.as_deref() == Some(conv_key.as_str())
                    }
                    _ => false,
                };
                lines.push(render_nav_row(row, width, is_selected, is_active, app, ui));
                let row_y = rows_area.y + lines.len() as u16 - 1;
                if row.is_selectable() {
                    hitmap.add_line(rows_area.x, row_y, rows_area.width, HitTarget::NavRow(idx));
                } else if matches!(row, NavRow::SectionHeader { .. }) {
                    hitmap.add_line(
                        rows_area.x,
                        row_y,
                        rows_area.width,
                        HitTarget::NavSectionHeader(idx),
                    );
                }
            }
            frame.render_widget(Paragraph::new(lines).style(sidebar_style), rows_area);
        }
    }

    if show_loading {
        let status_y = area.bottom().saturating_sub(1);
        let status_style = if theme.no_color {
            theme.muted_style()
        } else {
            theme.muted_style().bg(theme.bg_sidebar)
        };
        frame.render_widget(
            Paragraph::new(truncate(" Loading older chats…", area.width as usize))
                .style(status_style),
            Rect::new(area.x, status_y, area.width, 1),
        );
    }
}

fn draw_tab_strip(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let theme = &ui.theme;
    let header_bg = if theme.no_color {
        Style::default()
    } else {
        Style::default().bg(theme.bg_header).fg(theme.fg_secondary)
    };
    let row_rect = Rect::new(area.x, area.y, area.width, 1);
    frame.render_widget(Paragraph::new("").style(header_bg), row_rect);

    let unread_chats: i32 = app
        .conversations
        .iter()
        .filter(|c| c.kind != ConversationKind::Channel)
        .map(|c| c.unread_count.max(0))
        .sum();
    let unread_chans: i32 = app
        .conversations
        .iter()
        .filter(|c| c.kind == ConversationKind::Channel)
        .map(|c| c.unread_count.max(0))
        .sum();
    let mentions = app.activity_mentions.len();

    let labels = [
        if unread_chats > 0 {
            format!(" 1 Chats ({unread_chats}) ")
        } else {
            " 1 Chats ".to_string()
        },
        if unread_chans > 0 {
            format!(" 2 Teams ({unread_chans}) ")
        } else {
            " 2 Teams ".to_string()
        },
        if mentions > 0 {
            format!(" 3 Act ({mentions}) ")
        } else {
            " 3 Act ".to_string()
        },
    ];

    let mut x = area.x;
    for (idx, label) in labels.iter().enumerate() {
        let avail = area.right().saturating_sub(x) as usize;
        if avail == 0 {
            break;
        }
        let clipped = truncate(label, avail);
        let w = UnicodeWidthStr::width(clipped.as_str()) as u16;
        if w == 0 {
            break;
        }
        let active = ui.active_nav_tab == idx;
        let style = if active {
            if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.bg_header)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            }
        } else {
            header_bg
        };
        frame.render_widget(
            Paragraph::new(Span::styled(clipped, style)),
            Rect::new(x, area.y, w, 1),
        );
        hitmap.add_line(x, area.y, w, HitTarget::NavTab(idx));
        x = x.saturating_add(w);
    }
}

fn draw_filter_strip(frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
    let theme = &ui.theme;
    let y = area.y.saturating_add(1);
    let row_bg = if theme.no_color {
        Style::default()
    } else {
        Style::default().bg(theme.bg_sidebar)
    };
    frame.render_widget(
        Paragraph::new("").style(row_bg),
        Rect::new(area.x, y, area.width, 1),
    );

    let filter_label = if ui.nav_unread_only {
        "[Unread]"
    } else {
        "[All]"
    };
    let new_label = "[+New]";
    let filter_w = UnicodeWidthStr::width(filter_label) as u16;
    let new_w = UnicodeWidthStr::width(new_label) as u16;
    let right_w = filter_w + 1 + new_w;

    let left_budget = area.width.saturating_sub(right_w + 1) as usize;
    let jump_label = if left_budget >= 14 {
        " Ctrl+K Jump… "
    } else if left_budget >= 8 {
        " Ctrl+K "
    } else {
        ""
    };

    if !jump_label.is_empty() {
        let jw = UnicodeWidthStr::width(jump_label) as u16;
        let jump_style = if theme.no_color {
            theme.muted_style()
        } else {
            Style::default().fg(theme.fg_muted).bg(theme.bg_sidebar)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(jump_label, jump_style)),
            Rect::new(area.x, y, jw, 1),
        );
        hitmap.add_line(area.x, y, jw, HitTarget::Button(ButtonId::CommandPalette));
    }

    if area.width >= right_w {
        let filter_x = area.right().saturating_sub(right_w);
        let new_x = area.right().saturating_sub(new_w);

        let filter_style = if ui.nav_unread_only {
            if theme.no_color {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.bg_selected)
                    .add_modifier(Modifier::BOLD)
            }
        } else if theme.no_color {
            theme.muted_style()
        } else {
            Style::default().fg(theme.fg_muted).bg(theme.bg_sidebar)
        };

        let new_style = if theme.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_sidebar)
                .add_modifier(Modifier::BOLD)
        };

        frame.render_widget(
            Paragraph::new(Span::styled(filter_label, filter_style)),
            Rect::new(filter_x, y, filter_w, 1),
        );
        hitmap.add_line(
            filter_x,
            y,
            filter_w,
            HitTarget::Button(ButtonId::FilterToggle),
        );

        frame.render_widget(
            Paragraph::new(Span::styled(new_label, new_style)),
            Rect::new(new_x, y, new_w, 1),
        );
        hitmap.add_line(new_x, y, new_w, HitTarget::Button(ButtonId::NewChat));
    }
}

pub fn selection_offset(selected: usize, height: usize, total: usize) -> usize {
    bitefoundry_tui_chrome::selection_offset(selected, total, height, 0)
}
