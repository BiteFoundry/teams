//! Terminal event (key / mouse) -> `Action` conversion.

use std::time::Instant;

use bitefoundry_tui_chrome::WHICH_KEY_TIMEOUT;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};

use crate::ui::{
    action::Action,
    app::{Focus, UiState},
    hitmap::HitMap,
    keymap::Keymap,
};

/// Leader-aware key event resolver that handles active `which-key` leader states
/// (including expiry, `Esc` cancel, and Korean 2-beolsik IME chord normalization)
/// before falling back to [`key_to_action_for_tab`].
pub fn resolve_key_with_leader(key: KeyEvent, ui: &mut UiState) -> Option<Action> {
    if !bitefoundry_tui_chrome::is_actionable_key(key) {
        return None;
    }

    // A committed mouse selection owns Ctrl+C (copy instead of quit), `y` (read mode) and Esc.
    if ui.drag_selection.has_selection() {
        let norm = bitefoundry_tui_chrome::normalize_ime_key(key);
        let plain = !norm
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match norm.code {
            KeyCode::Char('c' | 'C') if norm.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(Action::CopyDragSelection);
            }
            KeyCode::Char('y') if plain && ui.overlays.is_empty() && !ui.accepts_text_input() => {
                return Some(Action::CopyDragSelection);
            }
            KeyCode::Esc => return Some(Action::ClearDragSelection),
            _ => {}
        }
    }

    let now = Instant::now();
    if let Some(leader) = ui.leader {
        if leader.is_expired(now, WHICH_KEY_TIMEOUT)
            || !ui.overlays.is_empty()
            || ui.accepts_text_input()
        {
            ui.leader = None;
        } else {
            let norm = bitefoundry_tui_chrome::normalize_ime_key(key);
            if norm.code == KeyCode::Esc {
                return Some(Action::CancelLeader);
            }
            if matches!(norm.code, KeyCode::Char('c' | 'C'))
                && norm.modifiers.contains(KeyModifiers::CONTROL)
            {
                ui.leader = None;
                return Some(Action::QuitConfirm);
            }
            let has_ctrl_or_alt = norm
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            if !has_ctrl_or_alt {
                if let KeyCode::Char(ch) = norm.code {
                    return Some(Action::LeaderChord(ch));
                }
            }
            // Any non-chord key cancels the pending leader and falls through normally.
            ui.leader = None;
        }
    }

    key_to_action_for_tab(
        key,
        ui.focus(),
        ui.active_nav_tab,
        &ui.keymap,
        ui.accepts_text_input(),
    )
    .or_else(|| (key.code == KeyCode::BackTab).then_some(Action::PrevFocus))
}

/// Maps a crossterm `KeyEvent` to an `Action` respecting text input focus.
pub fn key_to_action(
    key: KeyEvent,
    focus: Focus,
    keymap: &Keymap,
    text_input: bool,
) -> Option<Action> {
    key_to_action_for_tab(key, focus, 0, keymap, text_input)
}

/// Tab-aware variant of `key_to_action`.
pub fn key_to_action_for_tab(
    key: KeyEvent,
    focus: Focus,
    active_nav_tab: usize,
    keymap: &Keymap,
    text_input: bool,
) -> Option<Action> {
    if !bitefoundry_tui_chrome::is_actionable_key(key) {
        return None;
    }

    if text_input {
        if let Some(action) = keymap.resolve_scoped(focus, key) {
            return Some(action);
        }
        if let Some(ch) = bitefoundry_tui_chrome::printable_text_char(key) {
            return Some(Action::Input(ch));
        }
        return keymap.resolve_for_tab(focus, active_nav_tab, key);
    }

    let key = bitefoundry_tui_chrome::normalize_ime_key(key);

    if let Some(action) = keymap.resolve_for_tab(focus, active_nav_tab, key) {
        return Some(action);
    }

    if focus == Focus::Overlay {
        if let Some(ch) = bitefoundry_tui_chrome::printable_text_char(key) {
            return Some(Action::Input(ch));
        }
    }

    None
}

