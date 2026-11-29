//! Link Extractor modal overlay (`u` in Chat / Thread).
//! Extracts HTML `<a href>`, Markdown `[label](url)`, Adaptive Card actions, and bare `http(s)://` URLs
//! from the focused message or thread (`Enter` open in browser, `y` copy URL, `Esc` close).

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame,
};

pub use crate::parser::links::{
    extract_links_from_message, extract_links_from_messages, extract_links_from_text, ExtractedLink,
};
use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{HitMap, HitTarget},
    overlays::{centered_rect, OverlayOutcome},
};

#[derive(Debug, Clone, Default)]
pub struct LinksOverlay {
    pub links: Vec<ExtractedLink>,
    pub selected: usize,
    pub source_label: String,
}

impl LinksOverlay {
    pub fn new(links: Vec<ExtractedLink>, source_label: impl Into<String>) -> Self {
        Self {
            links,
            selected: 0,
            source_label: source_label.into(),
        }
    }

    pub fn current(&self) -> Option<&ExtractedLink> {
        self.links.get(self.selected)
    }

    pub fn select(&mut self, index: usize) {
        if index < self.links.len() {
            self.selected = index;
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::MoveUp => {
                if !self.links.is_empty() {
                    let len = self.links.len();
                    self.selected = (self.selected + len - 1) % len;
                }
                OverlayOutcome::Handled
            }
            Action::MoveDown => {
                if !self.links.is_empty() {
                    self.selected = (self.selected + 1) % self.links.len();
                }
                OverlayOutcome::Handled
            }
            Action::Activate => match self.current() {
                Some(link) => OverlayOutcome::CloseAndDispatch(Action::OpenUrl(link.url.clone())),
                None => OverlayOutcome::Close,
            },
            Action::Input('y') | Action::CopyFocused | Action::CopySelectedMessage => {
                match self.current() {
                    Some(link) => OverlayOutcome::Dispatch(Action::CopyText(link.url.clone())),
                    None => OverlayOutcome::Handled,
                }
            }
            Action::Input(ch) if ch.is_ascii_digit() && *ch != '0' => {
                let idx = (*ch as u8 - b'1') as usize;
                if idx < self.links.len() {
                    self.selected = idx;
                }
                OverlayOutcome::Handled
            }
            Action::CloseOverlay
            | Action::OpenLinks
            | Action::JumpNextUnread
            | Action::Input('q')
            | Action::Input('u') => OverlayOutcome::Close,
            Action::Quit | Action::QuitConfirm => OverlayOutcome::NotHandled,
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let theme = &ui.theme;
        let rect = centered_rect(
            area,
            area.width.saturating_sub(6).min(86),
            area.height.saturating_sub(4).min(20),
        );
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
        hitmap.add(rect, HitTarget::OverlayBody);

        let title = if self.source_label.is_empty() {
            format!(
                " Links ({}) · Enter Open · y Copy · Esc Close ",
                self.links.len()
            )
        } else {
            format!(
                " Links ({}) · {} · Enter Open · y Copy · Esc Close ",
                self.links.len(),
                self.source_label
            )
        };

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .style(Style::default().bg(theme.bg_elevated).fg(theme.fg))
            .title(Line::from(Span::styled(
                crate::ui::chrome::truncate_width(&title, rect.width.saturating_sub(2) as usize),
                theme.title(true),
            )))
            .border_style(theme.border_style(true));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        if self.links.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(" No links found", theme.muted_style())),
                inner,
            );
            return;
        }

        let has_footer = inner.height >= 3;
        let list_h = if has_footer {
            inner.height.saturating_sub(2) as usize
        } else {
            inner.height as usize
        };
        let active_sel = self.selected.min(self.links.len().saturating_sub(1));
        let skip = active_sel.saturating_sub(list_h.saturating_sub(1));

        for (row, (idx, link)) in self
            .links
            .iter()
            .enumerate()
            .skip(skip)
            .take(list_h)
            .enumerate()
        {
            let y = inner.y + row as u16;
            let is_selected = idx == active_sel;
            let row_style = if is_selected {
                theme.selection()
            } else {
                Style::default()
            };
            let prefix = format!(" {}. ", idx + 1);
            let display = if !link.label.is_empty() && !link.label.eq_ignore_ascii_case(&link.url) {
                format!("{prefix}{} — {}", link.label, link.url)
            } else {
                format!("{prefix}{}", link.url)
            };
            let text = crate::ui::chrome::truncate_width(&display, inner.width as usize);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(text, row_style))),
                Rect::new(inner.x, y, inner.width, 1),
            );
            hitmap.add_line(
                inner.x,
                y,
                inner.width,
                HitTarget::OverlayItem { index: idx },
            );
        }

        if has_footer {
            if let Some(cur) = self.links.get(active_sel) {
                let footer_y = inner.y + inner.height - 1;
                let preview = format!(" URL: {}", cur.url);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        crate::ui::chrome::truncate_width(&preview, inner.width as usize),
                        theme.accent_style().add_modifier(Modifier::UNDERLINED),
                    ))),
                    Rect::new(inner.x, footer_y, inner.width, 1),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_navigation_open_copy_and_close() {
        let links = vec![
            ExtractedLink {
                label: "One".into(),
                url: "https://one.example.com".into(),
            },
            ExtractedLink {
                label: "Two".into(),
                url: "https://two.example.com".into(),
            },
        ];
        let mut overlay = LinksOverlay::new(links, "Alice");
        assert_eq!(overlay.selected, 0);

        assert_eq!(overlay.handle(&Action::MoveDown), OverlayOutcome::Handled);
        assert_eq!(overlay.selected, 1);

        assert_eq!(
            overlay.handle(&Action::Input('y')),
            OverlayOutcome::Dispatch(Action::CopyText("https://two.example.com".into()))
        );

        assert_eq!(
            overlay.handle(&Action::Activate),
            OverlayOutcome::CloseAndDispatch(Action::OpenUrl("https://two.example.com".into()))
        );

        assert_eq!(overlay.handle(&Action::CloseOverlay), OverlayOutcome::Close);
        assert_eq!(overlay.handle(&Action::Input('q')), OverlayOutcome::Close);
        assert_eq!(
            overlay.handle(&Action::QuitConfirm),
            OverlayOutcome::NotHandled
        );
    }
}
