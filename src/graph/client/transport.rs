use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use rand::Rng;
use reqwest::{Method, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::GraphClient;

/// Canonical prefix emitted by `GraphClient` HTTP errors; kept as a shared constant for safe parsing.
pub const GRAPH_API_ERROR_PREFIX: &str = "Graph API error (";

const MAX_THROTTLE_RETRIES: usize = 3;
const MAX_RETRY_AFTER_SECS: u64 = 30;
const STANDARD_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MEDIA_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// HTTP status of a `GraphClient` error message (`Graph API error (METHOD URL): 404 …`).
///
/// Only the three digits right after `): ` count, so a status-looking number inside the
/// URL, a message id or the error body is never mistaken for the response status.
pub(crate) fn extract_graph_http_status(msg: &str) -> Option<u16> {
    let start = msg.find(GRAPH_API_ERROR_PREFIX)?;
    let rest = &msg[start..];
    let (_, after) = rest.split_once("): ")?;
    let bytes = after.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[2].is_ascii_digit()
    {
        return None;
    }
    if bytes.len() > 3 && bytes[3].is_ascii_digit() {
        return None;
    }
    after[..3].parse::<u16>().ok()
}

#[derive(Debug, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub(crate) struct GraphListPage<T> {
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub(crate) struct GraphDeltaPage<T> {
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<String>,
}

/// Whether a request may be replayed after a gateway failure.
///
/// `502`/`504` mean an intermediary gave up, not that Graph rejected the request, so a
/// non-idempotent write may already have been applied; replaying it could post twice.
/// `429`/`503` are throttling responses issued before processing and are always safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RetryClass {
    /// GET / PUT / PATCH / DELETE and read-only `$batch`: retry 429, 502, 503 and 504.
    Idempotent,
    /// Plain POST writes (send, reply, create chat, createLink…) and rename-on-conflict
    /// uploads: retry 429 and 503 only.
    NonIdempotent,
}

impl RetryClass {
    pub(super) fn retries_status(self, status: StatusCode) -> bool {
        match status {
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => true,
            StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT => self == RetryClass::Idempotent,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(super) enum RequestBody {
    Empty,
    Json(serde_json::Value),
    Bytes {
        data: Arc<[u8]>,
        content_type: Option<String>,
    },
}

pub(super) struct ExecuteOptions<'a> {
    pub(super) extra_headers: &'a [(&'a str, String)],
    pub(super) use_bearer: bool,
    pub(super) timeout: Duration,
    pub(super) retry: RetryClass,
}

impl<'a> ExecuteOptions<'a> {
    pub(super) fn standard(retry: RetryClass) -> Self {
        Self {
            extra_headers: &[],
            use_bearer: true,
            timeout: STANDARD_REQUEST_TIMEOUT,
            retry,
        }
    }

    pub(super) fn media(use_bearer: bool) -> Self {
        Self {
            extra_headers: &[],
            use_bearer,
            timeout: MEDIA_REQUEST_TIMEOUT,
            retry: RetryClass::Idempotent,
        }
    }
}

impl GraphClient {
    pub async fn get_json<T: DeserializeOwned>(&self, path_or_url: &str) -> Result<T> {
        let url = self.resolve_url(path_or_url);
        let resp = self
            .execute_with_retry(
                Method::GET,
                &url,
                RequestBody::Empty,
                ExecuteOptions::standard(RetryClass::Idempotent),
            )
            .await?;
        let bytes = resp
            .bytes()
            .await
            .context("Failed to read Graph response body")?;
        serde_json::from_slice(&bytes)
            .with_context(|| format!("Failed to deserialize Graph JSON ({url})"))
    }

