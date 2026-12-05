use std::path::Path;

use anyhow::{anyhow, Context, Result};

use super::helpers::{
    create_unique_file, detect_downloaded_mime_and_image, encode_graph_share_token,
    filename_from_url, maybe_refine_hosted_image_extension,
};
use crate::{
    graph::client::{should_send_bearer, GraphClient, GRAPH_API_ERROR_PREFIX},
    models::{AttachmentInfo, DownloadedFile},
};

const MAX_IN_MEMORY_ATTACHMENT_BYTES: usize = 32 * 1024 * 1024; // 32 MiB

impl GraphClient {
    /// Downloads a reference attachment (via Graph `/shares/u!.../driveItem/content` or direct stream)
    /// or hosted inline content into `dest_dir`.
    pub async fn download_attachment(
        &self,
        attachment: &AttachmentInfo,
        dest_dir: &Path,
    ) -> Result<DownloadedFile> {
        let content_url = attachment
            .content_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Attachment has no content_url to download."))?;

        tokio::fs::create_dir_all(dest_dir).await.with_context(|| {
            format!(
                "Failed to create download directory: {}",
                dest_dir.display()
            )
        })?;

        let raw_name = attachment
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| filename_from_url(content_url))
            .unwrap_or_else(|| format!("attachment_{}", attachment.id));

        let safe_name = bitefoundry_runtime::sanitize_filename(&raw_name, "attachment");
        let (mut dest_path, file) =
            create_unique_file(dest_dir, &safe_name).with_context(|| {
                format!("Failed to create a download file in {}", dest_dir.display())
            })?;
        let mut file = tokio::fs::File::from_std(file);
        let mut final_name = dest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&safe_name)
            .to_string();

        let is_hosted = content_url.contains("/hostedContents/")
            || content_url.starts_with("hostedContents/")
            || attachment
                .content_type
                .eq_ignore_ascii_case("hostedContent");
        let fallback_bearer = should_send_bearer(&self.config.graph_base_url, content_url);

        let downloaded = if is_hosted {
            self.get_to_file(content_url, &mut file, fallback_bearer)
                .await
        } else {
            let share_token = encode_graph_share_token(content_url);
            let share_path = format!("/shares/{share_token}/driveItem/content");
            match self.get_to_file(&share_path, &mut file, true).await {
                Err(err) if !is_auth_or_forbidden_error(&err) => {
                    self.get_to_file(content_url, &mut file, fallback_bearer)
                        .await
                }
                other => other,
            }
        };
        drop(file);
        let bytes_written = match downloaded {
            Ok(n) => n,
            Err(err) => {
                let _ = tokio::fs::remove_file(&dest_path).await;
                return Err(err);
            }
        };

        if is_hosted {
            if let Some((new_path, new_name)) =
                maybe_refine_hosted_image_extension(&dest_path, dest_dir, &safe_name, &final_name)
                    .await
            {
                dest_path = new_path;
                final_name = new_name;
            }
        }

        let abs_path = if dest_path.is_absolute() {
            dest_path
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(&dest_path)
        } else {
            dest_path
        };

        let (mime_type, is_image) =
            detect_downloaded_mime_and_image(&abs_path, &final_name, &attachment.content_type)
                .await;

        Ok(DownloadedFile {
            path: abs_path,
            file_name: final_name,
            bytes_written,
            mime_type,
            is_image,
        })
    }

    pub async fn download_hosted_bytes(&self, hosted_url: &str) -> Result<Vec<u8>> {
        if let Some((_, bytes)) = try_decode_data_image_url(hosted_url)? {
            return Ok(bytes);
        }
        let use_bearer = should_send_bearer(&self.config.graph_base_url, hosted_url);
        self.get_bytes_with_limit(hosted_url, use_bearer, MAX_IN_MEMORY_ATTACHMENT_BYTES)
            .await
    }

    /// Downloads raw attachment bytes in memory (for inline terminal image preview) along with `(file_name, content_type, bytes)`.
    pub async fn fetch_attachment_bytes(
        &self,
        attachment: &AttachmentInfo,
    ) -> Result<(String, String, Vec<u8>)> {
        let content_url = attachment
            .content_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow!("Attachment has no content_url to download."))?;
        if let Some((mime, bytes)) = try_decode_data_image_url(content_url)? {
            let raw_name = attachment
                .name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let ext = match mime.as_str() {
                        "image/jpeg" | "image/jpg" => "jpg",
                        "image/gif" => "gif",
                        "image/webp" => "webp",
                        "image/bmp" | "image/x-ms-bmp" => "bmp",
                        _ => "png",
                    };
                    format!("attachment_{}.{ext}", attachment.id)
                });
            return Ok((raw_name, mime, bytes));
        }
        let raw_name = attachment
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| filename_from_url(content_url))
            .unwrap_or_else(|| format!("attachment_{}", attachment.id));
        let is_hosted = content_url.contains("/hostedContents/")
            || content_url.starts_with("hostedContents/")
            || attachment
                .content_type
                .eq_ignore_ascii_case("hostedContent");
        let fallback_bearer = should_send_bearer(&self.config.graph_base_url, content_url);
        let bytes = if is_hosted {
            self.get_bytes_with_limit(content_url, fallback_bearer, MAX_IN_MEMORY_ATTACHMENT_BYTES)
                .await?
        } else {
            let share_token = encode_graph_share_token(content_url);
            let share_path = format!("/shares/{share_token}/driveItem/content");
            match self
                .get_bytes_with_limit(&share_path, true, MAX_IN_MEMORY_ATTACHMENT_BYTES)
                .await
            {
                Ok(b) => b,
                Err(err) if is_auth_or_forbidden_error(&err) => return Err(err),
                Err(_) => {
                    self.get_bytes_with_limit(
                        content_url,
                        fallback_bearer,
                        MAX_IN_MEMORY_ATTACHMENT_BYTES,
                    )
                    .await?
                }
            }
        };
        Ok((raw_name, attachment.content_type.clone(), bytes))
    }
}

