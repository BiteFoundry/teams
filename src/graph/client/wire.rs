use serde::Deserialize;

use crate::models::UserProfile;

#[derive(Debug, Deserialize)]
pub(crate) struct GraphUser {
    pub id: String,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub mail: Option<String>,
    #[serde(rename = "userPrincipalName", default)]
    pub user_principal_name: Option<String>,
}

impl From<GraphUser> for UserProfile {
    fn from(u: GraphUser) -> Self {
        let fallback_name = u
            .user_principal_name
            .clone()
            .or_else(|| u.mail.clone())
            .unwrap_or_else(|| u.id.clone());
        Self {
            id: u.id,
            display_name: u
                .display_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_name),
            mail: u.mail,
            user_principal_name: u.user_principal_name,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphIdentity {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphIdentitySet {
    #[serde(default)]
    pub user: Option<GraphIdentity>,
    #[serde(default)]
    pub application: Option<GraphIdentity>,
    #[serde(default)]
    pub device: Option<GraphIdentity>,
}

impl GraphIdentitySet {
    pub fn primary_id(&self) -> Option<&str> {
        self.user
            .as_ref()
            .and_then(|u| u.id.as_deref())
            .or_else(|| self.application.as_ref().and_then(|a| a.id.as_deref()))
            .or_else(|| self.device.as_ref().and_then(|d| d.id.as_deref()))
            .filter(|s| !s.trim().is_empty())
    }

    pub fn primary_name(&self) -> Option<&str> {
        self.user
            .as_ref()
            .and_then(|u| u.display_name.as_deref())
            .or_else(|| {
                self.application
                    .as_ref()
                    .and_then(|a| a.display_name.as_deref())
            })
            .or_else(|| self.device.as_ref().and_then(|d| d.display_name.as_deref()))
            .filter(|s| !s.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphItemBody {
    #[serde(rename = "contentType", default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphAttachment {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "contentType", default)]
    pub content_type: Option<String>,
    #[serde(rename = "contentUrl", default)]
    pub content_url: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub content: Option<serde_json::Value>,
    #[serde(rename = "thumbnailUrl", default)]
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphMention {
    #[serde(default)]
    pub id: i32,
    #[serde(rename = "mentionText", default)]
    pub mention_text: Option<String>,
    #[serde(default)]
    pub mentioned: Option<GraphIdentitySet>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphReaction {
    #[serde(rename = "reactionType", default)]
    pub reaction_type: String,
    #[serde(default)]
    pub user: Option<GraphIdentitySet>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct GraphChatMessage {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(rename = "replyToId", default)]
    pub reply_to_id: Option<String>,
    #[serde(rename = "messageType", default)]
    pub message_type: Option<String>,
    #[serde(rename = "createdDateTime", default)]
    pub created_date_time: Option<String>,
    #[serde(rename = "lastModifiedDateTime", default)]
    pub last_modified_date_time: Option<String>,
    #[serde(rename = "deletedDateTime", default)]
    pub deleted_date_time: Option<String>,
    #[serde(rename = "@removed", default)]
    pub removed: Option<serde_json::Value>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub importance: Option<String>,
    #[serde(rename = "webUrl", default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub from: Option<GraphIdentitySet>,
    #[serde(default)]
    pub body: Option<GraphItemBody>,
    #[serde(default)]
    pub attachments: Vec<GraphAttachment>,
    #[serde(default)]
    pub mentions: Vec<GraphMention>,
    #[serde(default)]
    pub reactions: Vec<GraphReaction>,
    #[serde(default)]
    pub replies: Option<Vec<serde_json::Value>>,
    #[serde(rename = "eventDetail", default)]
    pub event_detail: Option<serde_json::Value>,
}
