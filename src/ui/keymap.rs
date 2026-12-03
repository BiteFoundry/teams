//! Data-driven keymap for Microsoft Teams TUI.
//!
//! Focus-specific bindings take precedence over global bindings.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::ui::{action::Action, app::Focus, overlays::OverlayKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl Key {
    pub const fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        Self { code, modifiers }
    }
}

#[derive(Debug, Clone)]
pub struct Binding {
    pub focus: Option<Focus>,
    pub key: Key,
    pub action: Action,
}

#[derive(Debug, Clone, Default)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

impl Keymap {
    pub fn default_teams() -> Self {
        let mut map = Keymap::default();
        map.bind_overlay();
        map.bind_composer_editing();
        map.bind_composer_motion_and_clipboard();
        map.bind_nav();
        map.bind_chat_and_thread();
        map.bind_global_navigation();
        map.bind_global_overlays_and_actions();
        map
    }

    fn bind_overlay(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        // --- Overlay (highest priority) ---
        self.bind(Some(Focus::Overlay), Esc, M::NONE, Action::CloseOverlay);
        self.bind(Some(Focus::Overlay), Up, M::NONE, Action::MoveUp);
        self.bind(Some(Focus::Overlay), Down, M::NONE, Action::MoveDown);
        self.bind(Some(Focus::Overlay), Left, M::NONE, Action::CursorLeft);
        self.bind(Some(Focus::Overlay), Right, M::NONE, Action::CursorRight);
        self.bind(Some(Focus::Overlay), Tab, M::NONE, Action::Tab);
        self.bind(Some(Focus::Overlay), BackTab, M::SHIFT, Action::PrevFocus);
        self.bind(Some(Focus::Overlay), Enter, M::NONE, Action::Activate);
        self.bind(
            Some(Focus::Overlay),
            Enter,
            M::CONTROL,
            Action::OverlaySubmit,
        );
        self.bind(
            Some(Focus::Overlay),
            Char('s'),
            M::CONTROL,
            Action::OverlaySubmit,
        );
        self.bind(Some(Focus::Overlay), Enter, M::SHIFT, Action::InsertNewline);
        self.bind(Some(Focus::Overlay), Enter, M::ALT, Action::InsertNewline);
        self.bind(
            Some(Focus::Overlay),
            Char('j'),
            M::CONTROL,
            Action::InsertNewline,
        );
        self.bind(
            Some(Focus::Overlay),
            Char('v'),
            M::CONTROL,
            Action::PasteClipboard,
        );
        self.bind(Some(Focus::Overlay), Backspace, M::NONE, Action::Backspace);
        self.bind(
            Some(Focus::Overlay),
            Char('y'),
            M::CONTROL,
            Action::CopyFocused,
        );
    }

    fn bind_composer_editing(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        // --- Composer ---
        self.bind(Some(Focus::Composer), Enter, M::NONE, Action::SendMessage);
        self.bind(
            Some(Focus::Composer),
            Enter,
            M::SHIFT,
            Action::InsertNewline,
        );
        self.bind(Some(Focus::Composer), Enter, M::ALT, Action::InsertNewline);
        self.bind(
            Some(Focus::Composer),
            Char('j'),
            M::CONTROL,
            Action::InsertNewline,
        );
        self.bind(Some(Focus::Composer), Backspace, M::NONE, Action::Backspace);
        self.bind(
            Some(Focus::Composer),
            Backspace,
            M::ALT,
            Action::DeleteWordBackward,
        );
        self.bind(
            Some(Focus::Composer),
            Char('w'),
            M::CONTROL,
            Action::DeleteWordBackward,
        );
        self.bind(
            Some(Focus::Composer),
            Delete,
            M::NONE,
            Action::DeleteForward,
        );
        self.bind(Some(Focus::Composer), Tab, M::NONE, Action::Tab);
        self.bind(Some(Focus::Composer), Esc, M::NONE, Action::ComposerEscape);
        self.bind(
            Some(Focus::Composer),
            Char('s'),
            M::CONTROL,
            Action::ToggleSubject,
        );
        self.bind(Some(Focus::Composer), PageUp, M::NONE, Action::ScrollPageUp);
        self.bind(
            Some(Focus::Composer),
            PageDown,
            M::NONE,
            Action::ScrollPageDown,
        );
        self.bind(Some(Focus::Composer), Up, M::CONTROL, Action::ScrollUp);
        self.bind(Some(Focus::Composer), Down, M::CONTROL, Action::ScrollDown);
        self.bind(Some(Focus::Composer), PageUp, M::ALT, Action::ScrollUp);
        self.bind(Some(Focus::Composer), PageDown, M::ALT, Action::ScrollDown);
    }

