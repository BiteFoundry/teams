use std::collections::HashMap;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::{
    transport::{ExecuteOptions, RequestBody, RetryClass},
    GraphClient,
};

const MAX_BATCH_SIZE: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct BatchSubRequest {
    pub id: String,
    pub method: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchSubResponse {
    pub id: String,
    pub status: u16,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct BatchResponseEnvelope {
    #[serde(default)]
    responses: Vec<BatchSubResponse>,
}

impl GraphClient {
    /// Executes `POST /$batch` in chunks of up to 20 sub-requests.
    pub async fn batch(&self, requests: &[BatchSubRequest]) -> Result<Vec<BatchSubResponse>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        // Every sub-request issued today is a GET, which is what makes replaying the whole
        // `$batch` POST after a 502/504 safe. A write sub-request must not ride on this path.
        debug_assert!(
            requests
                .iter()
                .all(|r| r.method.eq_ignore_ascii_case("GET")),
            "$batch is retried as idempotent; only GET sub-requests are allowed"
        );
        let url = self.resolve_url("/$batch");
        if requests.len() <= MAX_BATCH_SIZE {
            return self.execute_batch_chunk(&url, requests).await;
        }
        const MAX_CONCURRENT_BATCH_CHUNKS: usize = 4;
        let chunks: Vec<Vec<BatchSubRequest>> = requests
            .chunks(MAX_BATCH_SIZE)
            .map(|chunk| chunk.to_vec())
            .collect();
        let client = self.clone();
        let mut chunk_stream = futures_util::stream::iter(chunks)
            .map(|chunk| {
                let client = client.clone();
                let url = url.clone();
                async move { client.execute_batch_chunk(&url, &chunk).await }
            })
            .buffered(MAX_CONCURRENT_BATCH_CHUNKS);
        let mut all = Vec::with_capacity(requests.len());
        while let Some(res) = chunk_stream.next().await {
            all.extend(res?);
        }
        Ok(all)
    }

    async fn execute_batch_chunk(
        &self,
        url: &str,
        chunk: &[BatchSubRequest],
    ) -> Result<Vec<BatchSubResponse>> {
        let payload = serde_json::json!({ "requests": chunk });
        let resp = self
            .execute_with_retry(
                Method::POST,
                url,
                RequestBody::Json(payload),
                ExecuteOptions::standard(RetryClass::Idempotent),
            )
            .await?;
        let bytes = resp
            .bytes()
            .await
            .context("Failed to read Graph response body")?;
        let env: BatchResponseEnvelope = serde_json::from_slice(&bytes)
            .with_context(|| format!("Failed to deserialize Graph JSON ({url})"))?;
        Ok(env.responses)
    }
}
