//! Hit-target to `Action` mapping and right-click context menu targeting.

use crate::ui::action::{dispatch, Action};
use crate::ui::app::{AppState, Focus, NarrowPane, UiState};
use crate::ui::hitmap::{ButtonId, HitTarget, InlineActionKind, MessageScope};
use crate::ui::nav_pane;
use crate::ui::overlays::context_menu::ContextTarget;
use crate::ui::overlays::{Overlay, OverlayKind};

pub(super) fn action_for_target(target: HitTarget) -> Action {
    match target {
        HitTarget::NavTab(tab) => Action::SelectNavTab(tab),
        HitTarget::NavRow(row) => Action::SelectNavRow(row),
        HitTarget::Message { scope, msg_index } => Action::SelectMessage { scope, msg_index },
        HitTarget::Attachment {
            scope,
            msg_index,
            attach_index,
        } => Action::DownloadAttachment {
            scope,
            msg_index,
            attach_index,
        },
        HitTarget::Reaction {
            scope,
            msg_index,
            reaction_index,
        } => Action::ToggleReactionByIndex {
            scope,
            msg_index,
            reaction_index,
        },
        HitTarget::OpenThread { msg_index } => Action::OpenThread { msg_index },
        HitTarget::LoadOlderMessages => Action::LoadOlder,
        HitTarget::Button(btn) => match btn {
            ButtonId::Search => Action::OpenOverlay(OverlayKind::Search),
            ButtonId::SendFile => Action::OpenOverlay(OverlayKind::PathInput),
            ButtonId::Attachments => Action::OpenOverlay(OverlayKind::Attachments),
            ButtonId::RoomInfo => Action::OpenOverlay(OverlayKind::RoomInfo),
            ButtonId::ToggleRead => Action::MarkActiveRead,
            ButtonId::Refresh => Action::RefreshAll,
            ButtonId::Settings => Action::OpenOverlay(OverlayKind::Settings),
            ButtonId::NewChat => Action::OpenOverlay(OverlayKind::NewChat),
            ButtonId::Presence => Action::OpenOverlay(OverlayKind::Presence),
            ButtonId::CloseThread => Action::CloseThreadDrawer,
            ButtonId::ComposerTargetToggle => Action::ToggleComposerTarget,
            ButtonId::SubjectToggle => Action::ToggleSubject,
            ButtonId::NarrowToggle => Action::ToggleNarrowPane,
            ButtonId::NarrowList => Action::SelectNarrowPane(NarrowPane::List),
            ButtonId::NarrowChat => Action::SelectNarrowPane(NarrowPane::Chat),
            ButtonId::NarrowThread => Action::SelectNarrowPane(NarrowPane::Thread),
            ButtonId::ImagePreview => Action::OpenImagePreview,
            ButtonId::ImagePrev => Action::Input('['),
            ButtonId::ImageNext => Action::Input(']'),
            ButtonId::ImageZoomOut => Action::Input('-'),
            ButtonId::ImageZoomIn => Action::Input('+'),
            ButtonId::ImageFit => Action::Input('0'),
            ButtonId::ImageProtocol => Action::CycleImageProtocol,
            ButtonId::HtmlPreview => Action::OpenHtmlPreview,
            ButtonId::HtmlToggleRaw => Action::Input('m'),
            ButtonId::HtmlOpenBrowser => Action::ServeHtmlPreview,
            ButtonId::CommandPalette => Action::OpenOverlay(OverlayKind::CommandPalette),
            ButtonId::DensityToggle => Action::ToggleDensity,
            ButtonId::Help => Action::OpenOverlay(OverlayKind::Help),
            ButtonId::FilterToggle => Action::ToggleUnreadFilter,
            ButtonId::ConfirmOk => Action::Activate,
            ButtonId::ConfirmCancel => Action::CloseOverlay,
            ButtonId::ZoomToggle => Action::ToggleZoom,
            ButtonId::MouseCapture => Action::ToggleMouseCapture,
        },
        HitTarget::InlineAction {
            scope,
            msg_index,
            action,
        } => match action {
            InlineActionKind::Reply => Action::ReplyTo { scope, msg_index },
            InlineActionKind::Thread => Action::OpenThread { msg_index },
            InlineActionKind::React => Action::OpenReactions { scope, msg_index },
            InlineActionKind::HtmlPreview => Action::OpenHtmlPreviewForMessage { scope, msg_index },
            InlineActionKind::More => Action::SelectMessage { scope, msg_index },
        },
        HitTarget::SubjectInput => Action::FocusSubject,
        HitTarget::Composer => Action::OpenComposer,
        HitTarget::ThreadComposer => Action::OpenComposer,
        HitTarget::OverlayBackdrop => Action::CloseOverlay,
        HitTarget::OverlayBody => Action::Noop,
        HitTarget::ThemePickerFilter => Action::Noop,
        HitTarget::OverlayItem { index } => Action::OverlaySelect(index),
        HitTarget::MentionCandidate(index) => Action::SelectMention(index),
        HitTarget::PaneDivider(_)
        | HitTarget::Scrollbar { .. }
        | HitTarget::NavSectionHeader(_)
        | HitTarget::NavPinDropZone => Action::Noop,
    }
}

pub(in crate::ui::action) fn open_context_menu_at(
    column: u16,
    row: u16,
    app: &mut AppState,
    ui: &mut UiState,
) {
    let ctx = match ui.hitmap.hit(row, column) {
        Some(HitTarget::NavRow(idx)) => ContextTarget::NavRow(idx),
        Some(HitTarget::Message { scope, msg_index })
        | Some(HitTarget::Attachment {
            scope, msg_index, ..
        })
        | Some(HitTarget::Reaction {
            scope, msg_index, ..
        })
        | Some(HitTarget::InlineAction {
            scope, msg_index, ..
        }) => ContextTarget::Message { scope, msg_index },
        Some(HitTarget::OpenThread { msg_index }) => ContextTarget::Message {
            scope: MessageScope::Chat,
            msg_index,
        },
        Some(HitTarget::Composer)
        | Some(HitTarget::ThreadComposer)
        | Some(HitTarget::SubjectInput) => ContextTarget::Composer,
        _ => ContextTarget::Global,
    };
    ui.close_overlays_of(OverlayKind::ContextMenu);
    match ctx {
        ContextTarget::Message { scope, msg_index } => {
            let _ = dispatch(Action::SelectMessage { scope, msg_index }, app, ui);
        }
        ContextTarget::NavRow(idx) => {
            if idx < nav_pane::nav_row_count(app, ui) {
                ui.nav_selected = idx;
                ui.set_focus(Focus::Nav);
            }
        }
        ContextTarget::Composer | ContextTarget::Global => {}
    }
    let menu = app.build_context_menu(ctx, (column, row), ui);
    ui.push_overlay(Overlay::context_menu(menu));
}
