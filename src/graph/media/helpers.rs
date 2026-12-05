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

/// Creates `safe_name` in `dest_dir`, or else the first free `stem (1).ext` … `stem (9999).ext`
/// and finally `stem_UUID`. Each name is opened with `create_new`, so an existing file is never
/// opened or replaced, even when another process creates it at the same moment.
pub(crate) fn create_unique_file(
    dest_dir: &Path,
    safe_name: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    let p = Path::new(safe_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .filter(|e| !e.is_empty());
    let numbered = (1..10_000).map(|idx| match ext {
        Some(e) => format!("{stem} ({idx}).{e}"),
        None => format!("{stem} ({idx})"),
    });
    let last = format!("{stem}_{}", Uuid::new_v4());
    for name in std::iter::once(safe_name.to_string())
        .chain(numbered)
        .chain([last])
    {
        let path = dest_dir.join(name);
        match std::fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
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
    // Move the download onto a name reserved with `create_new`, never over someone else's file.
    let (target_path, reserved) = create_unique_file(dest_dir, candidate_name).ok()?;
    drop(reserved);
    if tokio::fs::rename(dest_path, &target_path).await.is_err() {
        let _ = tokio::fs::remove_file(&target_path).await;
        return None;
    }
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
