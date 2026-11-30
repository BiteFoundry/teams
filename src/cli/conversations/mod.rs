//! Chat, team, channel, member, user directory, search, and presence CLI commands.

mod chats_teams;
mod directory;
mod presence;

pub(super) use self::chats_teams::{
    cmd_channels, cmd_chats, cmd_new_chat, cmd_teams, cmd_update_chat,
};
pub(crate) use self::chats_teams::{resolve_post_target, resolve_target, update_group_chat_topic};
pub(super) use self::directory::{cmd_members, cmd_search, cmd_users};
pub(crate) use self::directory::{members_page, refresh_members};
pub(super) use self::presence::cmd_presence;
pub(crate) use self::presence::{fetch_presence_after_set, normalize_presence_availability};
