use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

/// Extracts a lowercase GUID from a DriveItem `eTag` (e.g. `"{153FA47D-18C9-4179-BE08-9879815A9F90},1"`),
/// falling back to a fresh random UUID v4 when absent or unparseable.
pub(crate) fn extract_etag_guid(etag: Option<&str>) -> String {
    if let Some(raw) = etag {
        // Scan candidate 36-char UUID windows inside the eTag string
        let bytes = raw.as_bytes();
        if bytes.len() >= 36 {
            for start in 0..=bytes.len() - 36 {
                let candidate = &raw[start..start + 36];
                if let Ok(parsed) = Uuid::parse_str(candidate) {
                    return parsed.hyphenated().to_string();
                }
            }
        }
    }
    Uuid::new_v4().hyphenated().to_string()
}

/// Encodes a sharing/WebDAV URL into a Microsoft Graph `/shares/{shareId}` token (`"u!" + base64url_no_pad`).
pub(crate) fn encode_graph_share_token(url: &str) -> String {
    format!("u!{}", URL_SAFE_NO_PAD.encode(url.as_bytes()))
}

pub(super) fn filename_from_url(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url).ok()?;
    let seg = parsed.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = urlencoding::decode(seg).ok()?.into_owned();
    let trimmed = decoded.trim().to_string();
    if trimmed.is_empty() || trimmed == "$value" {
        None
    } else {
        Some(trimmed)
    }
}

pub(crate) fn sanitize_filename(raw: &str) -> String {
    let leaf = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw);
    let mut cleaned: String = leaf
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "attachment".to_string()
    } else {
        cleaned
    }
}

pub(crate) fn deduplicate_dest_path(dest_dir: &Path, safe_name: &str) -> PathBuf {
    let candidate = dest_dir.join(safe_name);
    if !candidate.exists() {
        return candidate;
    }

    let p = Path::new(safe_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());

    for idx in 1..10_000 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let next_path = dest_dir.join(&next_name);
        if !next_path.exists() {
            return next_path;
        }
    }
    dest_dir.join(format!("{stem}_{}", Uuid::new_v4()))
}

pub(super) async fn maybe_refine_hosted_image_extension(
    dest_path: &Path,
    dest_dir: &Path,
    safe_name: &str,
    final_name: &str,
) -> Option<(PathBuf, String)> {
    let cur_ext = Path::new(safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let is_generic = cur_ext.is_empty()
        || safe_name.starts_with("inline-image-")
        || safe_name.starts_with("attachment_");
    if !is_generic {
        return None;
    }

    let mut header = [0u8; 16];
    let n = {
        let mut f = tokio::fs::File::open(dest_path).await.ok()?;
        let mut read = 0usize;
        while read < header.len() {
            let chunk = f.read(&mut header[read..]).await.ok()?;
            if chunk == 0 {
                break;
            }
            read += chunk;
        }
        read
    };
    if n < 3 {
        return None;
    }

    let detected_ext = match image::guess_format(&header[..n]).ok()? {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Gif => "gif",
        image::ImageFormat::WebP => "webp",
        _ => return None,
    };

    if cur_ext.eq_ignore_ascii_case(detected_ext)
        || (cur_ext.eq_ignore_ascii_case("jpeg") && detected_ext == "jpg")
    {
        return None;
    }

    let candidate_path = Path::new(final_name).with_extension(detected_ext);
    let candidate_name = candidate_path.file_name()?.to_str()?;
    let target_path = deduplicate_dest_path(dest_dir, candidate_name);
    tokio::fs::rename(dest_path, &target_path).await.ok()?;
    let target_name = target_path
        .file_name()
        .and_then(|s| s.to_str())?
        .to_string();
    Some((target_path, target_name))
}

pub(super) async fn detect_downloaded_mime_and_image(
    path: &Path,
    file_name: &str,
    declared_content_type: &str,
) -> (String, bool) {
    let mut header = [0u8; 512];
    let n = match tokio::fs::File::open(path).await {
        Ok(mut f) => {
            let mut read = 0usize;
            while read < header.len() {
                match f.read(&mut header[read..]).await {
                    Ok(0) | Err(_) => break,
                    Ok(chunk) => read += chunk,
                }
            }
            read
        }
        Err(_) => 0,
    };

    if n >= 3 {
        if let Ok(fmt) = image::guess_format(&header[..n]) {
            let mime = match fmt {
                image::ImageFormat::Png => Some("image/png"),
                image::ImageFormat::Jpeg => Some("image/jpeg"),
                image::ImageFormat::Gif => Some("image/gif"),
                image::ImageFormat::WebP => Some("image/webp"),
                _ => None,
            };
            if let Some(m) = mime {
                return (m.to_string(), true);
            }
        }
        if crate::img_preview::looks_like_svg_bytes(&header[..n]) {
            return ("image/svg+xml".to_string(), true);
        }
        if crate::img_preview::looks_like_html_bytes(&header[..n]) {
            return ("text/html".to_string(), false);
        }
    }

    let declared = declared_content_type.trim().to_ascii_lowercase();
    let mime =
        if declared.contains('/') && !declared.eq_ignore_ascii_case("application/octet-stream") {
            declared
        } else {
            mime_from_extension(file_name).to_string()
        };

    let is_image = crate::img_preview::is_image_mime_or_name(&mime, Some(file_name));
    (mime, is_image)
}

pub(crate) fn mime_from_extension(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("pdf") => "application/pdf",
        Some("txt" | "log") => "text/plain",
        Some("md" | "markdown") => "text/markdown",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("xml") => "application/xml",
        Some("zip") => "application/zip",
        Some("gz" | "tgz") => "application/gzip",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("mp4") => "video/mp4",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}
