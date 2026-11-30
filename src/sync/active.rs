//! Fast interactive lane: active conversation and thread synchronization.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use tokio::sync::{mpsc, watch};

use crate::{
    graph::GraphClient,
    models::{ConversationTarget, CoreEvent, SyncCursor},
    storage::Storage,
};

use super::{
    backoff::is_expired_delta_error, channels::clear_channel_delta_cursor,
    compute_messages_signature, filter_changed_messages, run_storage,
    save_initial_history_cursor_if_absent, FocusTarget,
};

#[cfg_attr(not(test), allow(dead_code))]
pub(super) async fn sync_active_focus(
    focus: &FocusTarget,
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
) -> Result<()> {
    let mut sigs = HashMap::new();
    sync_active_focus_with_state(focus, graph, storage, event_tx, &mut sigs, false).await
}

pub(super) fn is_focus_still_current(
    live_focus_rx: Option<&watch::Receiver<FocusTarget>>,
    expected: &FocusTarget,
) -> bool {
    match live_focus_rx {
        Some(rx) => !rx.has_changed().unwrap_or(false) && *rx.borrow() == *expected,
        None => true,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) async fn sync_active_focus_with_state(
    focus: &FocusTarget,
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    last_active_sig: &mut HashMap<String, u64>,
    is_periodic: bool,
) -> Result<()> {
    sync_active_focus_inner(
        focus,
        graph,
        storage,
        event_tx,
        last_active_sig,
        is_periodic,
        None,
    )
    .await
}

pub(super) async fn sync_active_focus_inner(
    focus: &FocusTarget,
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    last_active_sig: &mut HashMap<String, u64>,
    is_periodic: bool,
    live_focus_rx: Option<&watch::Receiver<FocusTarget>>,
) -> Result<()> {
    let Some(target) = &focus.target else {
        return Ok(());
    };
    let conv_key = target.conv_key();

    match target {
        ConversationTarget::Chat { .. } => {
            let (messages, next_link) = graph.list_messages_page(target, 50, None).await?;
            if !is_focus_still_current(live_focus_rx, focus) {
                return Ok(());
            }
            let sig = compute_messages_signature(&messages);
            let prev_sig = last_active_sig.get(&conv_key).copied();
            if is_periodic && prev_sig == Some(sig) {
                return Ok(());
            }

            let key_for_db = conv_key.clone();
            let (changed_ids, changed_messages) = run_storage(storage, move |st| {
                let outcome = st.upsert_messages_detailed(&messages)?;
                save_initial_history_cursor_if_absent(st, &key_for_db, &messages, next_link)?;
                let filtered = filter_changed_messages(messages, &outcome.changed_ids);
                Ok((outcome.changed_ids, filtered))
            })
            .await?;
            if !is_focus_still_current(live_focus_rx, focus) {
                return Ok(());
            }
            last_active_sig.insert(conv_key.clone(), sig);

            if !is_periodic || prev_sig.is_none() || !changed_ids.is_empty() {
                let _ = event_tx.send(CoreEvent::MessagesUpdated {
                    conv_key,
                    parent_msg_id: None,
                    messages: changed_messages,
                    notify_candidate: None,
                    changed_msg_ids: Some(changed_ids),
                });
            }
        }
        ConversationTarget::Channel {
            team_id,
            channel_id,
        } => {
            let key_for_cursor = conv_key.clone();
            let cursor =
                run_storage(storage, move |st| st.get_sync_cursor(&key_for_cursor)).await?;
            let requested_at = chrono::Utc::now();
            let delta_fut = graph.sync_channel_messages_delta(
                team_id,
                channel_id,
                cursor.as_ref().and_then(|c| c.delta_link.as_deref()),
            );
            let replies_fut = async {
                match &focus.thread_root_id {
                    Some(root_id) => Some((
                        root_id.clone(),
                        graph
                            .list_thread_replies(team_id, channel_id, root_id, 200)
                            .await,
                    )),
                    None => None,
                }
            };
            let (delta_res, replies_opt) = tokio::join!(delta_fut, replies_fut);
            if !is_focus_still_current(live_focus_rx, focus) {
                return Ok(());
            }

            match delta_res {
                Ok((messages, new_delta_link)) => {
                    let oldest_ts = messages
                        .iter()
                        .map(|m| m.created_at.as_str())
                        .min()
                        .map(str::to_string)
                        .or_else(|| cursor.as_ref().and_then(|c| c.oldest_msg_ts.clone()));
                    let effective_delta_link = new_delta_link
                        .or_else(|| cursor.as_ref().and_then(|c| c.delta_link.clone()));
                    let new_cursor = SyncCursor {
                        scope_key: conv_key.clone(),
                        delta_link: effective_delta_link,
                        oldest_msg_ts: oldest_ts,
                        synced_at: requested_at.to_rfc3339(),
                    };

                    let sig = compute_messages_signature(&messages);
                    let prev_sig = last_active_sig.get(&conv_key).copied();

                    let msgs_for_db = messages.clone();
                    let outcome = run_storage(storage, move |st| {
                        st.apply_channel_delta(
                            cursor.as_ref(),
                            &new_cursor,
                            &msgs_for_db,
                            &HashSet::new(),
                        )
                    })
                    .await?;
                    if !is_focus_still_current(live_focus_rx, focus) {
                        return Ok(());
                    }

                    if let Some(outcome) = outcome.filter(|_| !messages.is_empty()) {
                        last_active_sig.insert(conv_key.clone(), sig);
                        if !is_periodic || prev_sig.is_none() || !outcome.changed_ids.is_empty() {
                            let changed_ids = if outcome.changed_ids.is_empty() {
                                None
                            } else {
                                Some(outcome.changed_ids)
                            };
                            let _ = event_tx.send(CoreEvent::MessagesUpdated {
                                conv_key: conv_key.clone(),
                                parent_msg_id: None,
                                messages,
                                notify_candidate: None,
                                changed_msg_ids: changed_ids,
                            });
                        }
                    }
                }
                Err(err) => {
                    if !is_expired_delta_error(&err) {
                        return Err(err);
                    }
                    let Some(cleared_cursor) =
                        clear_channel_delta_cursor(storage, &conv_key, cursor).await?
                    else {
                        return Ok(());
                    };

                    let (messages, next_link) = graph.list_messages_page(target, 50, None).await?;
                    if !is_focus_still_current(live_focus_rx, focus) {
                        return Ok(());
                    }
                    let sig = compute_messages_signature(&messages);
                    let prev_sig = last_active_sig.get(&conv_key).copied();
                    if !(is_periodic && prev_sig == Some(sig)) {
                        let msgs_for_db = messages.clone();
                        let key_for_db = conv_key.clone();
                        let outcome = run_storage(storage, move |st| {
                            let outcome = st.apply_channel_delta(
                                Some(&cleared_cursor),
                                &cleared_cursor,
                                &msgs_for_db,
                                &HashSet::new(),
                            )?;
                            if outcome.is_some() {
                                save_initial_history_cursor_if_absent(
                                    st,
                                    &key_for_db,
                                    &msgs_for_db,
                                    next_link,
                                )?;
                            }
                            Ok(outcome)
                        })
                        .await?;
                        if !is_focus_still_current(live_focus_rx, focus) {
                            return Ok(());
                        }
                        let Some(outcome) = outcome else {
                            return Ok(());
                        };
                        last_active_sig.insert(conv_key.clone(), sig);

                        if !is_periodic || prev_sig.is_none() || !outcome.changed_ids.is_empty() {
                            let _ = event_tx.send(CoreEvent::MessagesUpdated {
                                conv_key: conv_key.clone(),
                                parent_msg_id: None,
                                messages,
                                notify_candidate: None,
                                changed_msg_ids: None,
                            });
                        }
                    }
                }
            }

            if let Some((root_id, replies_res)) = replies_opt {
                if !is_focus_still_current(live_focus_rx, focus) {
                    return Ok(());
                }
                let replies = replies_res?;
                let thread_sig_key = format!("{conv_key}|thread:{root_id}");
                let sig = compute_messages_signature(&replies);
                let prev_sig = last_active_sig.get(&thread_sig_key).copied();
                if !(is_periodic && prev_sig == Some(sig)) {
                    let replies_for_db = replies.clone();
                    let changed_rows =
                        run_storage(storage, move |st| st.upsert_messages(&replies_for_db)).await?;
                    if !is_focus_still_current(live_focus_rx, focus) {
                        return Ok(());
                    }
                    last_active_sig.insert(thread_sig_key, sig);

                    if !is_periodic || prev_sig.is_none() || changed_rows > 0 {
                        let _ = event_tx.send(CoreEvent::MessagesUpdated {
                            conv_key,
                            parent_msg_id: Some(root_id),
                            messages: replies,
                            notify_candidate: None,
                            changed_msg_ids: None,
                        });
                    }
                }
            }
        }
    }

    Ok(())
}
