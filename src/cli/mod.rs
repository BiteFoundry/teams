//! `teams` CLI parser, command dispatcher, and shared domain helpers for CLI/HTTP/MCP.

mod args;
mod auth;
mod conversations;
pub(crate) mod format;
mod history;
mod messages;
mod preview;
mod runtime;
mod sync_export;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use anyhow::Result;
use bitefoundry_runtime::read_text_input;

use crate::{
    auth::LoginOptions,
    config::{AppConfig, Persona},
    serve::{self, ServeOptions},
};

pub use self::args::{Cli, Command, DaemonCommand};
pub(crate) use self::{
    conversations::{
        fetch_presence_after_set, members_page, normalize_presence_availability, refresh_members,
        resolve_post_target, resolve_target, update_group_chat_topic,
    },
    format::{
        clamp_limit, error_json, error_json_from_message, fetch_stamp, finish_thread_value,
        is_forbidden_error, paginate, read_messages_json, sent_ack_json, thread_json,
        users_search_json, wrap_graph_permission_error,
    },
    history::{
        build_quote_reply, download_message_attachment, edit_sent_message, ensure_mentions_used,
        hydrate_message_attachments, image_mime_for_path, normalize_reaction, parse_mention_spec,
        read_conversation_messages, read_conversation_messages_offline, read_thread,
        read_thread_offline, resolve_before_cursor, send_file_or_inline, thread_cache_miss,
        MessageEdit,
    },
    runtime::{
        chats_cache_satisfies_limit, open_runtime, record_chats_list_cursor, record_cli_sync_cursor,
    },
};

use self::{
    auth::{cmd_doctor, cmd_login, cmd_logout, cmd_tui, cmd_update, cmd_whoami},
    conversations::{
        cmd_channels, cmd_chats, cmd_members, cmd_new_chat, cmd_presence, cmd_search, cmd_teams,
        cmd_update_chat, cmd_users,
    },
    format::{format_full_args, PostOutput, ReadOutput},
    messages::{
        cmd_delete, cmd_download, cmd_edit, cmd_react, cmd_read, cmd_reply, cmd_send,
        cmd_send_file, cmd_thread_with_cache,
    },
    preview::{cmd_preview_local_file, cmd_preview_teams},
    runtime::dispatch_daemon_command,
    sync_export::{cmd_export, cmd_sync},
};

const DELETE_JSON_REQUIRES_YES: &str = "Deleting with --json requires passing --yes.";

/// Reads a message body given inline or with `--body-file` (`-` = stdin). A lone `-` in the
/// body slot reads stdin too; any other text, `- item` lists included, is used as given.
fn read_body(inline: Option<String>, file: Option<PathBuf>) -> Result<Option<String>> {
    if inline.as_deref() == Some("-") {
        return read_text_input(None, Some(Path::new("-")));
    }
    read_text_input(inline.as_deref(), file.as_deref())
}

/// Synchronously handles `--help`, `-h`, `--version`, `-V`, and `help` before Tokio/rustls/Keyring/SQLite init.
pub fn try_fast_help_or_version() -> Option<Result<()>> {
    try_fast_help_or_version_from(std::env::args_os(), Persona::detect())
}

fn try_fast_help_or_version_from<I, S>(args: I, persona: Persona) -> Option<Result<()>>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString> + Clone,
{
    let raw: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
    if !bitefoundry_runtime::cli::has_help_or_version_flag(&raw) {
        return None;
    }

    let err = match persona {
        Persona::Teams => Cli::try_parse_from(&raw).err()?,
    };
    if matches!(
        err.kind(),
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
    ) {
        let _ = err.print();
        return Some(Ok(()));
    }
    None
}

