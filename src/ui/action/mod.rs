//! Central `Action` enum and top-level `dispatch(action, app, ui) -> bool` router.

mod composer;
mod messages;
mod mouse;
mod navigation;
mod overlays;
pub mod registry;
mod workspace;

#[cfg(test)]
mod tests;

pub use registry::{leader_title, TeamsActionId, TeamsActionScope, TEAMS_ACTIONS};

use super::app::{AppState, Focus, NarrowPane, UiState};
use super::hitmap::MessageScope;
use super::overlays::{Overlay, OverlayKind, OverlayOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit,
    QuitConfirm,
    Noop,
    /// Copies the committed mouse drag selection (`Ctrl+C` / `y` while text is selected).
    CopyDragSelection,
    /// Clears the committed mouse drag selection (`Esc` while text is selected).
    ClearDragSelection,

    // Focus & layout
    Focus(Focus),
    NextFocus,
    PrevFocus,
    ToggleZoom,
    Unzoom,
    ToggleNavRail,
    ToggleAutoThreadPane,
    ToggleNarrowPane,
    SelectNarrowPane(NarrowPane),
    ToggleNotify,
    ToggleDensity,
    CycleTheme,
    PreviewTheme(Box<bitefoundry_theme::ThemeTokens>),
    ApplyTheme {
        id: String,
        label: String,
        tokens: Box<bitefoundry_theme::ThemeTokens>,
    },
    RevertThemePreview,
    ShowDownloadDir,

    // Navigation pane
    SelectNavTab(usize),
    SelectNavRow(usize),
    NavFirst,
    NavLast,
    NavCollapseOrParent,
    NavExpandOrOpen,
    /// Collapses an expanded team header or expands a collapsed one; other rows ignore it.
    NavToggleCollapse,
    TogglePinSelected,
    ToggleUnreadFilter,
    JumpNextUnread,
    JumpPrevUnread,
    ToggleLastConversation,
    HistoryBack,
    HistoryForward,
    PrevConversation,
    NextConversation,
    OpenConversationKey {
        conv_key: String,
        focus_composer: bool,
    },

    // Message selection & scrolling
    SelectMessage {
        scope: MessageScope,
        msg_index: usize,
    },
    MoveUp,
    MoveDown,
    ScrollUp,
    ScrollDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollTop,
    ScrollBottom,
    PreviewScrollDown,
    PreviewScrollUp,
    PreviewScrollHalfPageDown,
    PreviewScrollHalfPageUp,
    BeginLeader(char),
    LeaderChord(char),
    CancelLeader,
    GoSidebar,
    GoChat,
    GoThread,
    MouseScroll {
        delta: i32,
        column: u16,
        row: u16,
    },
    Activate,

    // Composer editing & clipboard
    OpenComposer,
    ToggleSubject,
    FocusSubject,
    SendMessage,
    InsertNewline,
    Backspace,
    DeleteWordBackward,
    DeleteForward,
    Input(char),
    Paste(String),
    ClearComposer,
    ClearPendingImages,
    Tab,
    ComposerEscape,
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    CursorHome,
    CursorEnd,
    CursorDocStart,
    CursorDocEnd,
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    SelectHome,
    SelectEnd,
    SelectDocStart,
    SelectDocEnd,
    SelectAll,
    Copy,
    Cut,
    PasteClipboard,
    Undo,
    Redo,
    AcceptMention,
    SelectMention(usize),
    OpenExternalEditor,

    // Threads & replies
    OpenThreadForSelected,
    OpenThread {
        msg_index: usize,
    },
    CloseThreadDrawer,
    ToggleComposerTarget,
    ReplyToSelected,
    ReplyTo {
        scope: MessageScope,
        msg_index: usize,
    },
    CancelReply,

    // Copy & delete
    CopyMessage {
        scope: MessageScope,
        msg_index: usize,
    },
    CopySelectedMessage,
    CopySelectedDeepLink,
    CopySelectedId,
    CopyFocused,
    CopyText(String),
    RequestDeleteMessage {
        scope: MessageScope,
        msg_index: usize,
    },
    RequestDeleteSelectedMessage,
    DeleteMessage {
        conv_key: String,
        msg_id: String,
        parent_msg_id: Option<String>,
    },

    // Reactions
    OpenReactionsForSelected,
    OpenReactions {
        scope: MessageScope,
        msg_index: usize,
    },
    ToggleReaction {
        scope: MessageScope,
        msg_index: usize,
        reaction_type: String,
    },
    ToggleReactionByIndex {
        scope: MessageScope,
        msg_index: usize,
        reaction_index: usize,
    },

    // Attachments & files
    DownloadAttachment {
        scope: MessageScope,
        msg_index: usize,
        attach_index: usize,
    },
    PreviewAttachment {
        scope: MessageScope,
        msg_index: usize,
        attach_index: usize,
    },
    DownloadLatest,
    OpenSendFile,
    OpenFilePicker,
    AttachPickedFile(String),
    SendAttachmentPath {
        path: String,
        caption: String,
    },
    AttachmentNext,
    AttachmentPrev,

    // Links & href visibility
    OpenLinks,
    OpenLinksForMessage {
        scope: MessageScope,
        msg_index: usize,
    },
    OpenUrl(String),
    ToggleShowHrefs,

    // Search, sync & history
    Search(String),
    OpenSearch,
    OpenSearchWithQuery(String),
    JumpToSearchHit(usize),
    RefreshAll,
    SyncHistory,
    LoadOlder,
    MarkActiveRead,
    CycleMarkReadMode,

    // People, chats & presence
    SearchUsers(String),
    CreateChat {
        peers: Vec<String>,
        topic: Option<String>,
    },
    SetPresence {
        availability: String,
        activity: String,
    },

    // Overlays & mouse
    OpenOverlay(OverlayKind),
    CloseOverlay,
    OpenContextMenuAt {
        column: u16,
        row: u16,
    },
    ContextMenuCurrent,
    OpenConfirm {
        message: String,
        on_confirm: Option<Box<Action>>,
    },
    OverlaySelect(usize),
    OverlaySubmit,
    Click {
        column: u16,
        row: u16,
    },
    AltClick {
        column: u16,
        row: u16,
    },
    MouseDrag {
        column: u16,
        row: u16,
    },
    MouseUp {
        column: u16,
        row: u16,
    },
    MouseMove {
        column: u16,
        row: u16,
    },
    ToggleMouseCapture,
    ShowToast(String),

    // Inline Images, Interactive HTML Preview & Updater
    ToggleInlineImages,
    OpenImagePreview,
    LoadPreviewImage,
    CycleImageProtocol,
    DownloadPreviewImage,
    OpenHtmlPreview,
    OpenHtmlPreviewForMessage {
        scope: MessageScope,
        msg_index: usize,
    },
    ServeHtmlPreview,
    CheckForUpdates,
    ApplySelfUpdate,
}

