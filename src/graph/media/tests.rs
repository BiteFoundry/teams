use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use tempfile::tempdir;
use uuid::Uuid;

use super::{
    download::is_auth_or_forbidden_error,
    helpers::{
        create_unique_file, detect_downloaded_mime_and_image, encode_graph_share_token,
        extract_etag_guid,
    },
    upload::{channel_upload_content_path, chat_upload_content_path},
};
use crate::{graph::client::GraphClient, models::AttachmentInfo};

#[test]
fn test_extract_etag_guid_variants() {
    assert_eq!(
        extract_etag_guid(Some("\"{153FA47D-18C9-4179-BE08-9879815A9F90},1\"")),
        "153fa47d-18c9-4179-be08-9879815a9f90"
    );
    assert_eq!(
        extract_etag_guid(Some("{153FA47D-18C9-4179-BE08-9879815A9F90},42")),
        "153fa47d-18c9-4179-be08-9879815a9f90"
    );
    assert_eq!(
        extract_etag_guid(Some("W/\"153fa47d-18c9-4179-be08-9879815a9f90\"")),
        "153fa47d-18c9-4179-be08-9879815a9f90"
    );
    let fallback = extract_etag_guid(None);
    assert!(Uuid::parse_str(&fallback).is_ok());
}

#[test]
fn test_encode_graph_share_token() {
    let url = "https://contoso.sharepoint.com/sites/eng/Shared Documents/spec.pdf";
    let token = encode_graph_share_token(url);
    assert!(token.starts_with("u!"));
    assert!(!token.contains('='));
    assert!(!token.contains('+'));
    assert!(!token.contains('/'));
    let decoded = URL_SAFE_NO_PAD.decode(&token[2..]).unwrap();
    assert_eq!(String::from_utf8(decoded).unwrap(), url);
}

#[test]
fn test_sanitize_and_deduplicate_filename() {
    let sanitize = |raw| bitefoundry_runtime::sanitize_filename(raw, "attachment");
    assert_eq!(sanitize("../../etc/passwd"), "passwd");
    assert_eq!(sanitize("re:po*rt?.pdf"), "re_po_rt_.pdf");
    assert_eq!(sanitize(".."), "attachment");

    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("report.pdf"), b"theirs").unwrap();
    let (second, _) = create_unique_file(dir.path(), "report.pdf").unwrap();
    assert_eq!(second.file_name().unwrap(), "report (1).pdf");
    let (third, _) = create_unique_file(dir.path(), "report.pdf").unwrap();
    assert_eq!(third.file_name().unwrap(), "report (2).pdf");
    assert_eq!(
        std::fs::read(dir.path().join("report.pdf")).unwrap(),
        b"theirs"
    );
    let (plain, _) = create_unique_file(dir.path(), "notes").unwrap();
    assert_eq!(plain.file_name().unwrap(), "notes");
}

#[test]
fn test_small_upload_content_paths_request_rename_on_conflict() {
    const SUFFIX: &str = ":/content?@microsoft.graph.conflictBehavior=rename";
    for name in ["report.pdf", "Q3 report #2.pdf", "보고서 최종.pdf"] {
        let chat = chat_upload_content_path(name);
        assert!(chat.ends_with(SUFFIX), "chat path: {chat}");
        assert!(chat.starts_with("/me/drive/root:/Microsoft%20Teams%20Chat%20Files/"));
        let channel = channel_upload_content_path("b!drive", "folder-1", name);
        assert!(channel.ends_with(SUFFIX), "channel path: {channel}");
        assert!(channel.starts_with("/drives/b%21drive/items/folder-1:/"));
        // The file name itself never leaks a raw '#', '?' or space into the path.
        for path in [&chat, &channel] {
            let before_query = path.split('?').next().unwrap();
            assert!(!before_query.contains('#') && !before_query.contains(' '));
            assert_eq!(path.matches('?').count(), 1);
        }
    }
    assert_eq!(
        chat_upload_content_path("a b.txt"),
        "/me/drive/root:/Microsoft%20Teams%20Chat%20Files/a%20b.txt:/content?@microsoft.graph.conflictBehavior=rename"
    );
}