pub async fn run_from_env() -> Result<()> {
    let persona = Persona::detect();
    let cli = Cli::parse();
    let json = cli.command.as_ref().is_some_and(Command::json_output);
    let mut cfg = AppConfig::load();
    match Box::pin(dispatch_command(
        &mut cfg,
        persona,
        cli.theme.as_deref(),
        cli.no_nerd_fonts,
        cli.command,
    ))
    .await
    {
        Ok(()) => Ok(()),
        Err(err) => {
            if json {
                println!("{}", error_json(&err));
            }
            Err(err)
        }
    }
}

async fn dispatch_command(
    cfg: &mut AppConfig,
    persona: Persona,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    command: Option<Command>,
) -> Result<()> {
    let Some(command) = command else {
        return Box::pin(cmd_tui(cfg, persona, theme_override, no_nerd_fonts)).await;
    };
    match command {
        cmd @ (Command::Login { .. }
        | Command::Logout { .. }
        | Command::Whoami { .. }
        | Command::Doctor { .. }
        | Command::Update { .. }
        | Command::Tui
        | Command::Serve { .. }
        | Command::Mcp { .. }
        | Command::Daemon { .. }) => {
            Box::pin(dispatch_auth_and_app_command(
                cfg,
                persona,
                theme_override,
                no_nerd_fonts,
                cmd,
            ))
            .await
        }
        cmd @ (Command::Chats { .. }
        | Command::NewChat { .. }
        | Command::UpdateChat { .. }
        | Command::Teams { .. }
        | Command::Channels { .. }
        | Command::Members { .. }
        | Command::Users { .. }
        | Command::Search { .. }
        | Command::Presence { .. }) => Box::pin(dispatch_conversation_command(cfg, cmd)).await,
        cmd @ (Command::Read { .. }
        | Command::Thread { .. }
        | Command::Send { .. }
        | Command::Reply { .. }
        | Command::SendFile { .. }) => {
            Box::pin(dispatch_read_and_send_command(cfg, theme_override, cmd)).await
        }
        cmd @ (Command::Download { .. }
        | Command::React { .. }
        | Command::Edit { .. }
        | Command::Delete { .. }) => Box::pin(dispatch_message_action_command(cfg, cmd)).await,
        cmd @ (Command::Sync { .. }
        | Command::Export { .. }
        | Command::Preview { .. }
        | Command::PreviewFile { .. }) => {
            Box::pin(dispatch_sync_and_preview_command(cfg, cmd)).await
        }
    }
}

async fn dispatch_auth_and_app_command(
    cfg: &mut AppConfig,
    persona: Persona,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    command: Command,
) -> Result<()> {
    match command {
        Command::Login {
            client_id,
            tenant_id,
            device_code,
            client_secret,
            token,
            port,
            json,
        } => {
            Box::pin(cmd_login(
                cfg,
                LoginOptions {
                    client_id,
                    tenant_id,
                    device_code,
                    client_secret,
                    access_token: token,
                    port,
                },
                json,
            ))
            .await
        }
        Command::Logout { json } => Box::pin(cmd_logout(cfg, json)).await,
        Command::Whoami { json } => Box::pin(cmd_whoami(cfg, persona, json)).await,
        Command::Doctor { probe, json } => Box::pin(cmd_doctor(cfg, persona, probe, json)).await,
        Command::Update {
            check,
            force,
            repo,
            json,
        } => Box::pin(cmd_update(cfg, check, force, repo.as_deref(), json)).await,
        Command::Tui => Box::pin(cmd_tui(cfg, persona, theme_override, no_nerd_fonts)).await,
        Command::Serve {
            bind,
            port,
            token,
            allow_keyless,
            cors_origin,
            mcp_allow_write,
            mcp_max_output_chars,
        } => {
            let (_auth, graph, storage) = Box::pin(open_runtime(cfg, false)).await?;
            Box::pin(serve::run(
                cfg.clone(),
                graph,
                storage,
                ServeOptions {
                    bind,
                    port,
                    token,
                    allow_keyless,
                    cors_origins: cors_origin,
                    mcp_allow_write,
                    mcp_max_output_chars,
                },
            ))
            .await
        }
        Command::Mcp {
            read_only,
            max_output_chars,
        } => Box::pin(crate::mcp::run(cfg.clone(), read_only, max_output_chars)).await,
        Command::Daemon { command } => Box::pin(dispatch_daemon_command(cfg, command)).await,
        _ => unreachable!(),
    }
}