    fn bind_composer_motion_and_clipboard(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        // Cursor movement
        self.bind(Some(Focus::Composer), Left, M::NONE, Action::CursorLeft);
        self.bind(Some(Focus::Composer), Right, M::NONE, Action::CursorRight);
        self.bind(Some(Focus::Composer), Up, M::NONE, Action::CursorUp);
        self.bind(Some(Focus::Composer), Down, M::NONE, Action::CursorDown);
        self.bind(Some(Focus::Composer), Home, M::NONE, Action::CursorHome);
        self.bind(Some(Focus::Composer), End, M::NONE, Action::CursorEnd);
        self.bind(
            Some(Focus::Composer),
            Home,
            M::CONTROL,
            Action::CursorDocStart,
        );
        self.bind(Some(Focus::Composer), End, M::CONTROL, Action::CursorDocEnd);

        // Selection
        self.bind(Some(Focus::Composer), Left, M::SHIFT, Action::SelectLeft);
        self.bind(Some(Focus::Composer), Right, M::SHIFT, Action::SelectRight);
        self.bind(Some(Focus::Composer), Up, M::SHIFT, Action::SelectUp);
        self.bind(Some(Focus::Composer), Down, M::SHIFT, Action::SelectDown);
        self.bind(Some(Focus::Composer), Home, M::SHIFT, Action::SelectHome);
        self.bind(Some(Focus::Composer), End, M::SHIFT, Action::SelectEnd);
        self.bind(
            Some(Focus::Composer),
            Home,
            M::SHIFT | M::CONTROL,
            Action::SelectDocStart,
        );
        self.bind(
            Some(Focus::Composer),
            End,
            M::SHIFT | M::CONTROL,
            Action::SelectDocEnd,
        );

        // Clipboard / undo / external editor
        self.bind(
            Some(Focus::Composer),
            Char('a'),
            M::CONTROL,
            Action::SelectAll,
        );
        self.bind(Some(Focus::Composer), Char('c'), M::CONTROL, Action::Copy);
        self.bind(
            Some(Focus::Composer),
            Char('X'),
            M::CONTROL | M::SHIFT,
            Action::ClearPendingImages,
        );
        self.bind(
            Some(Focus::Composer),
            Char('x'),
            M::CONTROL | M::SHIFT,
            Action::ClearPendingImages,
        );
        self.bind(Some(Focus::Composer), Char('x'), M::CONTROL, Action::Cut);
        self.bind(
            Some(Focus::Composer),
            Char('v'),
            M::CONTROL,
            Action::PasteClipboard,
        );
        self.bind(Some(Focus::Composer), Char('z'), M::CONTROL, Action::Undo);
        self.bind(Some(Focus::Composer), Char('y'), M::CONTROL, Action::Redo);
        self.bind(
            Some(Focus::Composer),
            Char('e'),
            M::CONTROL,
            Action::OpenExternalEditor,
        );
    }

    fn bind_nav(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        // --- Nav focus structured navigation & triage ---
        self.bind(Some(Focus::Nav), Left, M::NONE, Action::NavCollapseOrParent);
        self.bind(
            Some(Focus::Nav),
            Char('h'),
            M::NONE,
            Action::NavCollapseOrParent,
        );
        self.bind(Some(Focus::Nav), Right, M::NONE, Action::NavExpandOrOpen);
        self.bind(
            Some(Focus::Nav),
            Char(' '),
            M::NONE,
            Action::NavToggleCollapse,
        );
        self.bind(
            Some(Focus::Nav),
            Char('l'),
            M::NONE,
            Action::NavExpandOrOpen,
        );
        self.bind(
            Some(Focus::Nav),
            Char('p'),
            M::NONE,
            Action::TogglePinSelected,
        );
        self.bind(
            Some(Focus::Nav),
            Char('f'),
            M::NONE,
            Action::ToggleUnreadFilter,
        );
        // List-focus preview scroll (S2.2): scroll right-hand chat preview without leaving Nav
        self.bind(
            Some(Focus::Nav),
            Char('J'),
            M::NONE,
            Action::PreviewScrollDown,
        );
        self.bind(
            Some(Focus::Nav),
            Char('K'),
            M::NONE,
            Action::PreviewScrollUp,
        );
        self.bind(
            Some(Focus::Nav),
            Char('d'),
            M::CONTROL,
            Action::PreviewScrollHalfPageDown,
        );
        self.bind(
            Some(Focus::Nav),
            Char('u'),
            M::CONTROL,
            Action::PreviewScrollHalfPageUp,
        );
    }

