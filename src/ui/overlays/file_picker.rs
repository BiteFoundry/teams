//! Interactive local File Picker overlay (`Ctrl+F`) with `zoxide` quick-jump (`z`),
//! backed by `bitefoundry-tui-chrome::modals::file_picker`.

use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

pub use bitefoundry_tui_chrome::modals::file_picker::{
    parse_zoxide_output, FilePickerEntry, FilePickerMode as PickerMode, FilePickerState,
};
use bitefoundry_tui_chrome::{render_file_picker_modal, selection_offset, FilePickerOutcome};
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

#[derive(Debug, Clone)]
pub struct FilePickerOverlay {
    inner: FilePickerState,
}

impl Default for FilePickerOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for FilePickerOverlay {
    type Target = FilePickerState;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for FilePickerOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl FilePickerOverlay {
    pub fn new() -> Self {
        Self {
            inner: FilePickerState::new(),
        }
    }

    pub fn open_dir(dir: PathBuf) -> Self {
        Self {
            inner: FilePickerState::open_dir(dir),
        }
    }

    pub fn from_state(inner: FilePickerState) -> Self {
        Self { inner }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        let outcome = match action {
            Action::MoveUp => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            Action::MoveDown => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
            Action::Activate => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Backspace => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
            Action::Input(ch) => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE)),
            Action::Paste(text) => {
                self.inner.handle_paste(text);
                FilePickerOutcome::Handled
            }
            Action::CloseOverlay => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            _ => FilePickerOutcome::Handled,
        };
        match outcome {
            FilePickerOutcome::Picked(path) => OverlayOutcome::CloseAndDispatch(
                Action::AttachPickedFile(path.to_string_lossy().into_owned()),
            ),
            FilePickerOutcome::Closed => OverlayOutcome::Close,
            FilePickerOutcome::Handled => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect =
            render_file_picker_modal(frame.buffer_mut(), area, &self.inner, &ui.theme.styles);
        if rect.is_empty() {
            return;
        }
        hitmap.add(rect, HitTarget::OverlayBody);

        let inner = Rect::new(
            rect.x.saturating_add(1),
            rect.y.saturating_add(1),
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        );
        if inner.width == 0 || inner.height < 2 {
            return;
        }
        let list_y = if self.inner.mode == PickerMode::Browse && inner.height >= 3 {
            inner.y.saturating_add(2)
        } else {
            inner.y.saturating_add(1)
        };
        let has_status = self.inner.status.is_some() && inner.bottom() > list_y.saturating_add(1);
        let visible = usize::from(
            inner
                .bottom()
                .saturating_sub(u16::from(has_status))
                .saturating_sub(list_y),
        );
        if visible == 0 {
            return;
        }
        let (total, selected) = match self.inner.mode {
            PickerMode::Browse => (self.inner.filtered_entries().len(), self.inner.selected),
            PickerMode::ZoxideJump => (
                self.inner.filtered_zoxide_dirs().len(),
                self.inner.zoxide_selected,
            ),
        };
        if total == 0 {
            return;
        }
        let sel = selected.min(total - 1);
        let skip = selection_offset(sel, total, visible, 0);
        for (row, index) in (skip..total).take(visible).enumerate() {
            let y = list_y.saturating_add(row as u16);
            hitmap.add_line(inner.x, y, inner.width, HitTarget::OverlayItem { index });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn browse_filter_enter_dir_parent_and_select_file() {
        let root = tempdir().unwrap();
        let sub = root.path().join("alpha_dir");
        std::fs::create_dir(&sub).unwrap();
        let nested_file = sub.join("report.pdf");
        std::fs::write(&nested_file, b"pdf-bytes").unwrap();
        let top_file = root.path().join("notes.txt");
        std::fs::write(&top_file, b"hello").unwrap();

        let mut picker = FilePickerOverlay::open_dir(root.path().to_path_buf());
        // `..` parent entry comes first, then directories, then files.
        assert_eq!(picker.entries.len(), 3);
        assert_eq!(picker.entries[0].name, "..");
        assert!(picker.entries[1].is_dir);
        assert_eq!(picker.entries[1].name, "alpha_dir");
        assert!(!picker.entries[2].is_dir);
        assert_eq!(picker.entries[2].name, "notes.txt");

        // Move down past `..` onto `alpha_dir` and enter it
        picker.handle(&Action::MoveDown);
        assert_eq!(picker.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(picker.current_dir, sub);
        assert!(picker.entries.iter().any(|e| e.name == "report.pdf"));

        // Type-to-filter matches report.pdf; Backspace clears filter first, then goes to parent
        picker.handle(&Action::Input('r'));
        assert_eq!(picker.filter, "r");
        assert_eq!(picker.filtered_entries().len(), 1);
        // Enter on filtered file dispatches AttachPickedFile
        let outcome = picker.handle(&Action::Activate);
        assert_eq!(
            outcome,
            OverlayOutcome::CloseAndDispatch(Action::AttachPickedFile(
                nested_file.to_string_lossy().into_owned()
            ))
        );
        picker.handle(&Action::Backspace);
        assert!(picker.filter.is_empty());
        assert_eq!(picker.current_dir, sub);

        // Backspace with empty filter goes to parent directory
        picker.handle(&Action::Backspace);
        assert_eq!(picker.current_dir, root.path());
    }

    #[test]
    fn zoxide_output_parsing_and_jump_mode() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        std::fs::write(dir_b.path().join("spec.md"), b"# spec").unwrap();

        let raw = format!("{}\n\n{}\n", dir_a.path().display(), dir_b.path().display());
        let parsed = parse_zoxide_output(&raw);
        assert_eq!(parsed.len(), 2);

        let mut picker = FilePickerOverlay::open_dir(dir_a.path().to_path_buf());
        assert!(picker.enter_zoxide_mode_with(parsed));
        assert_eq!(picker.mode, PickerMode::ZoxideJump);

        picker.handle(&Action::MoveDown);
        assert_eq!(picker.zoxide_selected, 1);

        assert_eq!(picker.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(picker.mode, PickerMode::Browse);
        assert_eq!(picker.current_dir, dir_b.path());
        assert!(picker.entries.iter().any(|e| e.name == "spec.md"));
    }
}