async fn dispatch_conversation_command(cfg: &AppConfig, command: Command) -> Result<()> {
    match command {
        Command::Chats {
            limit,
            refresh,
            cached,
            json,
        } => Box::pin(cmd_chats(cfg, limit, refresh, cached, json)).await,
        Command::NewChat {
            to,
            topic,
            message,
            body_file,
            json,
        } => {
            let message = read_text_input(message.as_deref(), body_file.as_deref())?;
            Box::pin(cmd_new_chat(cfg, to, topic, message, json)).await
        }
        Command::UpdateChat {
            target,
            topic,
            json,
        } => Box::pin(cmd_update_chat(cfg, &target, &topic, json)).await,
        Command::Teams {
            limit,
            cursor,
            refresh,
            cached,
            json,
        } => {
            Box::pin(cmd_teams(
                cfg,
                limit,
                cursor.as_deref(),
                refresh,
                cached,
                json,
            ))
            .await
        }
        Command::Channels {
            team_query,
            limit,
            cursor,
            refresh,
            cached,
            json,
        } => {
            Box::pin(cmd_channels(
                cfg,
                &team_query,
                limit,
                cursor.as_deref(),
                refresh,
                cached,
                json,
            ))
            .await
        }
        Command::Members {
            target,
            limit,
            cursor,
            offline,
            json,
        } => {
            Box::pin(cmd_members(
                cfg,
                &target,
                limit,
                cursor.as_deref(),
                offline,
                json,
            ))
            .await
        }
        Command::Users { query, limit, json } => {
            Box::pin(cmd_users(cfg, &query, limit, json)).await
        }
        Command::Search {
            query,
            target,
            limit,
            json,
        } => Box::pin(cmd_search(cfg, &query, target.as_deref(), limit, json)).await,
        Command::Presence {
            set,
            activity,
            expiration_mins,
            json,
        } => {
            Box::pin(cmd_presence(
                cfg,
                set.as_deref(),
                activity.as_deref(),
                expiration_mins,
                json,
            ))
            .await
        }
        _ => unreachable!(),
    }
}

async fn dispatch_read_and_send_command(
    cfg: &AppConfig,
    theme_override: Option<&str>,
    command: Command,
) -> Result<()> {
    match command {
        Command::Read {
            target,
            limit,
            before,
            thread,
            offline,
            cached,
            json,
            compact: _,
            full,
            print,
            pager,
        } => {
            let full_args = format_full_args(limit, before.as_deref(), offline);
            Box::pin(cmd_read(
                cfg,
                &target,
                limit,
                before.as_deref(),
                thread.as_deref(),
                offline,
                cached,
                ReadOutput {
                    json,
                    compact: !full,
                    full_args,
                    print_ansi: print || pager,
                    use_pager: pager,
                    theme_override: theme_override.map(ToOwned::to_owned),
                },
            ))
            .await
        }
        Command::Thread {
            channel_target,
            root_msg_id,
            limit,
            offline,
            json,
            compact: _,
            full,
            print,
            pager,
        } => {
            let full_args = format_full_args(limit, None, offline);
            Box::pin(cmd_thread_with_cache(
                cfg,
                &channel_target,
                &root_msg_id,
                limit,
                offline,
                false,
                ReadOutput {
                    json,
                    compact: !full,
                    full_args,
                    print_ansi: print || pager,
                    use_pager: pager,
                    theme_override: theme_override.map(ToOwned::to_owned),
                },
            ))
            .await
        }
        Command::Send {
            target,
            markdown,
            body_file,
            subject,
            mention,
            important,
            json,
            full,
        } => {
            let markdown = read_body(markdown, body_file)?.unwrap_or_default();
            Box::pin(cmd_send(
                cfg,
                &target,
                &markdown,
                subject,
                &mention,
                important,
                PostOutput { json, full },
            ))
            .await
        }
        Command::Reply {
            target,
            msg_id,
            markdown,
            body_file,
            mention,
            important,
            json,
            full,
        } => {
            let markdown = read_body(markdown, body_file)?.unwrap_or_default();
            Box::pin(cmd_reply(
                cfg,
                &target,
                &msg_id,
                &markdown,
                &mention,
                important,
                PostOutput { json, full },
            ))
            .await
        }
        Command::SendFile {
            target,
            path,
            caption,
            body_file,
            thread,
            inline,
            json,
            full,
        } => {
            let caption = read_text_input(caption.as_deref(), body_file.as_deref())?;
            Box::pin(cmd_send_file(
                cfg,
                &target,
                &path,
                caption.as_deref(),
                thread.as_deref(),
                inline,
                PostOutput { json, full },
            ))
            .await
        }
        _ => unreachable!(),
    }
}