/// Decodes an inline `data:image/*` URI locally (rasterizing SVG to PNG when `svg-graphics` is enabled)
/// without issuing any HTTP request. Returns `Ok(None)` when `url` is not a `data:image/` URI.
fn try_decode_data_image_url(url: &str) -> Result<Option<(String, Vec<u8>)>> {
    let trimmed = url.trim();
    if trimmed.len() < 11 || !trimmed[..11].eq_ignore_ascii_case("data:image/") {
        return Ok(None);
    }
    #[cfg(feature = "svg-graphics")]
    {
        let decoded = bitefoundry_html::graphics::decode_data_image_uri(trimmed)?;
        if decoded.is_svg {
            let raster = bitefoundry_html::graphics::rasterize_svg_to_png(
                &decoded.bytes,
                bitefoundry_html::graphics::MAX_RASTER_DIM_PX,
                bitefoundry_html::graphics::MAX_RASTER_DIM_PX,
                None,
            )?;
            Ok(Some(("image/png".to_string(), raster.png_bytes.to_vec())))
        } else {
            Ok(Some((decoded.mime, decoded.bytes)))
        }
    }
    #[cfg(not(feature = "svg-graphics"))]
    {
        use anyhow::bail;
        use base64::{
            engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
            Engine as _,
        };
        const MAX_DATA_URI_BYTES: usize = 8 * 1024 * 1024;
        if trimmed.len() > MAX_DATA_URI_BYTES * 2 {
            bail!("data:image URI exceeds maximum allowed size");
        }
        let rest = &trimmed[5..];
        let Some((meta, payload)) = rest.split_once(',') else {
            bail!("malformed data: URI (missing comma separator)");
        };
        let mut parts = meta.split(';');
        let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        if mime == "image/svg+xml" {
            bail!(
                "SVG data URI rasterization requires the `svg-graphics` feature (rebuild with `--features svg-graphics`)"
            );
        }
        let supported_raster = matches!(
            mime.as_str(),
            "image/png"
                | "image/jpeg"
                | "image/jpg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "image/x-ms-bmp"
        );
        if !supported_raster {
            bail!("unsupported data URI MIME type: {mime}");
        }
        let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
        if !is_base64 {
            bail!("non-base64 raster data URI is unsupported without the `svg-graphics` feature");
        }
        let compact: String = payload
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if compact.len() > (MAX_DATA_URI_BYTES * 4) / 3 + 16 {
            bail!("base64 data URI payload exceeds 8 MiB limit");
        }
        let bytes = STANDARD
            .decode(compact.as_bytes())
            .or_else(|_| STANDARD_NO_PAD.decode(compact.as_bytes()))
            .map_err(|e| anyhow!("invalid base64 payload in data URI: {e}"))?;
        if bytes.is_empty() {
            bail!("empty data:image payload");
        }
        if bytes.len() > MAX_DATA_URI_BYTES {
            bail!("decoded data:image payload exceeds 8 MiB limit");
        }
        let kind = bitefoundry_html::sniff_content_kind(Some(&mime), None, Some(&bytes));
        if kind != bitefoundry_html::ContentKind::RasterImage {
            bail!("data:{mime} payload failed raster magic verification (detected {kind:?})");
        }
        Ok(Some((mime, bytes)))
    }
}

pub(super) fn is_auth_or_forbidden_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string();
    let detail = msg
        .strip_prefix(GRAPH_API_ERROR_PREFIX)
        .and_then(|rest| rest.split_once("): ").map(|(_, d)| d))
        .unwrap_or(&msg);
    let lower = detail.to_ascii_lowercase();
    detail.starts_with("401 ")
        || detail.starts_with("403 ")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("authorization_requestdenied")
        || lower.contains("insufficient privileges")
}
