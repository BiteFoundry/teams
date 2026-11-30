//! Adaptive idle/error backoff, focus tracking (via [`bitefoundry_runtime::sync`]), and
//! Microsoft Graph sync error classification.

#[cfg(test)]
pub(crate) use bitefoundry_runtime::sync::idle_multiplier;
pub(crate) use bitefoundry_runtime::sync::{
    effective_active_idle_multiplier, ErrorBackoffState, PeriodicBackoffTracker, SyncSharedState,
    WindowFocusState,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncErrorKind {
    Forbidden403,
    Unauthorized401,
    /// The response status was 404: the target (a deleted channel, a left team) is gone.
    NotFound404,
    Transient,
}

fn extract_error_detail_for_status(lower: &str) -> &str {
    if let Some(idx) = lower.find("graph api error (") {
        let rest = &lower[idx..];
        if let Some((_, tail)) = rest.split_once("): ") {
            return tail;
        }
        return rest;
    }
    lower
}

pub(crate) fn classify_sync_error(err: &anyhow::Error) -> SyncErrorKind {
    let full = format!("{err:#}");
    // The parsed response status decides first; a "403"/"401" inside an id, a URL or the
    // error body must not change the class of a different response.
    match crate::graph::extract_graph_http_status(&full) {
        Some(403) => return SyncErrorKind::Forbidden403,
        Some(401) => return SyncErrorKind::Unauthorized401,
        Some(404) => return SyncErrorKind::NotFound404,
        _ => {}
    }
    let lower = full.to_ascii_lowercase();

    if lower.contains("forbidden")
        || lower.contains("authorization_requestdenied")
        || lower.contains("insufficient")
        || lower.contains("aclcheckfailed")
    {
        return SyncErrorKind::Forbidden403;
    }

    if lower.contains("unauthorized") || lower.contains("token expired") {
        return SyncErrorKind::Unauthorized401;
    }

    SyncErrorKind::Transient
}

pub(crate) fn is_expired_delta_error(err: &anyhow::Error) -> bool {
    let lower = format!("{err:#}").to_ascii_lowercase();
    let detail = extract_error_detail_for_status(&lower);
    detail.contains("410")
        || detail.contains("400")
        || lower.contains("resyncrequired")
        || lower.contains("syncstatenotfound")
}
