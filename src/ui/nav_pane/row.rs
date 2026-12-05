//! Individual navigation row styling, truncation, and padding helpers.

use std::borrow::Cow;

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    models::ConversationKind,
    ui::app::{AppState, UiState},
};

use super::{ChannelMembership, NavRow};

pub(super) const MARKER_WIDTH: usize = 2;

const SPACES: &str = "                                                                                                                                ";

#[inline]
pub(super) fn spaces_cow(n: usize) -> Cow<'static, str> {
    if n <= SPACES.len() {
        Cow::Borrowed(&SPACES[..n])
    } else {
        Cow::Owned(" ".repeat(n))
    }
}

struct RowRenderCtx<'a> {
    width: usize,
    selected: bool,
    marker: &'static str,
    marker_style: Style,
    base_style: Style,
    app: &'a AppState,
    ui: &'a UiState,
}

pub(super) fn render_nav_row(
    row: &NavRow,
    width: usize,
    selected: bool,
    active: bool,
    app: &AppState,
    ui: &UiState,
) -> Line<'static> {
    let theme = &ui.theme;
    let sidebar_bg = if theme.no_color {
        Style::default()
    } else {
        Style::default()
            .bg(theme.sidebar_surface_bg())
            .fg(theme.fg_primary)
    };

    if let NavRow::SectionHeader { label } = row {
        return render_section_header(label, width, sidebar_bg, ui);
    }

    let marker: &'static str = if ui.icons.is_ascii() {
        if selected {
            "| "
        } else if active {
            "* "
        } else {
            "  "
        }
    } else if selected {
        "▎ "
    } else if active {
        "• "
    } else {
        "  "
    };

    let base_style = if selected {
        theme.nav_selection()
    } else if active {
        if theme.no_color {
            theme.accent_style().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_sidebar)
                .add_modifier(Modifier::BOLD)
        }
    } else {
        sidebar_bg
    };

    let marker_style = if selected {
        if theme.no_color || theme.ansi16_only {
            base_style
        } else {
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_selected)
                .add_modifier(Modifier::BOLD)
        }
    } else if active {
        base_style
    } else {
        sidebar_bg
    };

    let ctx = RowRenderCtx {
        width,
        selected,
        marker,
        marker_style,
        base_style,
        app,
        ui,
    };

    match row {
        NavRow::SectionHeader { .. } => Line::default(),
        NavRow::Chat {
            title,
            kind,
            peer_user_id,
            unread,
            ..
        } => render_chat_row(title, *kind, peer_user_id.as_deref(), *unread, &ctx),
        NavRow::TeamHeader {
            display_name,
            collapsed,
            channel_count,
            unread,
            ..
        } => render_team_header_row(display_name, *collapsed, *channel_count, *unread, &ctx),
        NavRow::TeamChannel {
            display_name,
            membership,
            unread,
            ..
        } => render_team_channel_row(display_name, *membership, *unread, &ctx),
        NavRow::ActivityMention {
            author_name,
            preview,
            ..
        } => render_activity_mention_row(author_name, preview, &ctx),
    }
}

fn render_section_header(
    label: &'static str,
    width: usize,
    sidebar_bg: Style,
    ui: &UiState,
) -> Line<'static> {
    let theme = &ui.theme;
    let hdr_text = truncate(label, width.saturating_sub(2));
    let pad = width.saturating_sub(2 + UnicodeWidthStr::width(hdr_text.as_str()));
    let hdr_style = if theme.no_color {
        theme.muted_style().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.fg_muted)
            .bg(theme.bg_sidebar)
            .add_modifier(Modifier::BOLD)
    };
    let mut spans = vec![
        Span::styled("  ", sidebar_bg),
        Span::styled(hdr_text, hdr_style),
    ];
    if pad > 0 {
        spans.push(Span::styled(spaces_cow(pad), sidebar_bg));
    }
    Line::from(spans)
}

fn unread_badge_style(ctx: &RowRenderCtx<'_>) -> Style {
    let theme = &ctx.ui.theme;
    if ctx.selected {
        ctx.base_style
    } else if theme.no_color {
        Style::default()
            .fg(theme.unread)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.unread)
            .bg(theme.bg_sidebar)
            .add_modifier(Modifier::BOLD)
    }
}

fn render_chat_row(
    title: &str,
    kind: ConversationKind,
    peer_user_id: Option<&str>,
    unread: i32,
    ctx: &RowRenderCtx<'_>,
) -> Line<'static> {
    let theme = &ctx.ui.theme;
    let (prefix_glyph, glyph_color): (Cow<'static, str>, Color) = match kind {
        ConversationKind::OneOnOne => {
            let avail = peer_user_id
                .and_then(|id| ctx.app.presences.get(id))
                .map(|p| p.availability.as_str());
            let (dot, color) = theme.presence_indicator_for_icons(avail, &ctx.ui.icons);
            (Cow::Owned(format!("{dot} ")), color)
        }
        ConversationKind::Group => (Cow::Borrowed("[Group] "), theme.accent),
        ConversationKind::Meeting => (Cow::Borrowed("[Meeting] "), theme.reply),
        ConversationKind::Channel => (Cow::Borrowed("# "), theme.accent),
    };
    let badge = if unread > 0 {
        format!(" ({unread})")
    } else {
        String::new()
    };
    let used_fixed = MARKER_WIDTH + UnicodeWidthStr::width(prefix_glyph.as_ref()) + badge.len();
    let name_w = ctx.width.saturating_sub(used_fixed).max(4);
    let (name, name_used) = truncate_with_width(title, name_w);
    let pad = ctx.width.saturating_sub(used_fixed + name_used);

    let glyph_style = if ctx.selected {
        ctx.base_style
    } else if theme.no_color {
        Style::default().fg(glyph_color)
    } else {
        Style::default().fg(glyph_color).bg(theme.bg_sidebar)
    };
    let name_style = if !ctx.selected && unread > 0 {
        ctx.base_style.add_modifier(Modifier::BOLD)
    } else {
        ctx.base_style
    };
    let mut spans = Vec::with_capacity(5);
    spans.push(Span::styled(ctx.marker, ctx.marker_style));
    spans.push(Span::styled(prefix_glyph, glyph_style));
    spans.push(Span::styled(name, name_style));
    if pad > 0 {
        spans.push(Span::styled(spaces_cow(pad), ctx.base_style));
    }
    if !badge.is_empty() {
        spans.push(Span::styled(badge, unread_badge_style(ctx)));
    }
    Line::from(spans)
}