pub use mouse::{
    handle_drag as handle_mouse_drag, handle_move as handle_mouse_move, TeamsDragPayload,
    TeamsDropTarget,
};

/// Dispatches an `Action`, mutating `app` and `ui`.
/// Returns `true` when the application should exit.
pub fn dispatch(action: Action, app: &mut AppState, ui: &mut UiState) -> bool {
    if matches!(action, Action::Quit) {
        return true;
    }

    if matches!(action, Action::CopyDragSelection) {
        if let Some(text) = ui.drag_selection.selected_text() {
            composer::copy_selection_to_clipboard(&text, ui);
        }
        return false;
    }

    if matches!(action, Action::ClearDragSelection) {
        ui.drag_selection.clear();
        return false;
    }

    if matches!(action, Action::ToggleMouseCapture) {
        mouse::toggle_mouse_capture(ui);
        return false;
    }

    if let Action::Click { column, row } = action {
        return mouse::handle_click(column, row, false, app, ui);
    }

    if let Action::AltClick { column, row } = action {
        return mouse::handle_click(column, row, true, app, ui);
    }

    if let Action::MouseDrag { column, row } = action {
        let _ = mouse::handle_drag(column, row, app, ui);
        return false;
    }

    if let Action::MouseUp { column, row } = action {
        let _ = mouse::handle_up(column, row, app, ui);
        return false;
    }

    if let Action::MouseMove { column, row } = action {
        let _ = mouse::handle_move(column, row, ui);
        return false;
    }

    if let Action::OpenContextMenuAt { column, row } = action {
        if ui.item_drag.is_active() {
            ui.item_drag.cancel();
            return false;
        }
        ui.item_drag.cancel();
        if ui.overlays.is_empty()
            || ui
                .overlays
                .last()
                .is_some_and(|o| o.kind() == OverlayKind::ContextMenu)
        {
            mouse::open_context_menu_at(column, row, app, ui);
        }
        return false;
    }

    if let Action::OverlaySelect(index) = action {
        if let Some(top) = ui.overlays.last_mut() {
            top.select(index);
        }
        return false;
    }

    // If an overlay is open, let it handle actions first.
    if let Some(mut top) = ui.overlays.pop() {
        let outcome = top.handle(&action, app, ui);
        match outcome {
            OverlayOutcome::Handled => {
                ui.overlays.push(top);
                return false;
            }
            OverlayOutcome::Close => {
                if matches!(top, Overlay::ThemePicker(_)) {
                    ui.theme_picker_hover = None;
                    ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
                }
                return false;
            }
            OverlayOutcome::Dispatch(next) => {
                ui.overlays.push(top);
                return dispatch_without_overlay(next, app, ui);
            }
            OverlayOutcome::CloseAndDispatch(next) => {
                if matches!(top, Overlay::ThemePicker(_)) {
                    ui.theme_picker_hover = None;
                    ui.theme_picker_layout = bitefoundry_theme::ThemePickerLayout::default();
                }
                return dispatch(next, app, ui);
            }
            OverlayOutcome::NotHandled => {
                ui.overlays.push(top);
            }
        }
    }

    dispatch_without_overlay(action, app, ui)
}