#[tokio::test]
async fn test_download_attachment_streams_and_protects_bearer_and_403() {
    use axum::{
        http::{header, HeaderMap, StatusCode},
        routing::get,
        Router,
    };
    use std::sync::{Arc, Mutex};

    let saw_ext_auth = Arc::new(Mutex::new(Option::<String>::None));
    let saw_ext_clone = saw_ext_auth.clone();

    let ext_app = Router::new().route(
        "/external/file.txt",
        get(move |headers: HeaderMap| {
            let saw = saw_ext_clone.clone();
            async move {
                *saw.lock().unwrap() = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                (StatusCode::OK, b"external-payload-ok".to_vec())
            }
        }),
    );
    let ext_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_addr = ext_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(ext_listener, ext_app).await;
    });

    let forbidden_url = format!(
        "http://127.0.0.1:{}/external/file.txt?forbidden=1",
        ext_addr.port()
    );
    let forbidden_share_tok = encode_graph_share_token(&forbidden_url);
    let graph_app = Router::new().route(
        "/v1.0/shares/{token}/driveItem/content",
        get(
            move |axum::extract::Path(token): axum::extract::Path<String>| {
                let forbidden_tok = forbidden_share_tok.clone();
                async move {
                    if token == forbidden_tok {
                        (StatusCode::FORBIDDEN, "forbidden")
                    } else {
                        (StatusCode::NOT_FOUND, "not found")
                    }
                }
            },
        ),
    );
    let graph_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let graph_addr = graph_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(graph_listener, graph_app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://{graph_addr}/v1.0"),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "secret-graph-bearer".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap();

    let dir = tempdir().unwrap();

    // 1. 404 on /shares falls back to external content_url WITHOUT leaking Bearer token
    let ext_url = format!("http://127.0.0.1:{}/external/file.txt", ext_addr.port());
    let att = AttachmentInfo {
        id: "a1".into(),
        content_type: "reference".into(),
        content_url: Some(ext_url),
        name: Some("ext.txt".into()),
        content_json: None,
        thumbnail_url: None,
    };
    let dl = client.download_attachment(&att, dir.path()).await.unwrap();
    assert!(dl.path.is_absolute());
    assert_eq!(std::fs::read(&dl.path).unwrap(), b"external-payload-ok");
    assert_eq!(dl.bytes_written, 19);
    assert_eq!(dl.mime_type, "text/plain");
    assert!(!dl.is_image);
    assert_eq!(*saw_ext_auth.lock().unwrap(), None);

    // 2. 403 on /shares must NOT be swallowed or fall back to content_url
    let forbidden_att = AttachmentInfo {
        id: "a2".into(),
        content_type: "reference".into(),
        content_url: Some(forbidden_url),
        name: Some("forbidden.txt".into()),
        content_json: None,
        thumbnail_url: None,
    };
    let err = client
        .download_attachment(&forbidden_att, dir.path())
        .await
        .unwrap_err();
    assert!(is_auth_or_forbidden_error(&err));
    assert!(!dir.path().join("forbidden.txt").exists());
}

