//! Conversation header bar (title, kind badge, presence dot, action buttons).

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::{ConversationKind, ConversationSummary},
    ui::{
        app::{AppState, Focus, UiState},
        hitmap::{ButtonId, HitMap, HitTarget},
        theme::Theme,
    },
};

use super::rich_text::truncate;

pub(super) fn draw_header(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let theme = &ui.theme;
    let header_rect = Rect::new(area.x, area.y, area.width, 1);
    let header_bg = if theme.no_color {
        Color::Reset
    } else {
        theme.bar_surface_bg()
    };
    let header_style = Style::default().bg(header_bg);
    let tonal = theme.supports_tonal_surfaces() && !ui.icons.is_ascii();

    let zoomed = ui.zoomed_pane == Some(Focus::Chat);
    let mut buttons: Vec<(&str, ButtonId)> = Vec::with_capacity(9);
    if zoomed {
        buttons.push((
            if tonal { " z Unzoom " } else { "[z] Unzoom" },
            ButtonId::ZoomToggle,
        ));
    }
    if let Some(conv) = app.active_conversation().filter(|c| !c.target.is_channel()) {
        buttons.push((
            if conv.unread_count > 0 {
                if tonal {
                    " m Read "
                } else {
                    "[m Read]"
                }
            } else if tonal {
                " m Unread "
            } else {
                "[m Unread]"
            },
            ButtonId::ToggleRead,
        ));
    }
    if tonal {
        buttons.extend_from_slice(&[
            (" Search ", ButtonId::Search),
            (" File ", ButtonId::SendFile),
            (" Attach ", ButtonId::Attachments),
            (" Img ", ButtonId::ImagePreview),
            (" H: HTML ", ButtonId::HtmlPreview),
            (" Info ", ButtonId::RoomInfo),
            (" Refresh ", ButtonId::Refresh),
            (" Settings ", ButtonId::Settings),
        ]);
    } else {
        buttons.extend_from_slice(&[
            ("[Search]", ButtonId::Search),
            ("[File]", ButtonId::SendFile),
            ("[Attach]", ButtonId::Attachments),
            ("[Img]", ButtonId::ImagePreview),
            ("[H: HTML]", ButtonId::HtmlPreview),
            ("[Info]", ButtonId::RoomInfo),
            ("[Refresh]", ButtonId::Refresh),
            ("[Settings]", ButtonId::Settings),
        ]);
    }

    let min_title_w = 16u16;
    let mut visible_buttons = Vec::new();
    let mut used_btn_w = 0u16;
    for &(label, id) in &buttons {
        let w = UnicodeWidthStr::width(label) as u16 + 1;
        if area.width >= min_title_w + used_btn_w + w {
            visible_buttons.push((label, id, w));
            used_btn_w += w;
        }
    }

    let (prefix_kind, title_text, presence_opt) =
        header_parts(app.active_conversation(), app, theme, &ui.icons);
    let title_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(if ui.focus == Focus::Chat {
                theme.accent
            } else {
                theme.fg_primary
            })
            .bg(header_bg)
            .add_modifier(Modifier::BOLD)
    };
    let muted_hdr = if theme.no_color {
        theme.muted_style()
    } else {
        Style::default().fg(theme.fg_muted).bg(header_bg)
    };

    let mut spans = vec![Span::styled(" ", header_style)];
    let mut prefix_w = 1u16;

    if zoomed {
        let zoom_badge = format!("[{} ZOOM] ", ui.icons.zoom);
        let zw = UnicodeWidthStr::width(zoom_badge.as_str()) as u16;
        if prefix_w + zw + used_btn_w < area.width {
            let zoom_style = if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                Style::default()
                    .fg(theme.accent)
                    .bg(header_bg)
                    .add_modifier(Modifier::BOLD)
            };
            prefix_w += zw;
            spans.push(Span::styled(zoom_badge, zoom_style));
        }
    }

    if let Some((dot, color)) = presence_opt {
        let badge = format!("{dot} ");
        let bw = UnicodeWidthStr::width(badge.as_str()) as u16;
        prefix_w += bw;
        spans.push(Span::styled(
            badge,
            if theme.no_color {
                Style::default()
            } else {
                Style::default().fg(color).bg(header_bg)
            },
        ));
    } else if let Some(kind_prefix) = prefix_kind {
        let kw = UnicodeWidthStr::width(kind_prefix) as u16;
        prefix_w += kw;
        spans.push(Span::styled(
            kind_prefix,
            if theme.no_color {
                Style::default()
            } else {
                Style::default().fg(theme.accent).bg(header_bg)
            },
        ));
    }

    let member_label = if app.active_conv_key.is_some() && !app.members.is_empty() {
        Some(format!(" · {} members", app.members.len()))
    } else {
        None
    };

    let title_budget = area.width.saturating_sub(used_btn_w + prefix_w + 1).max(1) as usize;
    let truncated_title = truncate(&title_text, title_budget);
    prefix_w += UnicodeWidthStr::width(truncated_title.as_str()) as u16;
    spans.push(Span::styled(truncated_title, title_style));

    if let Some(m_label) = member_label {
        let m_w = UnicodeWidthStr::width(m_label.as_str()) as u16;
        if prefix_w + m_w + used_btn_w < area.width {
            prefix_w += m_w;
            spans.push(Span::styled(m_label, muted_hdr));
        }
    }

    if !visible_buttons.is_empty() {
        let pad = area
            .width
            .saturating_sub(prefix_w)
            .saturating_sub(used_btn_w);
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad as usize), header_style));
        }
        let mut x = area.x + prefix_w + pad;
        let btn_style = if theme.no_color {
            Style::default()
        } else if tonal {
            theme.surface_pill_label_style(false)
        } else {
            Style::default().fg(theme.accent).bg(header_bg)
        };
        for (label, id, w) in visible_buttons {
            spans.push(Span::styled(label.to_string(), btn_style));
            spans.push(Span::styled(" ", header_style));
            hitmap.add_line(x, area.y, w.saturating_sub(1), HitTarget::Button(id));
            x += w;
        }
    } else if prefix_w < area.width {
        let pad = area.width.saturating_sub(prefix_w);
        spans.push(Span::styled(" ".repeat(pad as usize), header_style));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(header_style),
        header_rect,
    );
}

