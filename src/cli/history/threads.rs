use anyhow::{bail, Result};

use super::reader::hydrate_thread_attachments;
use crate::{
    graph::GraphClient,
    models::{ConversationSummary, ConversationTarget, ThreadCoverage, ThreadView},
    storage::Storage,
};

pub(crate) fn read_thread_offline(
    storage: &Storage,
    conv: &ConversationSummary,
    root_msg_id: &str,
    limit: usize,
) -> Result<Option<(ThreadView, ThreadCoverage)>> {
    if !matches!(conv.target, ConversationTarget::Channel { .. }) {
        bail!(
            "Thread reads require a team channel target: {}",
            conv.conv_key
        );
    }
    let mut found = storage.get_fetched_thread(&conv.conv_key, root_msg_id, limit)?;
    if let Some((view, _)) = found.as_mut() {
        hydrate_thread_attachments(view);
    }
    Ok(found)
}

pub(crate) fn thread_cache_miss(root_msg_id: &str, limit: usize) -> anyhow::Error {
    anyhow::anyhow!(
        "Thread not found in local cache at reply limit {limit}: {root_msg_id}. \
         Read the thread online to cache the requested replies."
    )
}

pub(crate) async fn read_thread(
    storage: &Storage,
    graph: &GraphClient,
    conv: &ConversationSummary,
    root_msg_id: &str,
    limit: usize,
) -> Result<(ThreadView, ThreadCoverage)> {
    let ConversationTarget::Channel {
        team_id,
        channel_id,
    } = &conv.target
    else {
        bail!(
            "Thread reads require a team channel target: {}",
            conv.conv_key
        );
    };
    let (mut thread, complete) = graph
        .get_thread_with_coverage(team_id, channel_id, root_msg_id, limit)
        .await?;
    storage.save_fetched_thread(&thread, complete)?;
    hydrate_thread_attachments(&mut thread);
    let coverage = ThreadCoverage {
        has_more: !complete,
        reply_total: complete.then_some(thread.replies.len()),
    };
    Ok((thread, coverage))
}
