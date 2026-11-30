//! Tier-3 user presence polling with change-detection cache.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use tokio::sync::mpsc;

use crate::{
    graph::GraphClient,
    models::{ConversationKind, CoreEvent, PresenceStatus},
    storage::Storage,
};

use super::{run_storage, MAX_POLLED_PRESENCE_PEERS};

pub(super) type PresencePollCache = HashMap<String, (String, String)>;

pub(super) async fn poll_presences_tier3_with_cache(
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    presence_cache: &mut PresencePollCache,
) -> Result<()> {
    let convs = run_storage(storage, |st| st.list_conversations()).await?;
    let mut seen = HashSet::new();
    let mut user_ids = Vec::new();
    for c in convs {
        if c.kind == ConversationKind::OneOnOne {
            if let Some(uid) = c.peer_user_id {
                if seen.insert(uid.clone()) {
                    user_ids.push(uid);
                    if user_ids.len() >= MAX_POLLED_PRESENCE_PEERS {
                        break;
                    }
                }
            }
        }
    }
    if user_ids.is_empty() {
        return Ok(());
    }

    let presences = graph.get_presences_by_user_ids(&user_ids).await?;
    let changed: Vec<PresenceStatus> = presences
        .into_iter()
        .filter(|p| {
            presence_cache
                .get(&p.user_id)
                .is_none_or(|(avail, act)| avail != &p.availability || act != &p.activity)
        })
        .collect();

    if !changed.is_empty() {
        let to_upsert = changed.clone();
        run_storage(storage, move |st| st.upsert_presences(&to_upsert)).await?;
        for p in &changed {
            presence_cache.insert(
                p.user_id.clone(),
                (p.availability.clone(), p.activity.clone()),
            );
        }
        let _ = event_tx.send(CoreEvent::PresenceUpdated(changed));
    }

    Ok(())
}