    fn bind_chat_and_thread(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        // --- Chat & Thread focus message actions ---
        for focus in [Focus::Nav, Focus::Chat, Focus::Thread] {
            self.bind(
                Some(focus),
                Char(','),
                M::NONE,
                Action::OpenOverlay(OverlayKind::Settings),
            );
            self.bind(Some(focus), Char('1'), M::NONE, Action::SelectNavTab(0));
            self.bind(Some(focus), Char('2'), M::NONE, Action::SelectNavTab(1));
            self.bind(Some(focus), Char('3'), M::NONE, Action::SelectNavTab(2));
            // Single-key pane zoom (S2.1)
            self.bind(Some(focus), Char('z'), M::NONE, Action::ToggleZoom);
            self.bind(Some(focus), Char('Z'), M::NONE, Action::ToggleZoom);
            // which-key leader chords (S2.4): g (Go) and y (Yank), plus G (bottom)
            self.bind(Some(focus), Char('g'), M::NONE, Action::BeginLeader('g'));
            self.bind(Some(focus), Char('G'), M::NONE, Action::ScrollBottom);
            self.bind(Some(focus), Char('y'), M::NONE, Action::BeginLeader('y'));
        }
        for focus in [Focus::Chat, Focus::Thread] {
            self.bind(
                Some(focus),
                Delete,
                M::NONE,
                Action::RequestDeleteSelectedMessage,
            );
            self.bind(
                Some(focus),
                Char('+'),
                M::NONE,
                Action::OpenReactionsForSelected,
            );
            self.bind(
                Some(focus),
                Char('='),
                M::NONE,
                Action::OpenReactionsForSelected,
            );
            self.bind(
                Some(focus),
                Char('e'),
                M::NONE,
                Action::OpenReactionsForSelected,
            );
            self.bind(Some(focus), Char('r'), M::NONE, Action::ReplyToSelected);
            self.bind(Some(focus), Char('u'), M::NONE, Action::OpenLinks);
            self.bind(Some(focus), Char('h'), M::NONE, Action::ToggleShowHrefs);
            self.bind(Some(focus), Char('H'), M::NONE, Action::OpenHtmlPreview);
        }
        self.bind(
            Some(Focus::Chat),
            Char('t'),
            M::NONE,
            Action::OpenThreadForSelected,
        );
    }

