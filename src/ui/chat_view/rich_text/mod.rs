//! Rich block/span rendering, wrapping, mention matching, reactions, and date/time formatting.

mod blocks;
mod card;
mod format;
mod spans;

pub use self::blocks::render_rich_blocks;
pub(super) use self::blocks::render_rich_blocks_inner;
pub(super) use self::format::resolve_attachment_index;
pub use self::format::{
    format_date, format_date_key, format_time, hyperlinks_enabled, reaction_emoji, truncate,
};
#[cfg(test)]
pub(super) use self::spans::is_mention_for_me;
