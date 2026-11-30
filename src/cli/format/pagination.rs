use anyhow::{bail, Context, Result};

use crate::storage::Storage;

pub(crate) fn clamp_limit(limit: usize) -> usize {
    limit.clamp(1, 1_000)
}

pub(crate) struct Page<T> {
    pub items: Vec<T>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    pub total: usize,
}

/// Offset paging over a fully loaded list. A cursor is "<offset>-<stamp>"; the stamp ties it
/// to one completed fetch of one resource, so a cursor from another list or an older fetch is rejected.
pub(crate) fn paginate<T>(
    items: Vec<T>,
    limit: usize,
    cursor: Option<&str>,
    stamp: i64,
) -> Result<Page<T>> {
    let total = items.len();
    let offset = match cursor {
        None => 0,
        Some(raw) => {
            let (offset, cursor_stamp) = raw
                .trim()
                .split_once('-')
                .and_then(|(o, s)| Some((o.parse::<usize>().ok()?, s.parse::<i64>().ok()?)))
                .filter(|(offset, _)| *offset <= total)
                .with_context(|| {
                    format!(
                        "Invalid cursor: {raw}. Pass the next_cursor value from the previous page."
                    )
                })?;
            if cursor_stamp != stamp {
                bail!(
                    "Stale cursor: {raw}. The list was refreshed or belongs to another target; start again without a cursor."
                );
            }
            offset
        }
    };
    let end = offset.saturating_add(limit).min(total);
    let has_more = end < total;
    Ok(Page {
        items: items.into_iter().skip(offset).take(limit).collect(),
        has_more,
        next_cursor: has_more.then(|| format!("{end}-{stamp}")),
        total,
    })
}

/// Milliseconds of the completed-fetch marker for a scope; None when no complete fetch was recorded.
pub(crate) fn fetch_stamp(storage: &Storage, scope_key: &str) -> Option<(i64, String)> {
    let cursor = storage.get_sync_cursor(scope_key).ok().flatten()?;
    let at = chrono::DateTime::parse_from_rfc3339(&cursor.synced_at).ok()?;
    Some((at.timestamp_millis(), cursor.synced_at))
}