    pub async fn post_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path_or_url: &str,
        body: &B,
    ) -> Result<T> {
        let url = self.resolve_url(path_or_url);
        let json_val = serde_json::to_value(body)?;
        let resp = self
            .execute_with_retry(
                Method::POST,
                &url,
                RequestBody::Json(json_val),
                ExecuteOptions::standard(RetryClass::NonIdempotent),
            )
            .await?;
        let bytes = resp
            .bytes()
            .await
            .context("Failed to read Graph response body")?;
        serde_json::from_slice(&bytes)
            .with_context(|| format!("Failed to deserialize Graph JSON ({url})"))
    }

    pub async fn post_json_empty<B: Serialize + ?Sized>(
        &self,
        path_or_url: &str,
        body: &B,
    ) -> Result<()> {
        let url = self.resolve_url(path_or_url);
        let json_val = serde_json::to_value(body)?;
        self.execute_with_retry(
            Method::POST,
            &url,
            RequestBody::Json(json_val),
            ExecuteOptions::standard(RetryClass::NonIdempotent),
        )
        .await?;
        Ok(())
    }

    pub async fn patch_json<B: Serialize + ?Sized>(
        &self,
        path_or_url: &str,
        body: &B,
    ) -> Result<()> {
        self.patch_json_with_headers(path_or_url, body, &[]).await?;
        Ok(())
    }

    pub(crate) async fn patch_json_with_headers<B: Serialize + ?Sized>(
        &self,
        path_or_url: &str,
        body: &B,
        headers: &[(&str, String)],
    ) -> Result<reqwest::Response> {
        let url = self.resolve_url(path_or_url);
        let json_val = serde_json::to_value(body)?;
        self.execute_with_retry(
            Method::PATCH,
            &url,
            RequestBody::Json(json_val),
            ExecuteOptions {
                extra_headers: headers,
                ..ExecuteOptions::standard(RetryClass::Idempotent)
            },
        )
        .await
    }

    pub async fn post_empty(&self, path_or_url: &str) -> Result<()> {
        let url = self.resolve_url(path_or_url);
        self.execute_with_retry(
            Method::POST,
            &url,
            RequestBody::Empty,
            ExecuteOptions::standard(RetryClass::NonIdempotent),
        )
        .await?;
        Ok(())
    }

    pub async fn put_bytes<T: DeserializeOwned>(
        &self,
        path_or_url: &str,
        bytes: Vec<u8>,
        content_type: Option<&str>,
    ) -> Result<T> {
        let url = self.resolve_url(path_or_url);
        // A replayed rename-on-conflict upload creates a second, renamed file.
        let retry = if path_or_url.contains("conflictBehavior=rename") {
            RetryClass::NonIdempotent
        } else {
            RetryClass::Idempotent
        };
        let resp = self
            .execute_with_retry(
                Method::PUT,
                &url,
                RequestBody::Bytes {
                    data: Arc::from(bytes),
                    content_type: content_type.map(str::to_string),
                },
                ExecuteOptions {
                    retry,
                    ..ExecuteOptions::media(true)
                },
            )
            .await?;
        let resp_bytes = resp
            .bytes()
            .await
            .context("Failed to read Graph PUT response body")?;
        serde_json::from_slice(&resp_bytes)
            .with_context(|| format!("Failed to deserialize Graph PUT JSON ({url})"))
    }

    /// Uploads a chunk to a pre-authenticated `createUploadSession` URL without Bearer header.
    pub(crate) async fn put_upload_chunk(
        &self,
        upload_url: &str,
        chunk: &[u8],
        start: u64,
        end_inclusive: u64,
        total: u64,
    ) -> Result<(StatusCode, serde_json::Value)> {
        let headers = vec![
            (
                "Content-Range",
                format!("bytes {start}-{end_inclusive}/{total}"),
            ),
            ("Content-Length", chunk.len().to_string()),
        ];
        let resp = self
            .execute_with_retry(
                Method::PUT,
                upload_url,
                RequestBody::Bytes {
                    data: Arc::from(chunk),
                    content_type: Some("application/octet-stream".to_string()),
                },
                ExecuteOptions {
                    extra_headers: &headers,
                    ..ExecuteOptions::media(false)
                },
            )
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let val = if text.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
        };
        Ok((status, val))
    }

    pub(crate) async fn get_bytes_with_limit(
        &self,
        url_or_path: &str,
        use_bearer: bool,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        let url = self.resolve_url(url_or_path);
        let resp = self
            .execute_with_retry(
                Method::GET,
                &url,
                RequestBody::Empty,
                ExecuteOptions::media(use_bearer),
            )
            .await?;
        if let Some(len) = resp.content_length() {
            if len > max_bytes as u64 {
                bail!(
                    "Response size ({len} bytes) exceeds in-memory limit ({max_bytes} bytes) for {url}"
                );
            }
        }
        let mut out = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.context("Failed to read Graph binary stream chunk")?;
            if out.len().saturating_add(chunk.len()) > max_bytes {
                bail!("Response body exceeded in-memory limit ({max_bytes} bytes) for {url}");
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Streams a Graph or external asset download directly to `dest_path` using a 64 KiB `BufWriter`.
    pub async fn get_to_file(
        &self,
        url_or_path: &str,
        dest_path: &Path,
        use_bearer: bool,
    ) -> Result<u64> {
        let url = self.resolve_url(url_or_path);
        let resp = self
            .execute_with_retry(
                Method::GET,
                &url,
                RequestBody::Empty,
                ExecuteOptions::media(use_bearer),
            )
            .await?;

        let file = tokio::fs::File::create(dest_path).await.with_context(|| {
            format!("Failed to create destination file: {}", dest_path.display())
        })?;
        let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);
        let mut stream = resp.bytes_stream();
        let mut total_written: u64 = 0;

        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    let _ = tokio::fs::remove_file(dest_path).await;
                    return Err(err).context("Failed to stream download chunk");
                }
            };
            if let Err(err) = writer.write_all(&chunk).await {
                let _ = tokio::fs::remove_file(dest_path).await;
                return Err(err).with_context(|| {
                    format!(
                        "Failed to write downloaded bytes to {}",
                        dest_path.display()
                    )
                });
            }
            total_written += chunk.len() as u64;
        }
        if let Err(err) = writer.flush().await {
            let _ = tokio::fs::remove_file(dest_path).await;
            return Err(err).with_context(|| {
                format!("Failed to flush downloaded file {}", dest_path.display())
            });
        }
        Ok(total_written)
    }

    pub(super) async fn execute_with_retry(
        &self,
        method: Method,
        url: &str,
        body: RequestBody,
        opts: ExecuteOptions<'_>,
    ) -> Result<reqwest::Response> {
        let ExecuteOptions {
            extra_headers,
            use_bearer,
            timeout,
            retry,
        } = opts;
        // One central origin check for every helper, including `@odata.nextLink` values
        // taken from responses or from the SQLite cursor table: the Graph token only ever
        // goes to the configured Graph host (or the hosts `should_send_bearer` allows).
        if use_bearer && !should_send_bearer(&self.config.graph_base_url, url) {
            let host = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| "<unparseable URL>".to_string());
            bail!("Refusing to send Graph credentials to an unexpected host: {host}");
        }

        let mut unauthorized_retried = false;
        let mut throttle_attempt = 0usize;
        let mut transport_retried = false;

        loop {
            let mut token_used = None;
            let mut req = self.http.request(method.clone(), url).timeout(timeout);

            if use_bearer {
                let token = self.auth.valid_access_token().await?;
                req = req.bearer_auth(&token);
                token_used = Some(token);
            }

            for (name, val) in extra_headers {
                req = req.header(*name, val.as_str());
            }

            match &body {
                RequestBody::Empty => {}
                RequestBody::Json(val) => {
                    req = req.json(val);
                }
                RequestBody::Bytes { data, content_type } => {
                    if let Some(ct) = content_type {
                        req = req.header(reqwest::header::CONTENT_TYPE, ct.as_str());
                    }
                    req = req.body(data.to_vec());
                }
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(err) => {
                    if method == Method::GET
                        && !transport_retried
                        && (err.is_connect() || err.is_timeout())
                    {
                        transport_retried = true;
                        let jitter_ms: u64 = rand::thread_rng().gen_range(0..=250);
                        tokio::time::sleep(Duration::from_millis(100 + jitter_ms)).await;
                        continue;
                    }
                    let context = crate::http::request_context(
                        format!("Graph HTTP request failed ({method} {url})"),
                        &err,
                    );
                    return Err(anyhow::Error::new(err).context(context));
                }
            };
            let status = resp.status();

            if status == StatusCode::UNAUTHORIZED && use_bearer && !unauthorized_retried {
                unauthorized_retried = true;
                if let Some(failed_tok) = token_used.as_deref() {
                    if self.auth.is_refreshable().await {
                        self.auth.refresh_for_failed_token(failed_tok).await?;
                        continue;
                    } else if self.auth.refresh_for_failed_token(failed_tok).await.is_ok() {
                        // External token refresher updated `credentials.json` on disk: retry seamlessly!
                        continue;
                    }
                }
            }

            if retry.retries_status(status) && throttle_attempt < MAX_THROTTLE_RETRIES {
                let delay_secs = parse_retry_after_secs(resp.headers(), throttle_attempt);
                throttle_attempt += 1;
                let jitter_ms: u64 = rand::thread_rng().gen_range(0..=250);
                tokio::time::sleep(
                    Duration::from_secs(delay_secs) + Duration::from_millis(jitter_ms),
                )
                .await;
                continue;
            }

            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                let detail = format_graph_error(status, &err_body);
                bail!("{}{method} {url}): {detail}", GRAPH_API_ERROR_PREFIX);
            }

            return Ok(resp);
        }
    }
}

