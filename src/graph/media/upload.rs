use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::helpers::extract_etag_guid;
use crate::{
    graph::client::GraphClient,
    models::{ConversationTarget, MessageItem, OutgoingMessage, UploadedReferenceAttachment},
};

const SMALL_UPLOAD_LIMIT: u64 = 4 * 1024 * 1024; // 4 MiB
const UPLOAD_CHUNK_SIZE: usize = 3_276_800; // 3.2 MiB (10 * 320 KiB)

/// Query appended to small-file `PUT …:/content` uploads so a second upload of the same
/// name creates a new driveItem instead of silently replacing the earlier file (the
/// large-file upload session already sends `"rename"` in its body).
const UPLOAD_CONFLICT_QUERY: &str = "?@microsoft.graph.conflictBehavior=rename";

#[derive(Debug, Deserialize)]
struct DriveParentReference {
    #[serde(rename = "driveId", default)]
    drive_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DriveItem {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(rename = "eTag", default)]
    e_tag: Option<String>,
    #[serde(rename = "webUrl", default)]
    web_url: Option<String>,
    #[serde(rename = "webDavUrl", default)]
    web_dav_url: Option<String>,
    #[serde(rename = "parentReference", default)]
    parent_reference: Option<DriveParentReference>,
}

#[derive(Debug, Deserialize)]
struct UploadSessionResponse {
    #[serde(rename = "uploadUrl")]
    upload_url: String,
}

#[derive(Debug, Deserialize)]
struct SharingLinkInfo {
    #[serde(rename = "webUrl", default)]
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateLinkResponse {
    #[serde(default)]
    link: Option<SharingLinkInfo>,
    #[serde(rename = "webUrl", default)]
    web_url: Option<String>,
}

impl GraphClient {
    /// Uploads a local file to the appropriate backing store:
    /// - `Chat` -> `/me/drive/root:/Microsoft Teams Chat Files/{name}:/content` (or upload session > 4 MiB) + sharing link
    /// - `Channel` -> `/teams/{id}/channels/{id}/filesFolder` -> `/drives/{drive_id}/items/{folder_id}:/{name}:/content`
    pub async fn upload_reference_file(
        &self,
        target: &ConversationTarget,
        local_path: &Path,
    ) -> Result<UploadedReferenceAttachment> {
        let meta = tokio::fs::metadata(local_path)
            .await
            .with_context(|| format!("File to upload not found: {}", local_path.display()))?;
        if !meta.is_file() {
            bail!(
                "Only regular files can be uploaded: {}",
                local_path.display()
            );
        }
        let size = meta.len();
        let file_name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Invalid file name: {}", local_path.display()))?
            .to_string();
        let encoded_name = urlencoding::encode(&file_name);

        match target {
            ConversationTarget::Chat { .. } => {
                let content_path = chat_upload_content_path(&file_name);
                let session_path = format!(
                    "/me/drive/root:/Microsoft%20Teams%20Chat%20Files/{encoded_name}:/createUploadSession"
                );
                let drive_item = self
                    .upload_drive_item(local_path, &file_name, size, &content_path, &session_path)
                    .await?;

                let att_id = extract_etag_guid(drive_item.e_tag.as_deref());
                let link_path = format!(
                    "/me/drive/items/{}/createLink",
                    urlencoding::encode(&drive_item.id)
                );
                let link_body = serde_json::json!({
                    "type": "view",
                    "scope": "organization"
                });
                let shared_url = match self
                    .post_json::<_, CreateLinkResponse>(&link_path, &link_body)
                    .await
                {
                    Ok(resp) => resp
                        .link
                        .and_then(|l| l.web_url)
                        .or(resp.web_url)
                        .filter(|s| !s.trim().is_empty()),
                    Err(_) => None,
                };

                let content_url = shared_url
                    .or(drive_item.web_dav_url)
                    .or(drive_item.web_url)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow!("Failed to obtain share URL for uploaded file."))?;

                Ok(UploadedReferenceAttachment {
                    id: att_id,
                    name: drive_item.name.unwrap_or(file_name),
                    content_url,
                    size: drive_item.size.unwrap_or(size),
                    drive_item_id: Some(drive_item.id),
                })
            }
            ConversationTarget::Channel {
                team_id,
                channel_id,
            } => {
                let folder_path = format!(
                    "/teams/{}/channels/{}/filesFolder",
                    urlencoding::encode(team_id),
                    urlencoding::encode(channel_id)
                );
                let folder: DriveItem = self.get_json(&folder_path).await?;
                let drive_id = folder
                    .parent_reference
                    .and_then(|p| p.drive_id)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow!("Missing driveId on channel filesFolder."))?;

                let content_path = channel_upload_content_path(&drive_id, &folder.id, &file_name);
                let session_path = format!(
                    "/drives/{}/items/{}:/{encoded_name}:/createUploadSession",
                    urlencoding::encode(&drive_id),
                    urlencoding::encode(&folder.id)
                );
                let drive_item = self
                    .upload_drive_item(local_path, &file_name, size, &content_path, &session_path)
                    .await?;

                let att_id = extract_etag_guid(drive_item.e_tag.as_deref());
                let content_url = drive_item
                    .web_dav_url
                    .or(drive_item.web_url)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow!("Missing webDavUrl/webUrl for uploaded channel file.")
                    })?;