#[tokio::test]
async fn test_get_bytes_with_limit_rejects_oversized_response() {
    use axum::{routing::get, Router};

    let app = Router::new().route("/v1.0/big", get(|| async { vec![b'x'; 2048] }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "tok".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap();

    let err = client
        .get_bytes_with_limit("/big", true, 1024)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exceeds in-memory limit"));
}

#[tokio::test]
async fn test_download_hosted_image_sends_bearer_and_sniffs_jpeg_extension() {
    use axum::{
        http::{header, HeaderMap, StatusCode},
        routing::get,
        Router,
    };
    use std::sync::{Arc, Mutex};

    let saw_auth = Arc::new(Mutex::new(Option::<String>::None));
    let saw_auth_clone = saw_auth.clone();
    // Minimal JPEG header + dummy bytes
    let jpeg_bytes = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01,
    ];
    let jpeg_clone = jpeg_bytes.clone();

    let app = Router::new().route(
        "/v1.0/chats/c1/messages/m1/hostedContents/1/$value",
        get(move |headers: HeaderMap| {
            let saw = saw_auth_clone.clone();
            let payload = jpeg_clone.clone();
            async move {
                *saw.lock().unwrap() = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                (StatusCode::OK, payload)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = crate::config::AppConfig {
        graph_base_url: format!("http://{addr}/v1.0"),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "hosted-secret-token".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap();

    let dir = tempdir().unwrap();
    let att = AttachmentInfo {
        id: "hosted:1".into(),
        content_type: "hostedContent".into(),
        content_url: Some("/chats/c1/messages/m1/hostedContents/1/$value".into()),
        name: Some("inline-image-1.png".into()),
        content_json: None,
        thumbnail_url: None,
    };
    let dl = client.download_attachment(&att, dir.path()).await.unwrap();
    assert_eq!(dl.file_name, "inline-image-1.jpg");
    assert!(dl.path.ends_with("inline-image-1.jpg"));
    assert_eq!(std::fs::read(&dl.path).unwrap(), jpeg_bytes);

    // Downloading again keeps both earlier files: the new copy lands beside them.
    let again = client.download_attachment(&att, dir.path()).await.unwrap();
    assert_eq!(again.file_name, "inline-image-1 (1).jpg");
    assert_eq!(std::fs::read(&again.path).unwrap(), jpeg_bytes);
    assert_eq!(std::fs::read(&dl.path).unwrap(), jpeg_bytes);
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["inline-image-1 (1).jpg", "inline-image-1.jpg"]);
    assert_eq!(
        saw_auth.lock().unwrap().as_deref(),
        Some("Bearer hosted-secret-token")
    );
}

#[tokio::test]
async fn test_detect_downloaded_mime_supports_svg_and_rejects_html_spoof() {
    let dir = tempdir().unwrap();

    let svg_path = dir.path().join("diagram.svg");
    std::fs::write(
        &svg_path,
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"></svg>",
    )
    .unwrap();
    let (mime, is_image) =
        detect_downloaded_mime_and_image(&svg_path, "diagram.svg", "image/svg+xml").await;
    assert_eq!(mime, "image/svg+xml");
    assert!(
        is_image,
        "SVG is now natively supported as a previewable image"
    );

    // Empty/unknown body with declared image/svg+xml is also classified as SVG image
    let empty_svg = dir.path().join("empty.svg");
    std::fs::write(&empty_svg, b"").unwrap();
    let (mime2, is_image2) =
        detect_downloaded_mime_and_image(&empty_svg, "empty.svg", "image/svg+xml").await;
    assert_eq!(mime2, "image/svg+xml");
    assert!(is_image2);

    // HTML auth redirect disguised as a .png file must still be classified as text/html, not image
    let html_png = dir.path().join("login.png");
    std::fs::write(
        &html_png,
        b"<!DOCTYPE html><html><body>Sign in</body></html>",
    )
    .unwrap();
    let (mime3, is_image3) =
        detect_downloaded_mime_and_image(&html_png, "login.png", "image/png").await;
    assert_eq!(mime3, "text/html");
    assert!(!is_image3);

    // Real PNG header is classified as image/png + is_image = true
    let real_png = dir.path().join("ok.bin");
    std::fs::write(
        &real_png,
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13],
    )
    .unwrap();
    let (mime4, is_image4) =
        detect_downloaded_mime_and_image(&real_png, "ok.bin", "application/octet-stream").await;
    assert_eq!(mime4, "image/png");
    assert!(is_image4);
}

#[tokio::test]
async fn test_fetch_attachment_bytes_decodes_data_image_uri_locally_without_network() {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    // Point graph_base_url at an unreachable local port so any network call would fail immediately.
    let cfg = crate::config::AppConfig {
        graph_base_url: "http://127.0.0.1:1/v1.0".to_string(),
        ..Default::default()
    };
    let tok = crate::auth::StoredTokens {
        access_token: "unused".into(),
        refresh_token: None,
        expires_at: 9_999_999_999,
        client_id: "c".into(),
        tenant_id: "t".into(),
        user_id: Some("u1".into()),
        user_display_name: None,
        user_email: None,
        auth_mode: "access_token".into(),
    };
    let auth = crate::auth::AuthManager::from_tokens(cfg.clone(), tok);
    let client = GraphClient::new(cfg, auth).unwrap();

    let img = ImageBuffer::from_pixel(4, 4, Rgba([220u8, 40, 60, 255]));
    let mut png_buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut png_buf, ImageFormat::Png)
        .unwrap();
    let png_bytes = png_buf.into_inner();
    let data_uri = format!("data:image/png;base64,{}", B64.encode(&png_bytes));

    let att = AttachmentInfo {
        id: "inline-1".into(),
        content_type: "image/png".into(),
        content_url: Some(data_uri.clone()),
        name: None,
        content_json: None,
        thumbnail_url: None,
    };
    let (name, mime, bytes) = client.fetch_attachment_bytes(&att).await.unwrap();
    assert_eq!(name, "attachment_inline-1.png");
    assert_eq!(mime, "image/png");
    assert_eq!(bytes, png_bytes);

    let hosted = client.download_hosted_bytes(&data_uri).await.unwrap();
    assert_eq!(hosted, png_bytes);

    // Percent-encoded SVG data URI is rasterized to PNG when `svg-graphics` is enabled,
    // or returns a clear feature-gate error when disabled.
    let svg_uri = "data:image/svg+xml,%3Csvg%20width%3D%2216%22%20height%3D%2216%22%3E%3Crect%20width%3D%2216%22%20height%3D%2216%22%20fill%3D%22%23e11d48%22/%3E%3C/svg%3E";
    let svg_att = AttachmentInfo {
        id: "inline-svg".into(),
        content_type: "image/svg+xml".into(),
        content_url: Some(svg_uri.into()),
        name: Some("chart.svg".into()),
        content_json: None,
        thumbnail_url: None,
    };
    #[cfg(feature = "svg-graphics")]
    {
        let (svg_name, svg_mime, svg_png) = client.fetch_attachment_bytes(&svg_att).await.unwrap();
        assert_eq!(svg_name, "chart.svg");
        assert_eq!(svg_mime, "image/png");
        assert!(svg_png.starts_with(b"\x89PNG"));
    }
    #[cfg(not(feature = "svg-graphics"))]
    {
        let err = client
            .fetch_attachment_bytes(&svg_att)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("svg-graphics"), "unexpected error: {err}");
    }
}