    fn bind_global_navigation(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        let any = None;

        // --- Global shortcuts ---
        self.bind(any, Char('c'), M::CONTROL, Action::QuitConfirm);
        self.bind(any, Char('q'), M::CONTROL, Action::QuitConfirm);
        self.bind(any, Esc, M::NONE, Action::CloseOverlay);
        self.bind(any, Tab, M::NONE, Action::NextFocus);
        self.bind(any, BackTab, M::SHIFT, Action::PrevFocus);
        self.bind(any, Enter, M::NONE, Action::Activate);
        self.bind(any, Char('i'), M::NONE, Action::OpenComposer);
        self.bind(any, Char('k'), M::NONE, Action::MoveUp);
        self.bind(any, Char('j'), M::NONE, Action::MoveDown);
        self.bind(any, Up, M::NONE, Action::MoveUp);
        self.bind(any, Down, M::NONE, Action::MoveDown);
        self.bind(any, Home, M::NONE, Action::NavFirst);
        self.bind(any, End, M::NONE, Action::NavLast);
        self.bind(any, PageUp, M::NONE, Action::ScrollPageUp);
        self.bind(any, PageDown, M::NONE, Action::ScrollPageDown);
        self.bind(any, Char('o'), M::NONE, Action::LoadOlder);
        self.bind(any, Char('u'), M::NONE, Action::JumpNextUnread);
        self.bind(any, Char('U'), M::SHIFT, Action::JumpPrevUnread);
        self.bind(any, Char('u'), M::ALT, Action::JumpNextUnread);
        self.bind(any, Char('U'), M::ALT | M::SHIFT, Action::JumpPrevUnread);
        self.bind(any, Char('`'), M::NONE, Action::ToggleLastConversation);
        self.bind(any, Left, M::ALT, Action::HistoryBack);
        self.bind(any, Right, M::ALT, Action::HistoryForward);
        self.bind(any, Up, M::ALT, Action::PrevConversation);
        self.bind(any, Down, M::ALT, Action::NextConversation);
        self.bind(any, Char('t'), M::ALT, Action::ToggleComposerTarget);
        self.bind(any, Char('d'), M::CONTROL, Action::ToggleDensity);
        self.bind(any, Char('H'), M::NONE, Action::SyncHistory);
        self.bind(any, Char('s'), M::NONE, Action::SyncHistory);
        self.bind(any, Char('R'), M::NONE, Action::RefreshAll);
        self.bind(any, F(5), M::NONE, Action::RefreshAll);
        self.bind(any, Char('d'), M::NONE, Action::DownloadLatest);
        for focus in [Focus::Nav, Focus::Chat, Focus::Thread] {
            self.bind(Some(focus), Char('m'), M::NONE, Action::MarkActiveRead);
        }
        self.bind(any, F(10), M::SHIFT, Action::ContextMenuCurrent);

        // Nav tabs (0 = Chats, 1 = Teams, 2 = Activity)
        self.bind(any, Char('1'), M::ALT, Action::SelectNavTab(0));
        self.bind(any, Char('2'), M::ALT, Action::SelectNavTab(1));
        self.bind(any, Char('3'), M::ALT, Action::SelectNavTab(2));
        self.bind(any, Char('1'), M::CONTROL, Action::SelectNavTab(0));
        self.bind(any, Char('2'), M::CONTROL, Action::SelectNavTab(1));
        self.bind(any, Char('3'), M::CONTROL, Action::SelectNavTab(2));
        self.bind(any, Char('v'), M::NONE, Action::OpenImagePreview);
        self.bind(any, Char('v'), M::ALT, Action::OpenImagePreview);
        self.bind(any, Char('H'), M::ALT, Action::OpenHtmlPreview);
    }

    fn bind_global_overlays_and_actions(&mut self) {
        use KeyCode::*;
        use KeyModifiers as M;

        let any = None;

        // Overlays & Teams actions
        self.bind(
            any,
            Char('?'),
            M::NONE,
            Action::OpenOverlay(OverlayKind::Help),
        );
        self.bind(any, Char('/'), M::NONE, Action::OpenSearch);
        self.bind(any, Char('f'), M::CONTROL, Action::OpenFilePicker);
        self.bind(
            any,
            Char('k'),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::CommandPalette),
        );
        self.bind(
            any,
            Char('p'),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::Presence),
        );
        self.bind(any, Char('o'), M::CONTROL, Action::OpenSendFile);
        self.bind(
            any,
            Char('n'),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::NewChat),
        );
        self.bind(
            any,
            Char('t'),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::Attachments),
        );
        self.bind(
            any,
            Char('u'),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::RoomInfo),
        );
        self.bind(
            any,
            Char(','),
            M::CONTROL,
            Action::OpenOverlay(OverlayKind::Settings),
        );
        self.bind(
            any,
            Char('T'),
            M::NONE,
            Action::OpenOverlay(OverlayKind::ThemePicker),
        );
        self.bind(any, Char('b'), M::CONTROL, Action::ToggleNavRail);
        self.bind(any, Char('m'), M::ALT, Action::ToggleMouseCapture);
        self.bind(any, Char('M'), M::ALT, Action::ToggleMouseCapture);
        self.bind(any, Char('s'), M::CONTROL, Action::ToggleSubject);
        self.bind(any, Up, M::CONTROL, Action::ScrollUp);
        self.bind(any, Down, M::CONTROL, Action::ScrollDown);
        self.bind(any, PageUp, M::SHIFT, Action::ScrollPageUp);
        self.bind(any, PageDown, M::SHIFT, Action::ScrollPageDown);
        self.bind(any, Char('['), M::NONE, Action::AttachmentPrev);
        self.bind(any, Char(']'), M::NONE, Action::AttachmentNext);
    }

    pub fn bind(
        &mut self,
        focus: Option<Focus>,
        code: KeyCode,
        modifiers: KeyModifiers,
        action: Action,
    ) {
        self.bindings.push(Binding {
            focus,
            key: Key::new(code, modifiers),
            action,
        });
    }

    pub fn resolve(&self, focus: Focus, key: KeyEvent) -> Option<Action> {
        self.resolve_with(focus, key, true)
    }

    pub fn resolve_for_tab(
        &self,
        focus: Focus,
        _active_nav_tab: usize,
        key: KeyEvent,
    ) -> Option<Action> {
        self.resolve_with(focus, key, true)
    }

    pub fn resolve_scoped(&self, focus: Focus, key: KeyEvent) -> Option<Action> {
        self.resolve_with(focus, key, false)
    }

    fn resolve_with(&self, focus: Focus, key: KeyEvent, include_global: bool) -> Option<Action> {
        if !bitefoundry_tui_chrome::is_actionable_key(key) {
            return None;
        }
        self.bindings
            .iter()
            .find(|binding| {
                (binding.focus == Some(focus) || (include_global && binding.focus.is_none()))
                    && key_matches(binding.key, key)
            })
            .map(|binding| binding.action.clone())
    }
}

