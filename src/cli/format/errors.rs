use serde_json::json;

use crate::{
    auth::explain_graph_permission_error,
    graph::{extract_graph_http_status, GraphClient},
    resolver,
};

#[derive(Debug)]
pub(in crate::cli) struct DetailedError {
    pub(in crate::cli) message: String,
    pub(in crate::cli) details: serde_json::Value,
}

impl std::fmt::Display for DetailedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DetailedError {}

fn is_forbidden_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    // The parsed response status, not a "403" substring: URLs and message ids contain digits.
    extract_graph_http_status(msg) == Some(403)
        || lower.contains("forbidden")
        || lower.contains("authorization_requestdenied")
        || lower.contains("insufficient privileges")
        || lower.contains("missing scope")
        || lower.contains("aclcheckfailed")
        || lower.contains("insufficient graph permissions")
        || lower.contains("insufficient permissions")
}

pub(crate) fn is_forbidden_error(err: &anyhow::Error) -> bool {
    is_forbidden_message(&format!("{err:#}"))
}

pub(crate) fn error_code_for_message(msg: &str) -> &'static str {
    if msg.contains(crate::http::TLS_UNTRUSTED_MARKER) {
        "tls_untrusted_certificate"
    } else if msg.contains("Sign-in required")
        || msg.contains("Not logged in")
        || msg.contains("No stored token found")
        || msg.contains("Not authenticated")
    {
        "not_authenticated"
    } else if msg.contains("Token expired") {
        "token_expired"
    } else if msg.contains(crate::graph::ETAG_CONFLICT) {
        "conflict"
    } else if is_forbidden_message(msg) {
        "permission_denied"
    } else {
        match extract_graph_http_status(msg) {
            Some(401) => "unauthorized",
            Some(404) => "not_found",
            Some(412) => "conflict",
            None if msg.contains("Conversation/channel not found") => "target_not_found",
            _ => "error",
        }
    }
}

pub(crate) fn error_json_from_message(msg: &str) -> serde_json::Value {
    let code = error_code_for_message(msg);
    let http_status = if code == "permission_denied" {
        Some(403)
    } else {
        extract_graph_http_status(msg)
    };
    let mut err_obj = json!({
        "code": code,
        "message": msg,
    });
    if let Some(status) = http_status {
        err_obj["http_status"] = json!(status);
    }
    json!({
        "ok": false,
        "error": err_obj,
    })
}

pub(crate) fn error_json(err: &anyhow::Error) -> serde_json::Value {
    let message = format!("{err:#}");
    let mut err_obj = if let Some(amb) = err.downcast_ref::<resolver::AmbiguousTarget>() {
        json!({
            "code": "target_ambiguous",
            "message": message,
            "candidates": amb.candidates,
        })
    } else {
        let code = error_code_for_message(&message);
        let http_status = if code == "permission_denied" {
            Some(403)
        } else {
            extract_graph_http_status(&message)
        };
        let mut obj = json!({
            "code": code,
            "message": message,
        });
        if let Some(status) = http_status {
            obj["http_status"] = json!(status);
        }
        if let Some(unv) = err.downcast_ref::<resolver::UnverifiedTarget>() {
            obj["candidates"] = json!(unv.candidates);
        }
        if let Some(det) = err.downcast_ref::<DetailedError>() {
            obj["details"] = det.details.clone();
        }
        obj
    };
    if let Some(det) = err.downcast_ref::<DetailedError>() {
        if err_obj.get("details").is_none() {
            err_obj["details"] = det.details.clone();
        }
    }
    json!({
        "ok": false,
        "error": err_obj,
    })
}

pub(crate) async fn wrap_graph_permission_error(
    graph: &GraphClient,
    err: anyhow::Error,
) -> anyhow::Error {
    let raw = format!("{err:#}");
    let token = graph.auth().current_tokens().await.map(|t| t.access_token);
    if let Some(explained) = explain_graph_permission_error(&raw, token.as_deref()) {
        anyhow::anyhow!("{explained}\nRaw error: {raw}")
    } else {
        err
    }
}