pub fn mouse_to_action(mouse: MouseEvent, _hitmap: &HitMap) -> Option<Action> {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if mouse.modifiers.contains(KeyModifiers::ALT) {
                Some(Action::AltClick {
                    column: mouse.column,
                    row: mouse.row,
                })
            } else {
                Some(Action::Click {
                    column: mouse.column,
                    row: mouse.row,
                })
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => Some(Action::MouseDrag {
            column: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Up(MouseButton::Left) => Some(Action::MouseUp {
            column: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Moved => Some(Action::MouseMove {
            column: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Down(MouseButton::Right) => Some(Action::OpenContextMenuAt {
            column: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::ScrollUp => Some(Action::MouseScroll {
            delta: -3,
            column: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::ScrollDown => Some(Action::MouseScroll {
            delta: 3,
            column: mouse.column,
            row: mouse.row,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn repeat_keys_are_actionable_and_release_keys_are_ignored() {
        let keymap = Keymap::default_teams();
        let repeat_down =
            KeyEvent::new_with_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat);
        let release_down = KeyEvent::new_with_kind(
            KeyCode::Char('j'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        let repeat_bs =
            KeyEvent::new_with_kind(KeyCode::Backspace, KeyModifiers::NONE, KeyEventKind::Repeat);

        assert_eq!(
            key_to_action(repeat_down, Focus::Chat, &keymap, false),
            Some(Action::MoveDown)
        );
        assert_eq!(
            key_to_action(release_down, Focus::Chat, &keymap, false),
            None
        );
        assert_eq!(
            key_to_action(repeat_bs, Focus::Composer, &keymap, true),
            Some(Action::Backspace)
        );
    }

    #[test]
    fn windows_altgr_symbols_are_accepted_in_text_input() {
        let keymap = Keymap::default_teams();
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for ch in ['@', '€', '{', '}', '[', ']', '\\'] {
            assert_eq!(
                key_to_action(
                    press(KeyCode::Char(ch), altgr),
                    Focus::Composer,
                    &keymap,
                    true
                ),
                Some(Action::Input(ch)),
                "AltGr char `{ch}` should map to Action::Input"
            );
        }
    }

    #[test]
    fn korean_2beolsik_ime_normalizes_in_command_mode_but_not_in_text_input() {
        let keymap = Keymap::default_teams();
        // Command mode: 'ㅓ' -> 'j' (MoveDown), 'ㅏ' -> 'k' (MoveUp), 'ㅅ' -> 't' (OpenThreadForSelected)
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('ㅓ'), KeyModifiers::NONE),
                Focus::Chat,
                &keymap,
                false
            ),
            Some(Action::MoveDown)
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('ㅏ'), KeyModifiers::NONE),
                Focus::Chat,
                &keymap,
                false
            ),
            Some(Action::MoveUp)
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('ㅅ'), KeyModifiers::NONE),
                Focus::Chat,
                &keymap,
                false
            ),
            Some(Action::OpenThreadForSelected)
        );
        // Text input mode: Hangul jamo passes through verbatim without normalization.
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('ㅓ'), KeyModifiers::NONE),
                Focus::Composer,
                &keymap,
                true
            ),
            Some(Action::Input('ㅓ'))
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('ㅂ'), KeyModifiers::NONE),
                Focus::Overlay,
                &keymap,
                true
            ),
            Some(Action::Input('ㅂ'))
        );
    }

    #[test]
    fn composer_text_beats_global_quit() {
        let keymap = Keymap::default_teams();
        let action = key_to_action(
            press(KeyCode::Char('q'), KeyModifiers::NONE),
            Focus::Composer,
            &keymap,
            true,
        );
        assert_eq!(action, Some(Action::Input('q')));
    }

    #[test]
    fn composer_ctrl_s_toggles_subject() {
        let keymap = Keymap::default_teams();
        let action = key_to_action(
            press(KeyCode::Char('s'), KeyModifiers::CONTROL),
            Focus::Composer,
            &keymap,
            true,
        );
        assert_eq!(action, Some(Action::ToggleSubject));
    }

    #[test]
    fn chat_bare_q_does_not_quit_ctrl_q_confirms_and_t_opens_thread() {
        let keymap = Keymap::default_teams();
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('q'), KeyModifiers::NONE),
                Focus::Chat,
                &keymap,
                false,
            ),
            None
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('q'), KeyModifiers::CONTROL),
                Focus::Chat,
                &keymap,
                false,
            ),
            Some(Action::QuitConfirm)
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('t'), KeyModifiers::NONE),
                Focus::Chat,
                &keymap,
                false,
            ),
            Some(Action::OpenThreadForSelected)
        );
    }

    #[test]
    fn non_text_overlay_maps_jk_to_move_and_preserves_overlay_hotkeys() {
        let keymap = Keymap::default_teams();
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('j'), KeyModifiers::NONE),
                Focus::Overlay,
                &keymap,
                false,
            ),
            Some(Action::MoveDown)
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('k'), KeyModifiers::NONE),
                Focus::Overlay,
                &keymap,
                false,
            ),
            Some(Action::MoveUp)
        );
        assert_eq!(
            key_to_action(
                press(KeyCode::Char('2'), KeyModifiers::NONE),
                Focus::Overlay,
                &keymap,
                false,
            ),
            Some(Action::Input('2'))
        );
    }

    #[test]
    fn teams_tabs_image_and_history_keys() {
        let keymap = Keymap::default_teams();
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('1'), KeyModifiers::NONE),
                Focus::Nav,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(0))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('2'), KeyModifiers::NONE),
                Focus::Chat,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(1))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('3'), KeyModifiers::NONE),
                Focus::Thread,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(2))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('2'), KeyModifiers::NONE),
                Focus::Composer,
                0,
                &keymap,
                true,
            ),
            Some(Action::Input('2'))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('2'), KeyModifiers::ALT),
                Focus::Composer,
                0,
                &keymap,
                true,
            ),
            Some(Action::SelectNavTab(1))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('1'), KeyModifiers::CONTROL),
                Focus::Nav,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(0))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('2'), KeyModifiers::CONTROL),
                Focus::Nav,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(1))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('3'), KeyModifiers::CONTROL),
                Focus::Nav,
                0,
                &keymap,
                false,
            ),
            Some(Action::SelectNavTab(2))
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('v'), KeyModifiers::NONE),
                Focus::Chat,
                0,
                &keymap,
                false,
            ),
            Some(Action::OpenImagePreview)
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('o'), KeyModifiers::NONE),
                Focus::Chat,
                0,
                &keymap,
                false,
            ),
            Some(Action::LoadOlder)
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('H'), KeyModifiers::SHIFT),
                Focus::Chat,
                0,
                &keymap,
                false,
            ),
            Some(Action::OpenHtmlPreview)
        );
        assert_eq!(
            key_to_action_for_tab(
                press(KeyCode::Char('s'), KeyModifiers::NONE),
                Focus::Chat,
                0,
                &keymap,
                false,
            ),
            Some(Action::SyncHistory)
        );
    }
}
