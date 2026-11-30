//! Local file path + caption input overlay (`Ctrl+O` or `[Send File]`) backed by
//! `bitefoundry-tui-chrome::modals::path_input`.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use bitefoundry_tui_chrome::{
    expand_path_against, expand_path_with_home as chrome_expand_path, render_path_input_modal,
    PathInputOutcome, PathInputState as ChromePathInputState,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{HitMap, HitTarget},
    overlays::OverlayOutcome,
};

pub fn expand_path_with_home(input: &str, home: &Path) -> PathBuf {
    expand_path_against(input, home)
}

pub fn expand_path(input: &str) -> PathBuf {
    chrome_expand_path(input)
}

#[derive(Debug, Clone)]
pub struct PathInputState {
    inner: ChromePathInputState,
}

impl Default for PathInputState {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for PathInputState {
    type Target = ChromePathInputState;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for PathInputState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl PathInputState {
    pub fn new() -> Self {
        Self {
            inner: ChromePathInputState::new("Send File · Tab Field · Enter Send · Esc Cancel")
                .with_hint(
                    "Uploads to OneDrive/SharePoint and sends to active chat/channel/thread",
                ),
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        let outcome = match action {
            Action::Input(ch) => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE)),
            Action::Paste(text) => {
                self.inner.handle_paste(text);
                PathInputOutcome::Handled
            }
            Action::Backspace => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
            Action::MoveDown | Action::Tab => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            Action::MoveUp | Action::PrevFocus => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)),
            Action::Activate => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::CloseOverlay => PathInputOutcome::Closed,
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            _ => PathInputOutcome::Handled,
        };
        match outcome {
            PathInputOutcome::Submitted { path, caption } => {
                OverlayOutcome::CloseAndDispatch(Action::SendAttachmentPath {
                    path: path.to_string_lossy().into_owned(),
                    caption,
                })
            }
            PathInputOutcome::Closed => OverlayOutcome::Close,
            PathInputOutcome::Handled => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect = render_path_input_modal(frame.buffer_mut(), area, &self.inner, &ui.theme.styles);
        if !rect.is_empty() {
            hitmap.add(rect, HitTarget::OverlayBody);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_leading_tilde() {
        let home = PathBuf::from("/home/user");
        assert_eq!(expand_path_with_home("~", &home), home);
        assert_eq!(
            expand_path_with_home("~/a/b.png", &home),
            home.join("a/b.png")
        );
        assert_eq!(
            expand_path_with_home(r"~\a\b.png", &home),
            home.join(r"a\b.png")
        );
        assert_eq!(
            expand_path_with_home(" x/~/y ", &home),
            PathBuf::from("x/~/y")
        );
    }

    #[test]
    fn empty_or_missing_path_shows_error() {
        let mut state = PathInputState::new();
        assert!(matches!(
            state.handle(&Action::Activate),
            OverlayOutcome::Handled
        ));
        assert!(state.error.is_some());
    }
}
