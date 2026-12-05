//! MCP tool argument validation and Teams-specific typed argument extractors
//! backed by [`bitefoundry_mcp::Args`].

pub(super) use bitefoundry_mcp::Args;
use bitefoundry_mcp::McpError;
use serde_json::Value;

use crate::{cli, models::MentionInfo};

use super::context::format_error;

pub(super) fn err_msg(err: McpError) -> String {
    match err {
        McpError::InvalidParams(msg) => msg,
        other => other.to_string(),
    }
}

pub(super) fn validate_tool_args(name: &str, arguments: &Value) -> Result<(), String> {
    let args = Args::new(arguments).map_err(err_msg)?;

    match name {
        "list_chats" => {
            args.reject_unknown(&["refresh", "limit"])
                .map_err(err_msg)?;
            args.optional_bool("refresh").map_err(err_msg)?;
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
        }
        "create_chat" => {
            args.reject_unknown(&["members", "topic"])
                .map_err(err_msg)?;
            args.required_str_array("members").map_err(err_msg)?;
            args.optional_str("topic").map_err(err_msg)?;
        }
        "update_chat" => {
            args.reject_unknown(&["target", "topic"]).map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_text("topic").map_err(err_msg)?;
        }
        "list_teams_channels" => {
            args.reject_unknown(&["refresh", "limit", "cursor"])
                .map_err(err_msg)?;
            let refresh = args
                .optional_bool("refresh")
                .map_err(err_msg)?
                .unwrap_or(false);
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
            let cursor = args.optional_str("cursor").map_err(err_msg)?;
            if refresh && cursor.is_some() {
                return Err("cursor cannot be combined with refresh".to_string());
            }
        }
        "get_messages" => {
            args.reject_unknown(&["target", "limit", "before", "offline", "compact"])
                .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
            args.optional_str("before").map_err(err_msg)?;
            args.optional_bool("offline").map_err(err_msg)?;
            args.optional_bool("compact").map_err(err_msg)?;
        }
        "get_thread" => {
            args.reject_unknown(&["target", "root_msg_id", "limit", "offline", "compact"])
                .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("root_msg_id").map_err(err_msg)?;
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
            args.optional_bool("offline").map_err(err_msg)?;
            args.optional_bool("compact").map_err(err_msg)?;
        }
        "send_message" => {
            args.reject_unknown(&[
                "target",
                "markdown",
                "subject",
                "mentions",
                "important",
                "compact",
            ])
            .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_text("markdown").map_err(err_msg)?;
            args.optional_str("subject").map_err(err_msg)?;
            optional_mentions(&args, "mentions")?;
            args.optional_bool("important").map_err(err_msg)?;
            args.optional_bool("compact").map_err(err_msg)?;
        }
        "reply_message" => {
            args.reject_unknown(&[
                "target",
                "msg_id",
                "markdown",
                "mentions",
                "important",
                "compact",
            ])
            .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("msg_id").map_err(err_msg)?;
            args.required_text("markdown").map_err(err_msg)?;
            optional_mentions(&args, "mentions")?;
            args.optional_bool("important").map_err(err_msg)?;
            args.optional_bool("compact").map_err(err_msg)?;
        }
        "send_file" => {
            args.reject_unknown(&[
                "target",
                "path",
                "caption",
                "thread_root_id",
                "inline",
                "compact",
            ])
            .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("path").map_err(err_msg)?;
            args.optional_str("caption").map_err(err_msg)?;
            args.optional_str("thread_root_id").map_err(err_msg)?;
            args.optional_bool("inline").map_err(err_msg)?;
            args.optional_bool("compact").map_err(err_msg)?;
        }
        "download_attachment" => {
            args.reject_unknown(&["target", "msg_id", "index", "out_dir", "thread_root_id"])
                .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("msg_id").map_err(err_msg)?;
            args.optional_usize("index").map_err(err_msg)?;
            args.optional_str("out_dir").map_err(err_msg)?;
            args.optional_str("thread_root_id").map_err(err_msg)?;
        }
        "edit_message" => {
            args.reject_unknown(&[
                "target",
                "msg_id",
                "markdown",
                "find",
                "replace",
                "subject",
                "thread_root_id",
                "if_match",
            ])
            .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("msg_id").map_err(err_msg)?;
            message_edit(&args)?;
            args.optional_str("thread_root_id").map_err(err_msg)?;
            args.optional_str("if_match").map_err(err_msg)?;
        }
        "delete_message" => {
            args.reject_unknown(&["target", "msg_id", "confirm", "thread_root_id"])
                .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.required_str("msg_id").map_err(err_msg)?;
            args.required_true("confirm").map_err(err_msg)?;
            args.optional_str("thread_root_id").map_err(err_msg)?;
        }
        "search_messages" => {
            args.reject_unknown(&["query", "target", "limit"])
                .map_err(err_msg)?;
            args.required_str("query").map_err(err_msg)?;
            args.optional_str("target").map_err(err_msg)?;
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
        }
        "list_members" => {
            args.reject_unknown(&["target", "limit", "cursor", "offline"])
                .map_err(err_msg)?;
            args.required_str("target").map_err(err_msg)?;
            args.bounded_usize("limit", 50, 1, 1_000).map_err(err_msg)?;
            args.optional_str("cursor").map_err(err_msg)?;
            args.optional_bool("offline").map_err(err_msg)?;
        }
        "search_users" => {
            args.reject_unknown(&["query", "limit"]).map_err(err_msg)?;
            args.required_str("query").map_err(err_msg)?;
            args.bounded_usize("limit", 10, 1, 1_000).map_err(err_msg)?;
        }
        "get_presence" => {
            args.reject_unknown(&["user_ids"]).map_err(err_msg)?;
            args.optional_str_array("user_ids").map_err(err_msg)?;
        }
        other => return Err(format!("unknown tool: {other}")),
    }

    Ok(())
}

pub(super) fn message_edit<'a>(args: &Args<'a>) -> Result<cli::MessageEdit<'a>, String> {
    let text = |key| match args.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    };
    let subject = text("subject")?;
    if subject.is_some() && args.as_map().contains_key("thread_root_id") {
        return Err("Subject edits require a channel root post.".to_string());
    }
    cli::MessageEdit::from_args(text("markdown")?, text("find")?, text("replace")?, subject)
        .map_err(format_error)
}

pub(super) fn optional_mentions(args: &Args<'_>, key: &str) -> Result<Vec<MentionInfo>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                parse_mention_value(item, idx as i32).map_err(|e| format!("mentions[{idx}]: {e}"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be an array")),
    }
}

fn parse_mention_value(value: &Value, default_id: i32) -> Result<MentionInfo, String> {
    if let Some(spec) = value.as_str() {
        return cli::parse_mention_spec(spec, default_id).map_err(format_error);
    }

    let obj = value
        .as_object()
        .ok_or_else(|| "mention must be a string or object".to_string())?;
    let user_id = obj
        .get("user_id")
        .or_else(|| obj.get("userId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "mention.user_id must be a non-empty string".to_string())?;
    let display_name = obj
        .get("display_name")
        .or_else(|| obj.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "mention.display_name must be a non-empty string".to_string())?;
    let id = obj
        .get("id")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(default_id);

    Ok(MentionInfo {
        id,
        user_id: user_id.to_string(),
        display_name: display_name.to_string(),
    })
}
