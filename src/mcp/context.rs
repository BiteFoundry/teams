//! Shared MCP execution context helpers (blocking storage runner, Graph error mapping, target resolution).

use anyhow::Result;

use crate::{cli, graph::GraphClient, models::ConversationSummary, resolver, storage::Storage};

pub(super) async fn with_storage<T, F>(storage: &Storage, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Storage) -> Result<T> + Send + 'static,
{
    let storage = storage.clone();
    tokio::task::spawn_blocking(move || f(&storage))
        .await
        .map_err(|err| anyhow::anyhow!("storage task panicked: {err}"))?
}

pub(super) async fn map_graph_result<T>(graph: &GraphClient, res: Result<T>) -> Result<T, String> {
    match res {
        Ok(val) => Ok(val),
        Err(err) => Err(format_error(
            cli::wrap_graph_permission_error(graph, err).await,
        )),
    }
}

pub(super) async fn resolve_target_mcp(
    storage: &Storage,
    graph: &GraphClient,
    target: &str,
    offline: bool,
) -> Result<ConversationSummary, String> {
    if offline {
        let target_owned = target.to_string();
        return with_storage(storage, move |s| {
            let cached = s.list_conversations()?;
            resolver::resolve_from_slice(&cached, &target_owned)
        })
        .await
        .map_err(format_error);
    }

    map_graph_result(
        graph,
        cli::resolve_target(storage, graph, target, false).await,
    )
    .await
}

pub(super) fn format_error(error: anyhow::Error) -> String {
    format!("{error:#}")
}