async fn dispatch_message_action_command(cfg: &AppConfig, command: Command) -> Result<()> {
    match command {
        Command::Download {
            target,
            msg_id,
            index,
            thread,
            out,
            json,
        } => {
            Box::pin(cmd_download(
                cfg,
                &target,
                &msg_id,
                index,
                thread.as_deref(),
                out.as_deref(),
                json,
            ))
            .await
        }
        Command::React {
            target,
            msg_id,
            reaction,
            off,
            thread,
            json,
        } => {
            Box::pin(cmd_react(
                cfg,
                &target,
                &msg_id,
                &reaction,
                !off,
                thread.as_deref(),
                json,
            ))
            .await
        }
        Command::Edit {
            target,
            msg_id,
            new_markdown,
            body_file,
            find,
            replace,
            subject,
            thread,
            if_match,
            json,
        } => {
            let new_markdown = read_body(new_markdown, body_file)?;
            let edit = MessageEdit::from_args(
                new_markdown.as_deref(),
                find.as_deref(),
                replace.as_deref(),
                subject.as_deref(),
            )?;
            Box::pin(cmd_edit(
                cfg,
                &target,
                &msg_id,
                edit,
                thread.as_deref(),
                if_match.as_deref(),
                json,
            ))
            .await
        }
        Command::Delete {
            target,
            msg_id,
            thread,
            yes,
            json,
        } => {
            Box::pin(cmd_delete(
                cfg,
                &target,
                &msg_id,
                thread.as_deref(),
                yes,
                json,
            ))
            .await
        }
        _ => unreachable!(),
    }
}

async fn dispatch_sync_and_preview_command(cfg: &AppConfig, command: Command) -> Result<()> {
    match command {
        Command::Sync {
            target,
            chats,
            depth,
            json,
        } => Box::pin(cmd_sync(cfg, target.as_deref(), chats, depth, json)).await,
        Command::Export {
            target,
            format,
            include_threads,
            limit,
            offline,
            out,
        } => {
            Box::pin(cmd_export(
                cfg,
                &target,
                &format,
                include_threads,
                limit,
                offline,
                out.as_deref(),
            ))
            .await
        }
        Command::Preview {
            target,
            msg_id,
            attachment,
            thread,
            file,
            cols,
            rows,
            protocol,
        } => {
            Box::pin(cmd_preview_teams(
                cfg,
                target.as_deref(),
                msg_id.as_deref(),
                attachment.as_deref(),
                thread.as_deref(),
                file.as_deref(),
                cols,
                rows,
                protocol.as_deref(),
            ))
            .await
        }
        Command::PreviewFile {
            path,
            cols,
            rows,
            protocol,
        } => cmd_preview_local_file(cfg, &path, cols, rows, protocol.as_deref()),
        _ => unreachable!(),
    }
}
