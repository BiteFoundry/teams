//! Bottom status bar rendering (mode badge, presence, sync status, running tasks, key hints).

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, Focus, UiState},
    chrome::truncate_width,
    hitmap::{ButtonId, HitMap, HitTarget},
};

struct StatusLeftParts<'a> {
    mode_badge: &'static str,
    presence_prefix: String,
    dot_color: Color,
    avail: &'a str,
    sync_glyph: &'static str,
    sync_glyph_color: Option<Color>,
    sync_tail: String,
    task_note: String,
    left_rest: String,
}

type HintSegment<'a> = (&'a str, Option<ButtonId>);

const MOUSE_OFF_PILL: &str = "[Mouse: OFF]";

pub(super) fn draw_status_bar(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let bar_bg = ui.theme.bar_surface_bg();
    let bar_style = if ui.theme.no_color {
        Style::default()
    } else {
        Style::default().bg(bar_bg).fg(ui.theme.fg_primary)
    };
    frame.render_widget(Paragraph::new("").style(bar_style), area);

    let focus = ui.focus();
    let left = build_status_left(app, ui, focus);
    let density_hint = format!("Ctrl+D {}", ui.density.label());
    let (full_segments, compact_segments) = build_status_segments(
        focus,
        ui.zoomed_pane.is_some(),
        !ui.hover.capture_enabled,
        &density_hint,
    );

    let badge_w = left.mode_badge.width() as u16;
    let presence_prefix_w = left.presence_prefix.width() as u16;
    let full_left_w = badge_w + presence_prefix_w + left.left_rest.width() as u16;

    let seg_width =
        |segs: &[HintSegment<'_>]| -> u16 { segs.iter().map(|(s, _)| s.width() as u16).sum() };
    let full_right_w = seg_width(&full_segments);
    let compact_right_w = seg_width(&compact_segments);

    let chosen_right: &[HintSegment<'_>] = if full_left_w + 2 + full_right_w <= area.width
        || badge_w + 12 + full_right_w <= area.width
    {
        &full_segments
    } else if badge_w + 10 + compact_right_w <= area.width {
        &compact_segments
    } else {
        &[]
    };

    let right_w = seg_width(chosen_right);
    let left_budget = area
        .width
        .saturating_sub(badge_w + presence_prefix_w + right_w + 1) as usize;
    let left_trimmed = truncate_width(&left.left_rest, left_budget);
    let left_total_w = badge_w + presence_prefix_w + left_trimmed.width() as u16;
    let pad = area.width.saturating_sub(left_total_w + right_w) as usize;

    let presence_x = area.x.saturating_add(badge_w);
    let avail_vis_w = left.avail.width().min(left_budget) as u16;
    let presence_hit_w = presence_prefix_w
        .saturating_add(avail_vis_w)
        .min(area.right().saturating_sub(presence_x));
    if presence_hit_w > 0 {
        hitmap.add_line(
            presence_x,
            area.y,
            presence_hit_w,
            HitTarget::Button(ButtonId::Presence),
        );
    }

    let mut spans = build_left_spans(&left, &left_trimmed, left_budget, bar_style, ui);
    spans.push(Span::styled(" ".repeat(pad), bar_style));

    let rx = area.x.saturating_add(left_total_w + pad as u16);
    push_right_segments(&mut spans, chosen_right, rx, area, ui, hitmap);

    frame.render_widget(Paragraph::new(Line::from(spans)).style(bar_style), area);
}

fn build_status_left<'a>(app: &'a AppState, ui: &UiState, focus: Focus) -> StatusLeftParts<'a> {
    let spinner_glyph = ui.icons.spinner_frame(ui.spinner_tick as usize);
    let (sync_glyph, sync_glyph_color, sync_tail) = if app.syncing {
        (
            spinner_glyph,
            Some(ui.theme.accent),
            format!(" {}", app.sync_summary),
        )
    } else if ui.poll_retrying {
        (spinner_glyph, Some(ui.theme.warning), String::new())
    } else {
        (ui.icons.success, None, format!(" {}", app.sync_summary))
    };
    let sync_tag = format!("{sync_glyph}{sync_tail}");
    let (dot, dot_color) = ui.theme.presence_indicator_for_icons(
        app.my_presence.as_ref().map(|p| p.availability.as_str()),
        &ui.icons,
    );
    let avail = app
        .my_presence
        .as_ref()
        .map(|p| p.availability.as_str())
        .unwrap_or("Offline");

    let tonal = ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii();
    let mode_badge = if ui.zoomed_pane.is_some() && focus != Focus::Overlay {
        match (focus, tonal) {
            (Focus::Composer, true) => " COMPOSE·ZOOM ",
            (Focus::Thread, true) => " THREAD·ZOOM ",
            (_, true) => " CHAT·ZOOM ",
            (Focus::Composer, false) => " [COMPOSE·ZOOM] ",
            (Focus::Thread, false) => " [THREAD·ZOOM] ",
            (_, false) => " [CHAT·ZOOM] ",
        }
    } else {
        match (focus, tonal) {
            (Focus::Composer, true) => " COMPOSE ",
            (Focus::Chat, true) => " CHAT ",
            (Focus::Nav, true) => " NAV ",
            (Focus::Thread, true) => " THREAD ",
            (Focus::Overlay, true) => " MODAL ",
            (Focus::Composer, false) => " [COMPOSE] ",
            (Focus::Chat, false) => " [CHAT] ",
            (Focus::Nav, false) => " [NAV] ",
            (Focus::Thread, false) => " [THREAD] ",
            (Focus::Overlay, false) => " [MODAL] ",
        }
    };

    let sep = if ui.icons.is_ascii() { " | " } else { " · " };
    let task_note = ui
        .tasks
        .first_running()
        .map(|t| {
            if ui.icons.is_ascii() {
                format!("{sep}{} {}", spinner_glyph, t.display())
            } else {
                format!(" · ⏳ {}", t.display())
            }
        })
        .unwrap_or_default();

    let presence_prefix = format!("{dot} ");
    let left_rest = format!("{avail} · {sync_tag}{task_note}");

    StatusLeftParts {
        mode_badge,
        presence_prefix,
        dot_color,
        avail,
        sync_glyph,
        sync_glyph_color,
        sync_tail,
        task_note,
        left_rest,
    }
}

