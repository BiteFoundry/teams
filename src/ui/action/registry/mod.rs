//! Single-source-of-truth action registry (`TEAMS_ACTIONS`) for `which-key` leader popups,
//! scoped responsive hints, `?` Help groups, and Command Palette commands.

mod descriptors;

use bitefoundry_tui_chrome::ActionRegistry;

use super::Action;
use crate::ui::app::Focus;
use crate::ui::overlays::OverlayKind;

pub use self::descriptors::TEAMS_ACTION_DESCRIPTORS;

/// Logical UI scope for filtering [`TEAMS_ACTIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamsActionScope {
    Nav,
    Chat,
    Thread,
    Composer,
}

impl TeamsActionScope {
    #[must_use]
    pub const fn from_focus(focus: Focus) -> Self {
        match focus {
            Focus::Nav => Self::Nav,
            Focus::Chat | Focus::Overlay => Self::Chat,
            Focus::Thread => Self::Thread,
            Focus::Composer => Self::Composer,
        }
    }
}

/// Canonical identifier for every action declared in [`TEAMS_ACTIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamsActionId {
    // Leader `g` (Go)
    GoSidebar,
    GoChat,
    GoThread,
    GoTop,
    GoBottom,

    // Leader `y` (Yank)
    YankMessage,
    YankMessageQuick,
    YankLink,
    YankId,

    // View & Zoom
    ToggleZoom,
    ToggleNavRail,
    ToggleDensity,
    OpenThemePicker,

    // Navigation & Preview
    OpenCommandPalette,
    SelectChatsTab,
    SelectTeamsTab,
    SelectActivityTab,
    JumpNextUnread,
    JumpPrevUnread,
    ToggleLastConversation,
    PreviewScrollDown,
    PreviewScrollUp,
    PreviewScrollHalfPageDown,
    PreviewScrollHalfPageUp,
    NextFocus,

    // Messages & Threads
    OpenThread,
    Reply,
    OpenReactions,
    RequestDeleteMessage,
    LoadOlder,
    SyncHistory,
    OpenLinks,
    ToggleShowHrefs,
    OpenImagePreview,
    OpenHtmlPreview,
    DownloadLatest,
    ContextMenu,

    // Composing & Search
    OpenComposer,
    OpenExternalEditor,
    ToggleComposerTarget,
    ToggleSubject,
    ClearPendingImages,
    OpenSearch,
    OpenFilePicker,
    OpenSendFile,
    OpenAttachments,

    // Workspace & Overlays
    OpenNewChat,
    OpenRoomInfo,
    OpenPresence,
    OpenSettings,
    RefreshAll,
    MarkActiveRead,
    CloseThreadDrawer,
    OpenHelp,
    QuitConfirm,
}

impl TeamsActionId {
    /// Converts a registry identifier into a dispatchable [`Action`].
    #[must_use]
    pub fn to_action(self) -> Action {
        match self {
            Self::GoSidebar => Action::GoSidebar,
            Self::GoChat => Action::GoChat,
            Self::GoThread => Action::GoThread,
            Self::GoTop => Action::ScrollTop,
            Self::GoBottom => Action::ScrollBottom,
            Self::YankMessage | Self::YankMessageQuick => Action::CopySelectedMessage,
            Self::YankLink => Action::CopySelectedDeepLink,
            Self::YankId => Action::CopySelectedId,
            Self::ToggleZoom => Action::ToggleZoom,
            Self::ToggleNavRail => Action::ToggleNavRail,
            Self::ToggleDensity => Action::ToggleDensity,
            Self::OpenThemePicker => Action::OpenOverlay(OverlayKind::ThemePicker),
            Self::OpenCommandPalette => Action::OpenOverlay(OverlayKind::CommandPalette),
            Self::SelectChatsTab => Action::SelectNavTab(0),
            Self::SelectTeamsTab => Action::SelectNavTab(1),
            Self::SelectActivityTab => Action::SelectNavTab(2),
            Self::JumpNextUnread => Action::JumpNextUnread,
            Self::JumpPrevUnread => Action::JumpPrevUnread,
            Self::ToggleLastConversation => Action::ToggleLastConversation,
            Self::PreviewScrollDown => Action::PreviewScrollDown,
            Self::PreviewScrollUp => Action::PreviewScrollUp,
            Self::PreviewScrollHalfPageDown => Action::PreviewScrollHalfPageDown,
            Self::PreviewScrollHalfPageUp => Action::PreviewScrollHalfPageUp,
            Self::NextFocus => Action::NextFocus,
            Self::OpenThread => Action::OpenThreadForSelected,
            Self::Reply => Action::ReplyToSelected,
            Self::OpenReactions => Action::OpenReactionsForSelected,
            Self::RequestDeleteMessage => Action::RequestDeleteSelectedMessage,
            Self::LoadOlder => Action::LoadOlder,
            Self::SyncHistory => Action::SyncHistory,
            Self::OpenLinks => Action::OpenLinks,
            Self::ToggleShowHrefs => Action::ToggleShowHrefs,
            Self::OpenImagePreview => Action::OpenImagePreview,
            Self::OpenHtmlPreview => Action::OpenHtmlPreview,
            Self::DownloadLatest => Action::DownloadLatest,
            Self::ContextMenu => Action::ContextMenuCurrent,
            Self::OpenComposer => Action::OpenComposer,
            Self::OpenExternalEditor => Action::OpenExternalEditor,
            Self::ToggleComposerTarget => Action::ToggleComposerTarget,
            Self::ToggleSubject => Action::ToggleSubject,
            Self::ClearPendingImages => Action::ClearPendingImages,
            Self::OpenSearch => Action::OpenSearch,
            Self::OpenFilePicker => Action::OpenFilePicker,
            Self::OpenSendFile => Action::OpenSendFile,
            Self::OpenAttachments => Action::OpenOverlay(OverlayKind::Attachments),
            Self::OpenNewChat => Action::OpenOverlay(OverlayKind::NewChat),
            Self::OpenRoomInfo => Action::OpenOverlay(OverlayKind::RoomInfo),
            Self::OpenPresence => Action::OpenOverlay(OverlayKind::Presence),
            Self::OpenSettings => Action::OpenOverlay(OverlayKind::Settings),
            Self::RefreshAll => Action::RefreshAll,
            Self::MarkActiveRead => Action::MarkActiveRead,
            Self::CloseThreadDrawer => Action::CloseThreadDrawer,
            Self::OpenHelp => Action::OpenOverlay(OverlayKind::Help),
            Self::QuitConfirm => Action::QuitConfirm,
        }
    }
}

/// Single-source-of-truth action registry for the Microsoft Teams TUI.
pub static TEAMS_ACTIONS: ActionRegistry<TeamsActionId, TeamsActionScope> =
    ActionRegistry::new(TEAMS_ACTION_DESCRIPTORS);

/// Returns the human-readable popup title for a `which-key` leader prefix.
#[must_use]
pub const fn leader_title(leader: char) -> &'static str {
    match leader {
        'g' => "g · Go",
        'y' => "y · Yank",
        _ => "Leader",
    }
}
