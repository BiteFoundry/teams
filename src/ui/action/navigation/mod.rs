//! Focus, layout, navigation pane, message selection, and scrolling actions.

mod focus_layout;
mod nav_pane_actions;
mod scroll;

use super::super::app::{AppState, UiState};
use super::Action;

pub(super) use self::nav_pane_actions::move_nav_selection;
pub(super) use self::scroll::{
    scroll_active_stream_from_composer, scroll_chat_with_autoload, selected_chat_index,
    selected_message_scope_and_index, selected_thread_scope_and_index,
};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    let action = match focus_layout::try_dispatch(action, app, ui) {
        Ok(quit) => return Ok(quit),
        Err(action) => action,
    };
    let action = match nav_pane_actions::try_dispatch(action, app, ui) {
        Ok(quit) => return Ok(quit),
        Err(action) => action,
    };
    scroll::try_dispatch(action, app, ui)
}
