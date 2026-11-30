//! Left navigation pane:
//! - Tab 0 (`Ctrl+1`): Chats (1:1 · Group · Meeting)
//! - Tab 1 (`Ctrl+2`): Teams / Channels
//! - Tab 2 (`Ctrl+3`): Activity (`@mentions`)

mod items;
mod render;
mod row;
#[cfg(test)]
mod tests;

use crate::models::ConversationKind;

pub use self::items::{build_nav_rows, nav_row_at, nav_row_count, nav_rows_cached};
pub use self::render::{draw, selection_offset};

pub const TAB_CHATS: usize = 0;
pub const TAB_TEAMS: usize = 1;
pub const TAB_ACTIVITY: usize = 2;
pub const TAB_COUNT: usize = 3;

pub const TAB_LABELS: [&str; TAB_COUNT] = ["Chats", "Teams", "Activity"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Chats = 0,
    Teams = 1,
    Activity = 2,
}

impl NavTab {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            TAB_TEAMS => Self::Teams,
            TAB_ACTIVITY => Self::Activity,
            _ => Self::Chats,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavRow {
    SectionHeader {
        label: &'static str,
    },
    Chat {
        conv_key: String,
        title: String,
        kind: ConversationKind,
        peer_user_id: Option<String>,
        unread: i32,
    },
    TeamHeader {
        team_id: String,
        display_name: String,
        collapsed: bool,
        channel_count: usize,
        unread: i32,
    },
    TeamChannel {
        conv_key: String,
        display_name: String,
        membership: ChannelMembership,
        unread: i32,
    },
    ActivityMention {
        conv_key: String,
        msg_id: String,
        parent_msg_id: Option<String>,
        author_name: String,
        preview: String,
        created_at: String,
    },
}

/// Who can see a channel, from Graph's `membershipType`; it picks the row's icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelMembership {
    Standard,
    Private,
    /// Shared with people outside the team, including channels another team shares in.
    Shared,
}

impl ChannelMembership {
    pub fn from_membership_type(membership_type: &str) -> Self {
        let kind = membership_type.trim();
        if kind.eq_ignore_ascii_case("standard") {
            Self::Standard
        } else if kind.eq_ignore_ascii_case("shared") {
            Self::Shared
        } else {
            Self::Private
        }
    }

    /// The icon cell drawn before the channel name.
    fn icon(self) -> &'static str {
        match self {
            Self::Standard => "  # ",
            Self::Private => "  🔒 ",
            Self::Shared => "  ⇄ ",
        }
    }
}

impl NavRow {
    pub fn is_selectable(&self) -> bool {
        !matches!(self, Self::SectionHeader { .. })
    }
}