fn key_matches(expected: Key, actual: KeyEvent) -> bool {
    match expected.code {
        KeyCode::Char(exp_ch) if exp_ch != ',' => {
            let KeyCode::Char(act_ch) = actual.code else {
                return false;
            };
            let mod_ok = actual.modifiers.contains(KeyModifiers::CONTROL)
                == expected.modifiers.contains(KeyModifiers::CONTROL)
                && actual.modifiers.contains(KeyModifiers::ALT)
                    == expected.modifiers.contains(KeyModifiers::ALT);
            if !mod_ok {
                return false;
            }
            if expected
                .modifiers
                .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
            {
                actual.modifiers.contains(KeyModifiers::SHIFT)
                    && act_ch.eq_ignore_ascii_case(&exp_ch)
            } else {
                act_ch == exp_ch
            }
        }
        _ => expected.code == actual.code && actual.modifiers == expected.modifiers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn comma_opens_settings_in_browse_scopes() {
        let map = Keymap::default_teams();
        let comma = key(KeyCode::Char(','), KeyModifiers::NONE);
        let settings = Some(Action::OpenOverlay(OverlayKind::Settings));
        for focus in [Focus::Nav, Focus::Chat, Focus::Thread] {
            assert_eq!(map.resolve(focus, comma), settings);
        }
        assert_eq!(map.resolve(Focus::Composer, comma), None);
        assert_eq!(map.resolve(Focus::Overlay, comma), None);
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char(','), KeyModifiers::SHIFT)),
            None
        );
        assert_eq!(
            map.resolve(
                Focus::Composer,
                key(KeyCode::Char(','), KeyModifiers::CONTROL)
            ),
            settings
        );
    }

    #[test]
    fn composer_enter_sends_and_shift_enter_inserts_newline() {
        let map = Keymap::default_teams();
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(Action::SendMessage)
        );
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Enter, KeyModifiers::SHIFT)),
            Some(Action::InsertNewline)
        );
    }

    #[test]
    fn teams_shortcuts_map_correctly() {
        let map = Keymap::default_teams();
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Some(Action::OpenOverlay(OverlayKind::Presence))
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('n'), KeyModifiers::CONTROL)),
            Some(Action::OpenOverlay(OverlayKind::NewChat))
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            Some(Action::OpenSendFile)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('t'), KeyModifiers::NONE)),
            Some(Action::OpenThreadForSelected)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('e'), KeyModifiers::NONE)),
            Some(Action::OpenReactionsForSelected)
        );
    }

    #[test]
    fn teams_tabs_and_history_shortcuts_map_correctly() {
        let map = Keymap::default_teams();
        for focus in [Focus::Nav, Focus::Chat, Focus::Thread] {
            assert_eq!(
                map.resolve(focus, key(KeyCode::Char('1'), KeyModifiers::NONE)),
                Some(Action::SelectNavTab(0))
            );
            assert_eq!(
                map.resolve(focus, key(KeyCode::Char('2'), KeyModifiers::NONE)),
                Some(Action::SelectNavTab(1))
            );
            assert_eq!(
                map.resolve(focus, key(KeyCode::Char('3'), KeyModifiers::NONE)),
                Some(Action::SelectNavTab(2))
            );
        }
        assert_eq!(
            map.resolve(Focus::Overlay, key(KeyCode::Char('2'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Char('1'), KeyModifiers::ALT)),
            Some(Action::SelectNavTab(0))
        );
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Char('2'), KeyModifiers::ALT)),
            Some(Action::SelectNavTab(1))
        );
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Char('3'), KeyModifiers::ALT)),
            Some(Action::SelectNavTab(2))
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('1'), KeyModifiers::CONTROL)),
            Some(Action::SelectNavTab(0))
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('2'), KeyModifiers::CONTROL)),
            Some(Action::SelectNavTab(1))
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('3'), KeyModifiers::CONTROL)),
            Some(Action::SelectNavTab(2))
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('o'), KeyModifiers::NONE)),
            Some(Action::LoadOlder)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('H'), KeyModifiers::SHIFT)),
            Some(Action::OpenHtmlPreview)
        );
        assert_eq!(
            map.resolve(Focus::Thread, key(KeyCode::Char('H'), KeyModifiers::SHIFT)),
            Some(Action::OpenHtmlPreview)
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('H'), KeyModifiers::SHIFT)),
            Some(Action::SyncHistory)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('s'), KeyModifiers::NONE)),
            Some(Action::SyncHistory)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::PageUp, KeyModifiers::NONE)),
            Some(Action::ScrollPageUp)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::PageDown, KeyModifiers::NONE)),
            Some(Action::ScrollPageDown)
        );
    }

    #[test]
    fn bare_q_is_not_quit_and_ctrl_q_is_quit_confirm() {
        let map = Keymap::default_teams();
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            Some(Action::QuitConfirm)
        );
        assert_eq!(
            map.resolve(
                Focus::Composer,
                key(KeyCode::Char('q'), KeyModifiers::CONTROL)
            ),
            Some(Action::QuitConfirm)
        );
        assert_eq!(
            map.resolve(
                Focus::Composer,
                key(KeyCode::Char('x'), KeyModifiers::CONTROL)
            ),
            Some(Action::Cut)
        );
        assert_eq!(
            map.resolve(
                Focus::Composer,
                key(
                    KeyCode::Char('X'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT
                )
            ),
            Some(Action::ClearPendingImages)
        );
        assert_eq!(
            map.resolve(Focus::Composer, key(KeyCode::Char('v'), KeyModifiers::ALT)),
            Some(Action::OpenImagePreview)
        );
    }

    #[test]
    fn links_href_toggle_and_file_picker_bindings() {
        let map = Keymap::default_teams();
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('u'), KeyModifiers::NONE)),
            Some(Action::OpenLinks)
        );
        assert_eq!(
            map.resolve(Focus::Thread, key(KeyCode::Char('u'), KeyModifiers::NONE)),
            Some(Action::OpenLinks)
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('u'), KeyModifiers::NONE)),
            Some(Action::JumpNextUnread)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('h'), KeyModifiers::NONE)),
            Some(Action::ToggleShowHrefs)
        );
        assert_eq!(
            map.resolve(Focus::Thread, key(KeyCode::Char('h'), KeyModifiers::NONE)),
            Some(Action::ToggleShowHrefs)
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('h'), KeyModifiers::NONE)),
            Some(Action::NavCollapseOrParent)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('f'), KeyModifiers::CONTROL)),
            Some(Action::OpenFilePicker)
        );
        assert_eq!(
            map.resolve(
                Focus::Composer,
                key(KeyCode::Char('f'), KeyModifiers::CONTROL)
            ),
            Some(Action::OpenFilePicker)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('/'), KeyModifiers::NONE)),
            Some(Action::OpenSearch)
        );
        assert_eq!(
            map.resolve(Focus::Chat, key(KeyCode::Char('T'), KeyModifiers::SHIFT)),
            Some(Action::OpenOverlay(OverlayKind::ThemePicker))
        );
        assert_eq!(
            map.resolve(Focus::Nav, key(KeyCode::Char('T'), KeyModifiers::NONE)),
            Some(Action::OpenOverlay(OverlayKind::ThemePicker))
        );
    }
}