                Ok(UploadedReferenceAttachment {
                    id: att_id,
                    name: drive_item.name.unwrap_or(file_name),
                    content_url,
                    size: drive_item.size.unwrap_or(size),
                    drive_item_id: Some(drive_item.id),
                })
            }
        }
    }

    async fn upload_drive_item(
        &self,
        local_path: &Path,
        file_name: &str,
        size: u64,
        content_path: &str,
        session_path: &str,
    ) -> Result<DriveItem> {
        if size <= SMALL_UPLOAD_LIMIT {
            let bytes = tokio::fs::read(local_path)
                .await
                .with_context(|| format!("Failed to read file: {}", local_path.display()))?;
            return self
                .put_bytes(content_path, bytes, Some("application/octet-stream"))
                .await;
        }

        let session_req = serde_json::json!({
            "item": {
                "@microsoft.graph.conflictBehavior": "rename",
                "name": file_name
            }
        });
        let session: UploadSessionResponse = self.post_json(session_path, &session_req).await?;

        let mut file = tokio::fs::File::open(local_path)
            .await
            .with_context(|| format!("Failed to open large file: {}", local_path.display()))?;
        let mut offset: u64 = 0;
        let mut buf = vec![0u8; UPLOAD_CHUNK_SIZE];

        loop {
            let mut filled = 0usize;
            while filled < UPLOAD_CHUNK_SIZE {
                let n = file.read(&mut buf[filled..]).await?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                bail!("Upload session reached EOF without a completion response.");
            }

            let end_inclusive = offset + (filled as u64) - 1;
            let (_status, val) = self
                .put_upload_chunk(
                    &session.upload_url,
                    &buf[..filled],
                    offset,
                    end_inclusive,
                    size,
                )
                .await?;
            offset += filled as u64;

            if val.get("id").is_some() {
                let item: DriveItem = serde_json::from_value(val)
                    .context("Failed to deserialize DriveItem on upload session completion")?;
                return Ok(item);
            }
            if offset >= size {
                bail!("Did not receive DriveItem metadata after upload completed.");
            }
        }
    }

    /// High-level helper: uploads `local_path` and sends it with an optional caption (and optional `thread_root_id` in channels).
    pub async fn send_file(
        &self,
        target: &ConversationTarget,
        local_path: &Path,
        caption_html: Option<&str>,
        thread_root_id: Option<&str>,
    ) -> Result<MessageItem> {
        let att = self.upload_reference_file(target, local_path).await?;
        let body_html = match caption_html.map(str::trim).filter(|s| !s.is_empty()) {
            Some(caption) => format!("{caption}<br><attachment id=\"{}\"></attachment>", att.id),
            None => format!("<attachment id=\"{}\"></attachment>", att.id),
        };
        let outgoing = OutgoingMessage {
            body_html,
            attachments: vec![att],
            ..Default::default()
        };
        if let Some(root_id) = thread_root_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.reply_message(target, root_id, &outgoing).await
        } else {
            self.send_message(target, &outgoing).await
        }
    }
}

pub(crate) fn chat_upload_content_path(file_name: &str) -> String {
    format!(
        "/me/drive/root:/Microsoft%20Teams%20Chat%20Files/{}:/content{UPLOAD_CONFLICT_QUERY}",
        urlencoding::encode(file_name)
    )
}

pub(crate) fn channel_upload_content_path(
    drive_id: &str,
    folder_id: &str,
    file_name: &str,
) -> String {
    format!(
        "/drives/{}/items/{}:/{}:/content{UPLOAD_CONFLICT_QUERY}",
        urlencoding::encode(drive_id),
        urlencoding::encode(folder_id),
        urlencoding::encode(file_name)
    )
}
