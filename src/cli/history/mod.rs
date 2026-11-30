//! Shared message history, thread loading, editing, mentions, and attachment domain helpers.

mod edit_and_media;
mod reader;
mod threads;

pub(crate) use self::edit_and_media::{
    build_quote_reply, download_message_attachment, edit_sent_message, ensure_mentions_used,
    find_message_with_fallback, image_mime_for_path, normalize_reaction, parse_mention_spec,
    parse_mentions_cli, send_file_or_inline, MessageEdit,
};
pub(crate) use self::reader::{
    hydrate_message_attachments, hydrate_messages_attachments, read_conversation_messages,
    read_conversation_messages_offline, resolve_before_cursor, ReadMessagesResult,
};
pub(crate) use self::threads::{read_thread, read_thread_offline, thread_cache_miss};
