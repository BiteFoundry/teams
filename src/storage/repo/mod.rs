//! Repository CRUD queries for conversations, teams, messages, threads, members, presences, and sync cursors.

mod conversations;
mod members;
mod message_upsert;
mod messages;
mod sync_cursors;
mod threads;

pub use conversations::{
    get_conversation, increment_conversation_unread, list_conversations, list_teams,
    mark_conversation_read, set_conversation_pinned, upsert_conversations, upsert_teams,
};
pub(crate) use conversations::{
    save_updated_chat_topic, upsert_conversations_with_null_topics, upsert_joined_teams_and_prune,
};
pub use members::{get_presences, list_members, replace_members, upsert_members, upsert_presences};
pub(crate) use message_upsert::upsert_message_batches_detailed;
pub use message_upsert::{
    upsert_messages, upsert_messages_detailed, upsert_messages_returning_changed_ids,
    UpsertMessagesOutcome,
};
pub use messages::{
    get_message, get_messages_by_ids, list_mentions_for_user, list_older_root_messages,
    list_root_messages, list_root_messages_from, list_thread_replies,
};
#[cfg(test)]
pub(crate) use messages::{mapped_message_rows, reset_mapped_message_rows};
pub(crate) use sync_cursors::{apply_channel_delta, save_history_cursor_if_deeper};
pub use sync_cursors::{delete_sync_cursor_with_link, get_sync_cursor, save_sync_cursor};
pub use threads::get_thread;
pub(crate) use threads::{get_fetched_thread, save_fetched_thread};

pub(crate) fn escape_like(input: &str) -> String {
    bitefoundry_sqlite::escape_like(input)
}