pub(super) fn dispatch_without_overlay(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> bool {
    if matches!(action, Action::Quit) {
        return true;
    }

    if matches!(action, Action::ToggleMouseCapture) {
        mouse::toggle_mouse_capture(ui);
        return false;
    }

    if let Action::Click { column, row } = action {
        return mouse::handle_click(column, row, false, app, ui);
    }

    if let Action::AltClick { column, row } = action {
        return mouse::handle_click(column, row, true, app, ui);
    }

    if let Action::MouseDrag { column, row } = action {
        let _ = mouse::handle_drag(column, row, app, ui);
        return false;
    }

    if let Action::MouseUp { column, row } = action {
        let _ = mouse::handle_up(column, row, app, ui);
        return false;
    }

    if let Action::MouseMove { column, row } = action {
        let _ = mouse::handle_move(column, row, ui);
        return false;
    }

    if let Action::OpenContextMenuAt { column, row } = action {
        if ui.item_drag.is_active() {
            ui.item_drag.cancel();
            return false;
        }
        ui.item_drag.cancel();
        if ui.overlays.is_empty()
            || ui
                .overlays
                .last()
                .is_some_and(|o| o.kind() == OverlayKind::ContextMenu)
        {
            mouse::open_context_menu_at(column, row, app, ui);
        }
        return false;
    }

    // Mention popup interception while typing in the composer.
    if ui.overlays.is_empty()
        && matches!(ui.focus(), Focus::Composer)
        && ui.composer.mention_active()
    {
        match action {
            Action::MoveUp | Action::CursorUp => {
                ui.composer.mention_prev();
                return false;
            }
            Action::MoveDown | Action::CursorDown => {
                ui.composer.mention_next();
                return false;
            }
            Action::MouseScroll { delta, .. } => {
                if delta < 0 {
                    ui.composer.mention_prev();
                } else if delta > 0 {
                    ui.composer.mention_next();
                }
                return false;
            }
            Action::AcceptMention | Action::Tab | Action::Activate => {
                ui.composer.accept_mention();
                return false;
            }
            Action::ComposerEscape | Action::CloseOverlay => {
                ui.composer.close_mentions();
                return false;
            }
            _ => {}
        }
    }

    let action = match action {
        Action::QuitConfirm => {
            if ui.composer.is_empty() {
                return true;
            }
            ui.close_overlays_of(OverlayKind::Confirm);
            ui.push_overlay(Overlay::confirm(
                "Quit with an unsent draft?",
                Some(Action::Quit),
            ));
            return false;
        }
        Action::Noop => return false,
        other => other,
    };

    let action = match navigation::try_dispatch(action, app, ui) {
        Ok(quit) => return quit,
        Err(action) => action,
    };
    let action = match composer::try_dispatch(action, app, ui) {
        Ok(quit) => return quit,
        Err(action) => action,
    };
    let action = match messages::try_dispatch(action, app, ui) {
        Ok(quit) => return quit,
        Err(action) => action,
    };
    let action = match overlays::try_dispatch(action, app, ui) {
        Ok(quit) => return quit,
        Err(action) => action,
    };
    workspace::try_dispatch(action, app, ui).unwrap_or_default()
}