pub(crate) fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap, attempt: usize) -> u64 {
    if let Some(raw) = headers.get(reqwest::header::RETRY_AFTER) {
        if let Ok(s) = raw.to_str() {
            if let Ok(secs) = s.trim().parse::<u64>() {
                return secs.clamp(1, MAX_RETRY_AFTER_SECS);
            }
        }
    }
    match attempt {
        0 => 1,
        1 => 2,
        _ => 4,
    }
}

fn format_graph_error(status: StatusCode, body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(err) = val.get("error") {
            let code = err.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
            if !code.is_empty() || !msg.is_empty() {
                return format!("{status} [{code}] {msg}");
            }
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        status.to_string()
    } else {
        format!("{status} {trimmed}")
    }
}

pub(crate) fn should_send_bearer(graph_base_url: &str, target_url: &str) -> bool {
    let trimmed = target_url.trim();
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return true;
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return !trimmed.starts_with("//") && !trimmed.contains("://") && !trimmed.is_empty();
    }
    let Ok(target) = url::Url::parse(trimmed) else {
        return false;
    };
    let Some(target_host) = target.host_str() else {
        return false;
    };
    if let Ok(base) = url::Url::parse(graph_base_url.trim()) {
        if let Some(base_host) = base.host_str() {
            if target.scheme() == base.scheme()
                && target.port_or_known_default() == base.port_or_known_default()
            {
                if target_host.eq_ignore_ascii_case(base_host) {
                    return true;
                }
                let is_loopback = |h: &str| {
                    h.eq_ignore_ascii_case("127.0.0.1") || h.eq_ignore_ascii_case("localhost")
                };
                if is_loopback(base_host) && is_loopback(target_host) {
                    return true;
                }
            }
        }
    }
    if target.scheme() == "https" {
        let lower = target_host.to_ascii_lowercase();
        if lower == "microsoft.com" || lower.ends_with(".microsoft.com") {
            return true;
        }
    }
    false
}
