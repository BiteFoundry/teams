//! Async UI message router (`handle_ui_msg`) decomposed into domain handlers.

mod chat;
mod media_search;
mod sync;

use super::{AppState, UiMsg, UiState};

impl AppState {
    pub fn handle_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            msg @ (UiMsg::BootstrapDone { .. }
            | UiMsg::PeerPresencesLoaded(_)
            | UiMsg::OlderChatsLoaded { .. }
            | UiMsg::OlderChatsFailed
            | UiMsg::PresenceUpdated(_)
            | UiMsg::DaemonAttached { .. }
            | UiMsg::DaemonDetached
            | UiMsg::StartLocalBootstrap
            | UiMsg::ProfileLoaded { .. }
            | UiMsg::TaskDone { .. }) => self.handle_sync_ui_msg(ui, msg),
            msg @ (UiMsg::MessagesLoaded { .. }
            | UiMsg::ReadStateFinished { .. }
            | UiMsg::HistoryLoadFailed { .. }
            | UiMsg::MembersLoaded { .. }
            | UiMsg::OlderMessagesLoaded { .. }
            | UiMsg::OlderMessagesFailed { .. }
            | UiMsg::ThreadLoaded { .. }
            | UiMsg::ThreadLoadFailed { .. }
            | UiMsg::MessageSent { .. }
            | UiMsg::MessageSendFailed { .. }
            | UiMsg::AttachmentSent { .. }
            | UiMsg::MessageDeleted { .. }
            | UiMsg::ReactionUpdated { .. }
            | UiMsg::ChatCreated(_)) => self.handle_chat_ui_msg(ui, msg),
            msg @ (UiMsg::ClipboardImageEncoded { .. }
            | UiMsg::SearchResults { .. }
            | UiMsg::UserSearchResults { .. }
            | UiMsg::ImageDecoded { .. }
            | UiMsg::ImageBytesFetched { .. }
            | UiMsg::ImageDecodeFailed { .. }
            | UiMsg::ImageAutoRoutedToHtml { .. }
            | UiMsg::HtmlAttachmentLoaded { .. }
            | UiMsg::HtmlServed { .. }) => self.handle_media_search_ui_msg(ui, msg),
            UiMsg::AttachmentDownloaded(_) | UiMsg::UpdateChecked(_) => {}
        }
    }
}