fn build_status_segments<'a>(
    focus: Focus,
    zoomed: bool,
    mouse_off: bool,
    density_hint: &'a str,
) -> (Vec<HintSegment<'a>>, Vec<HintSegment<'a>>) {
    let mut full_segments: Vec<HintSegment<'a>> = match focus {
        Focus::Composer => vec![
            ("Enter Send · ↑↓ Scroll · Alt+1-3 Tab · ", None),
            (density_hint, Some(ButtonId::DensityToggle)),
            (" · ", None),
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            ("Ctrl+, Settings", Some(ButtonId::Settings)),
            (" · Esc Browse ", None),
        ],
        Focus::Chat => vec![
            (
                "1-3 Tab · j/k Select · i Compose · r Reply · t Thread · + React · ",
                None,
            ),
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            (", Settings", Some(ButtonId::Settings)),
            (" · ", None),
            ("?", Some(ButtonId::Help)),
            (" ", None),
        ],
        Focus::Nav => vec![
            (
                "1-3 Tab · j/k Move · Enter Open · u Unread · p Pin · f Filter · ",
                None,
            ),
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            (", Settings", Some(ButtonId::Settings)),
            (" · ", None),
            ("?", Some(ButtonId::Help)),
            (" ", None),
        ],
        Focus::Thread => vec![
            ("j/k Select · i Reply · Alt+T Target · Esc Close · ", None),
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            (", Settings", Some(ButtonId::Settings)),
            (" · ", None),
            ("?", Some(ButtonId::Help)),
            (" ", None),
        ],
        Focus::Overlay => vec![("↑↓ Select · Enter Confirm · Esc Close ", None)],
    };

    let mut compact_segments: Vec<HintSegment<'a>> = match focus {
        Focus::Composer => vec![
            (density_hint, Some(ButtonId::DensityToggle)),
            (" · ", None),
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            ("Ctrl+, Settings", Some(ButtonId::Settings)),
            (" ", None),
        ],
        Focus::Overlay => vec![("Esc Close ", None)],
        _ => vec![
            ("Ctrl+K Jump", Some(ButtonId::CommandPalette)),
            (" · ", None),
            (", Settings", Some(ButtonId::Settings)),
            (" · ", None),
            ("?", Some(ButtonId::Help)),
            (" ", None),
        ],
    };
    // Clickable state pills lead the hints (never the plain shortcut prefix text).
    let mut pills: Vec<HintSegment<'a>> = Vec::new();
    if focus != Focus::Overlay {
        if zoomed {
            pills.extend([("[z] Unzoom", Some(ButtonId::ZoomToggle)), (" · ", None)]);
        }
        if mouse_off {
            pills.extend([
                (MOUSE_OFF_PILL, Some(ButtonId::MouseCapture)),
                (" · ", None),
            ]);
        }
    }
    full_segments.splice(0..0, pills.iter().copied());
    compact_segments.splice(0..0, pills);

    (full_segments, compact_segments)
}