fn render_team_header_row(
    display_name: &str,
    collapsed: bool,
    channel_count: usize,
    unread: i32,
    ctx: &RowRenderCtx<'_>,
) -> Line<'static> {
    let theme = &ctx.ui.theme;
    let chevron = if collapsed {
        ctx.ui.icons.chevron_right
    } else {
        ctx.ui.icons.chevron_down
    };
    let arrow = format!("{chevron} ");
    let suffix = if unread > 0 {
        format!(" ({unread})")
    } else {
        format!(" ({channel_count})")
    };
    let fixed = MARKER_WIDTH + UnicodeWidthStr::width(arrow.as_str()) + suffix.len();
    let (name, name_used) =
        truncate_with_width(display_name, ctx.width.saturating_sub(fixed).max(4));
    let pad = ctx.width.saturating_sub(fixed + name_used);
    let style = if ctx.selected {
        ctx.base_style
    } else if theme.no_color {
        theme.accent_style().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.accent)
            .bg(theme.bg_sidebar)
            .add_modifier(Modifier::BOLD)
    };
    let suffix_style = if ctx.selected {
        ctx.base_style
    } else if unread > 0 {
        unread_badge_style(ctx)
    } else if theme.no_color {
        theme.muted_style()
    } else {
        theme.muted_style().bg(theme.bg_sidebar)
    };
    let mut spans = vec![
        Span::styled(ctx.marker, ctx.marker_style),
        Span::styled(arrow, style),
        Span::styled(name, style),
    ];
    if pad > 0 {
        spans.push(Span::styled(spaces_cow(pad), ctx.base_style));
    }
    spans.push(Span::styled(suffix, suffix_style));
    Line::from(spans)
}

fn render_team_channel_row(
    display_name: &str,
    membership: ChannelMembership,
    unread: i32,
    ctx: &RowRenderCtx<'_>,
) -> Line<'static> {
    let theme = &ctx.ui.theme;
    let icon: Cow<'static, str> = if ctx.ui.icons.is_ascii() {
        match membership {
            ChannelMembership::Standard => Cow::Borrowed("  # "),
            ChannelMembership::Private => Cow::Owned(format!("  {} ", ctx.ui.icons.lock)),
            ChannelMembership::Shared => Cow::Borrowed("  <> "),
        }
    } else {
        Cow::Borrowed(membership.icon())
    };
    let icon_w = UnicodeWidthStr::width(icon.as_ref());
    let badge = if unread > 0 {
        format!(" ({unread})")
    } else {
        String::new()
    };
    let fixed = MARKER_WIDTH + icon_w + badge.len();
    let (name, name_used) =
        truncate_with_width(display_name, ctx.width.saturating_sub(fixed).max(4));
    let pad = ctx.width.saturating_sub(fixed + name_used);
    let name_style = if !ctx.selected && unread > 0 {
        ctx.base_style.add_modifier(Modifier::BOLD)
    } else {
        ctx.base_style
    };
    let icon_style = if ctx.selected {
        ctx.base_style
    } else if theme.no_color {
        theme.muted_style()
    } else {
        theme.muted_style().bg(theme.bg_sidebar)
    };
    let mut spans = Vec::with_capacity(5);
    spans.push(Span::styled(ctx.marker, ctx.marker_style));
    spans.push(Span::styled(icon, icon_style));
    spans.push(Span::styled(name, name_style));
    if pad > 0 {
        spans.push(Span::styled(spaces_cow(pad), ctx.base_style));
    }
    if !badge.is_empty() {
        spans.push(Span::styled(badge, unread_badge_style(ctx)));
    }
    Line::from(spans)
}

fn render_activity_mention_row(
    author_name: &str,
    preview: &str,
    ctx: &RowRenderCtx<'_>,
) -> Line<'static> {
    let label = format!("@{author_name}: {preview}");
    let (body, body_used) = truncate_with_width(&label, ctx.width.saturating_sub(MARKER_WIDTH));
    let pad = ctx.width.saturating_sub(MARKER_WIDTH + body_used);
    let mut spans = vec![
        Span::styled(ctx.marker, ctx.marker_style),
        Span::styled(body, ctx.base_style),
    ];
    if pad > 0 {
        spans.push(Span::styled(spaces_cow(pad), ctx.base_style));
    }
    Line::from(spans)
}

pub(super) fn truncate_with_width(text: &str, width: usize) -> (String, usize) {
    if width == 0 {
        return (String::new(), 0);
    }
    if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        if text.len() <= width {
            return (text.to_string(), text.len());
        }
        return (text[..width].to_string(), width);
    }
    let mut out = String::with_capacity(text.len().min(width.saturating_mul(3)));
    let mut used = 0usize;
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    (out, used)
}

pub(super) fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.is_ascii() {
        if text.len() <= width {
            return text.to_string();
        }
        if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            return text[..width].to_string();
        }
    }
    truncate_with_width(text, width).0
}