pub(super) fn header_parts<'a>(
    conv: Option<&'a ConversationSummary>,
    app: &'a AppState,
    theme: &Theme,
    icons: &bitefoundry_tui_chrome::IconSet,
) -> (Option<&'static str>, String, Option<(&'static str, Color)>) {
    let sep = if icons.is_ascii() { ">" } else { "›" };
    if let Some(conv) = conv {
        match conv.kind {
            ConversationKind::Channel => {
                let title = match conv.team_name.as_deref().filter(|s| !s.is_empty()) {
                    Some(team) => format!("{team} {sep} {}", conv.title),
                    None => conv.title.clone(),
                };
                (Some("# "), title, None)
            }
            ConversationKind::Group => (Some("[Group] "), conv.title.clone(), None),
            ConversationKind::Meeting => (Some("[Meeting] "), conv.title.clone(), None),
            ConversationKind::OneOnOne => {
                let avail = conv
                    .peer_user_id
                    .as_deref()
                    .and_then(|id| app.presences.get(id))
                    .map(|p| p.availability.as_str());
                (
                    None,
                    conv.title.clone(),
                    Some(theme.presence_indicator_for_icons(avail, icons)),
                )
            }
        }
    } else if let Some((team, ch)) = app.active_channel() {
        (
            Some("# "),
            format!("{} {sep} {}", team.display_name, ch.display_name),
            None,
        )
    } else {
        (None, "Select a conversation".to_string(), None)
    }
}
