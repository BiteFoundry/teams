//! Human-readable terminal formatting, compact JSON shaping, pagination, and error envelopes.

pub(crate) mod errors;
mod json_shape;
mod pagination;
mod terminal;

#[cfg(test)]
pub(crate) use self::errors::error_code_for_message;
pub(super) use self::errors::DetailedError;
pub(crate) use self::errors::{
    error_json, error_json_from_message, is_forbidden_error, wrap_graph_permission_error,
};
pub(crate) use self::json_shape::{
    finish_thread_value, read_messages_json, sent_ack_json, thread_json, users_search_json,
};
pub(crate) use self::pagination::{clamp_limit, fetch_stamp, paginate};
#[cfg(test)]
pub(crate) use self::terminal::format_conversation_ansi;
#[cfg(test)]
pub(super) use self::terminal::format_message_line;
pub(super) use self::terminal::{
    format_full_args, format_unix_ts, print_channels_output, print_chats_output, print_read_output,
    print_teams_output, print_thread_output, truncate_single_line, PostOutput, ReadOutput,
};
