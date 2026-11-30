//! Microsoft Graph v1.0 endpoints for User Profile, User Search, and 1:1 / Group / Meeting Chats.

mod mapping;
mod messages;
mod users;

#[cfg(test)]
mod tests;

pub(crate) use self::mapping::GraphConversationMember;
