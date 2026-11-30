//! Inline span styling, mention matching, card span styling, and styled-span wrapping.

use ratatui::{
    style::{Color, Modifier, Style},
    text::Span,
};

use crate::{
    models::{MentionInfo, RichSpan},
    ui::theme::Theme,
};

pub(in crate::ui::chat_view) fn is_mention_for_me(
    mention_text: &str,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
) -> bool {
    let bare = mention_text.trim().trim_start_matches('@').trim();
    if bare.is_empty() {
        return false;
    }
    if !my_user_id.is_empty()
        && mentions
            .iter()
            .any(|m| m.user_id == my_user_id && m.display_name.trim().eq_ignore_ascii_case(bare))
    {
        return true;
    }
    if let Some(dn) = my_display_name.map(str::trim).filter(|s| !s.is_empty()) {
        if dn.eq_ignore_ascii_case(bare) {
            return true;
        }
    }
    false
}

pub(super) fn card_rich_to_spans(
    rich: &[RichSpan],
    base_style: Style,
    card_bg: Option<Color>,
    theme: &Theme,
    show_hrefs: bool,
) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(rich.len());
    for piece in rich {
        let mut style = base_style;
        if piece.style.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if piece.style.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if piece.style.strike {
            style = style.add_modifier(Modifier::CROSSED_OUT);
        }
        if piece.style.underline {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        if piece.style.code {
            style = theme.code_style();
            if style.bg.is_none() || style.bg == Some(Color::Reset) {
                if let Some(bg) = card_bg {
                    style = style.bg(bg);
                }
            }
        }
        if piece.style.link_url.is_some() {
            style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
        }
        out.push(Span::styled(piece.text.clone(), style));
        if show_hrefs {
            if let Some(url) = piece
                .style
                .link_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                let label_trimmed = piece.text.trim();
                if !label_trimmed.eq_ignore_ascii_case(url) && !label_trimmed.contains(url) {
                    let muted = match card_bg {
                        Some(bg) => theme.muted_style().bg(bg),
                        None => theme.muted_style(),
                    };
                    out.push(Span::styled(format!(" ({url})"), muted));
                }
            }
        }
    }
    out
}

pub(super) fn span_style(
    s: &RichSpan,
    theme: &Theme,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
) -> Style {
    let mut style = Style::default();
    if s.style.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if s.style.italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if s.style.strike {
        style = style.add_modifier(Modifier::CROSSED_OUT);
    }
    if s.style.underline {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if s.style.code {
        style = theme.code_style();
    }
    if s.style.mention {
        if is_mention_for_me(&s.text, my_user_id, my_display_name, mentions) {
            style = if theme.no_color {
                style.add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                style
                    .fg(theme.fg_mention_me)
                    .bg(theme.bg_mention_me)
                    .add_modifier(Modifier::BOLD)
            };
        } else {
            style = style.fg(theme.unread).add_modifier(Modifier::BOLD);
        }
    }
    if s.style.link_url.is_some() {
        style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
    }
    style
}

pub(super) fn wrap_rich_spans(
    rich: &[RichSpan],
    width: usize,
    theme: &Theme,
    my_user_id: &str,
    my_display_name: Option<&str>,
    mentions: &[MentionInfo],
    show_hrefs: bool,
) -> Vec<Vec<Span<'static>>> {
    let limit = width.max(1);
    let mut styled: Vec<Span<'static>> = Vec::with_capacity(rich.len());
    for piece in rich {
        let style = span_style(piece, theme, my_user_id, my_display_name, mentions);
        styled.push(Span::styled(piece.text.clone(), style));

        if show_hrefs {
            if let Some(url) = piece
                .style
                .link_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                let label_trimmed = piece.text.trim();
                if !label_trimmed.eq_ignore_ascii_case(url) && !label_trimmed.contains(url) {
                    styled.push(Span::styled(format!(" ({url})"), theme.muted_style()));
                }
            }
        }
    }

    bitefoundry_html::layout::wrap_styled_spans(
        &styled,
        limit,
        bitefoundry_html::layout::WrapPrefix::empty(),
    )
    .into_iter()
    .map(|line| line.spans)
    .collect()
}