fn build_left_spans(
    left: &StatusLeftParts<'_>,
    left_trimmed: &str,
    left_budget: usize,
    bar_style: Style,
    ui: &UiState,
) -> Vec<Span<'static>> {
    let badge_style = if ui.theme.no_color {
        Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else if ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii() {
        ui.theme.surface_keycap_style(false)
    } else {
        Style::default()
            .fg(ui.theme.accent)
            .bg(ui.theme.bar_surface_bg())
            .add_modifier(Modifier::BOLD)
    };
    let dot_style = if ui.theme.no_color {
        bar_style
    } else {
        bar_style.fg(left.dot_color)
    };

    let mut spans = vec![
        Span::styled(left.mode_badge, badge_style),
        Span::styled(left.presence_prefix.clone(), dot_style),
    ];
    let avail_sep = format!("{} · ", left.avail);
    let avail_sep_w = avail_sep.width();
    let glyph_w = left.sync_glyph.width();
    if let Some(glyph_color) = left.sync_glyph_color {
        if !ui.theme.no_color && left_budget >= avail_sep_w + glyph_w {
            let after_glyph = truncate_width(
                &format!("{}{}", left.sync_tail, left.task_note),
                left_budget.saturating_sub(avail_sep_w + glyph_w),
            );
            spans.push(Span::styled(avail_sep, bar_style));
            spans.push(Span::styled(left.sync_glyph, bar_style.fg(glyph_color)));
            if !after_glyph.is_empty() {
                spans.push(Span::styled(after_glyph, bar_style));
            }
        } else {
            spans.push(Span::styled(left_trimmed.to_string(), bar_style));
        }
    } else {
        spans.push(Span::styled(left_trimmed.to_string(), bar_style));
    }
    spans
}

fn push_right_segments(
    spans: &mut Vec<Span<'static>>,
    chosen_right: &[HintSegment<'_>],
    mut rx: u16,
    area: Rect,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let bar_bg = ui.theme.bar_surface_bg();
    let hint_style = if ui.theme.no_color {
        ui.theme.muted_style()
    } else {
        Style::default().fg(ui.theme.fg_secondary).bg(bar_bg)
    };
    for (seg, btn_opt) in chosen_right {
        let sw = seg.width() as u16;
        let st = if btn_opt.is_some() {
            if ui.theme.no_color {
                hint_style.add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default().fg(ui.theme.accent_soft).bg(bar_bg)
            }
        } else {
            hint_style
        };
        spans.push(Span::styled((*seg).to_string(), st));
        if let Some(btn) = btn_opt {
            if rx + sw <= area.right() {
                hitmap.add_line(rx, area.y, sw, HitTarget::Button(*btn));
            }
        }
        rx = rx.saturating_add(sw);
    }
}
