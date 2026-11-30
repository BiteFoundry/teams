//! Two-lane sync engine launcher and Lane 1 (Fast Interactive Lane) scheduler.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::{
    sync::{mpsc, watch},
    time::{self, MissedTickBehavior},
};

use crate::{
    config::AppConfig,
    graph::GraphClient,
    models::{CoreEvent, POLL_RETRY_SUMMARY},
    storage::Storage,
};

use super::{
    active::sync_active_focus_inner,
    background::{spawn_background_lane, BackgroundLaneArgs},
    backoff::{
        classify_sync_error, effective_active_idle_multiplier, ErrorBackoffState,
        PeriodicBackoffTracker, SyncErrorKind, SyncSharedState, WindowFocusState,
    },
    channels::sync_channel_history,
    FocusTarget, SyncCommand, SyncController, AUTH_EXPIRY_PAUSE_SECS, IDLE_THRESHOLD_SECS,
};

pub(super) fn handle_lane1_error(
    err: &anyhow::Error,
    focus: &FocusTarget,
    shared: &SyncSharedState,
    restricted_convs: &mut HashSet<String>,
    err_backoff: &mut ErrorBackoffState,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
) {
    match classify_sync_error(err) {
        SyncErrorKind::Forbidden403 | SyncErrorKind::NotFound404 => {
            if let Some(target) = &focus.target {
                restricted_convs.insert(target.conv_key());
            }
        }
        SyncErrorKind::Unauthorized401 => {
            shared.pause_auth(Instant::now(), Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS));
        }
        SyncErrorKind::Transient => {
            if err_backoff.record_transient_failure(Instant::now()) {
                let _ = event_tx.send(CoreEvent::SyncStateChanged {
                    busy: false,
                    summary: POLL_RETRY_SUMMARY.to_string(),
                });
            }
        }
    }
}

enum ActiveSyncRunOutcome {
    Completed(Result<()>),
    FocusChanged,
    Shutdown,
}

#[allow(clippy::too_many_arguments)]
async fn run_active_sync_cancellable(
    focus: &FocusTarget,
    graph: &GraphClient,
    storage: &Storage,
    event_tx: &mpsc::UnboundedSender<CoreEvent>,
    last_active_sig: &mut HashMap<String, u64>,
    is_periodic: bool,
    focus_rx: &mut watch::Receiver<FocusTarget>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> ActiveSyncRunOutcome {
    let check_focus_rx = focus_rx.clone();
    tokio::select! {
        biased;
        _ = shutdown_rx.changed() => {
            if *shutdown_rx.borrow() {
                ActiveSyncRunOutcome::Shutdown
            } else {
                ActiveSyncRunOutcome::Completed(Ok(()))
            }
        }
        changed = focus_rx.changed() => {
            if changed.is_err() {
                ActiveSyncRunOutcome::Shutdown
            } else {
                ActiveSyncRunOutcome::FocusChanged
            }
        }
        res = sync_active_focus_inner(
            focus,
            graph,
            storage,
            event_tx,
            last_active_sig,
            is_periodic,
            Some(&check_focus_rx),
        ) => ActiveSyncRunOutcome::Completed(res),
    }
}

/// Spawns the two-lane background sync engine (Fast Interactive Lane + Background Poll Lane)
/// and returns a `SyncController` handle.
pub fn spawn_sync_engine(
    config: AppConfig,
    graph: GraphClient,
    storage: Storage,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
) -> SyncController {
    let (focus_tx, mut focus_rx) = watch::channel(FocusTarget::default());
    let (nudge_tx, mut nudge_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (bg_tx, bg_rx) = mpsc::unbounded_channel::<SyncCommand>();

    let active_ms = config.active_poll_ms.max(250);
    let chat_ms = config.chat_poll_ms.max(500);
    let channel_ms = config.channel_poll_ms.max(1_000);
    let resume_min_gap = Duration::from_millis((active_ms / 2).clamp(250, 1_500));
    let config_pinned: HashSet<String> = config.pinned_convs.iter().cloned().collect();
    let shared = Arc::new(SyncSharedState::new());

    // Lane 1: Fast Interactive Lane (active conversation/thread polling + immediate commands)
    let fast_graph = graph.clone();
    let fast_storage = storage.clone();
    let fast_event_tx = event_tx.clone();
    let mut fast_shutdown_rx = shutdown_rx.clone();
    let fast_shared = Arc::clone(&shared);
    tokio::spawn(async move {
        let mut active_tick = time::interval(Duration::from_millis(active_ms));
        active_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut active_backoff = PeriodicBackoffTracker::default();
        let mut restricted_convs: HashSet<String> = HashSet::new();
        let mut last_active_sig: HashMap<String, u64> = HashMap::new();
        let mut active_err_backoff = ErrorBackoffState::new(active_ms);
        let mut last_active_sync_at: Option<Instant> = None;
        let mut pending_focus_sync = false;

        // Consume initial immediate tick so startup isn't flooded simultaneously before focus/commands arrive.
        active_tick.tick().await;

        loop {
            if *fast_shutdown_rx.borrow() {
                break;
            }
            if pending_focus_sync {
                pending_focus_sync = false;
                let now = Instant::now();
                fast_shared.record_activity(now);
                let focus = focus_rx.borrow_and_update().clone();
                let is_restricted = focus
                    .target
                    .as_ref()
                    .is_some_and(|t| restricted_convs.contains(&t.conv_key()));
                if !is_restricted
                    && !fast_shared.is_auth_paused(now)
                    && !active_err_backoff.is_backed_off(now)
                {
                    match run_active_sync_cancellable(
                        &focus,
                        &fast_graph,
                        &fast_storage,
                        &fast_event_tx,
                        &mut last_active_sig,
                        false,
                        &mut focus_rx,
                        &mut fast_shutdown_rx,
                    )
                    .await
                    {
                        ActiveSyncRunOutcome::Completed(Ok(())) => {
                            last_active_sync_at = Some(Instant::now());
                            if active_err_backoff.record_success() {
                                let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                    busy: false,
                                    summary: "Synced".to_string(),
                                });
                            }
                        }
                        ActiveSyncRunOutcome::Completed(Err(err)) => {
                            handle_lane1_error(
                                &err,
                                &focus,
                                &fast_shared,
                                &mut restricted_convs,
                                &mut active_err_backoff,
                                &fast_event_tx,
                            );
                        }
                        ActiveSyncRunOutcome::FocusChanged => {
                            pending_focus_sync = true;
                            continue;
                        }
                        ActiveSyncRunOutcome::Shutdown => break,
                    }
                }
                active_tick.reset();
                continue;
            }

            tokio::select! {
                _ = fast_shutdown_rx.changed() => {
                    if *fast_shutdown_rx.borrow() {
                        break;
                    }
                }
                cmd = nudge_rx.recv() => {
                    match cmd {
                        None | Some(SyncCommand::Shutdown) => {
                            let _ = shutdown_tx.send(true);
                            break;
                        }
                        Some(cmd @ SyncCommand::RefreshConversations) => {
                            fast_shared.record_activity(Instant::now());
                            fast_shared.clear_auth_pause();
                            restricted_convs.clear();
                            let _ = bg_tx.send(cmd);
                        }
                        Some(SyncCommand::SyncActiveNow) => {
                            fast_shared.record_activity(Instant::now());
                            fast_shared.clear_auth_pause();
                            restricted_convs.clear();
                            active_err_backoff.reset_window();
                            let focus = focus_rx.borrow_and_update().clone();
                            match run_active_sync_cancellable(
                                &focus,
                                &fast_graph,
                                &fast_storage,
                                &fast_event_tx,
                                &mut last_active_sig,
                                false,
                                &mut focus_rx,
                                &mut fast_shutdown_rx,
                            )
                            .await
                            {
                                ActiveSyncRunOutcome::Completed(Ok(())) => {
                                    last_active_sync_at = Some(Instant::now());
                                    if active_err_backoff.record_success() {
                                        let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                            busy: false,
                                            summary: "Synced".to_string(),
                                        });
                                    }
                                }
                                ActiveSyncRunOutcome::Completed(Err(err)) => {
                                    handle_lane1_error(
                                        &err,
                                        &focus,
                                        &fast_shared,
                                        &mut restricted_convs,
                                        &mut active_err_backoff,
                                        &fast_event_tx,
                                    );
                                }
                                ActiveSyncRunOutcome::FocusChanged => {
                                    pending_focus_sync = true;
                                    continue;
                                }
                                ActiveSyncRunOutcome::Shutdown => break,
                            }
                            active_tick.reset();
                        }
                        Some(SyncCommand::SyncChannelHistory { team_id, channel_id }) => {
                            fast_shared.record_activity(Instant::now());
                            fast_shared.clear_auth_pause();
                            let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                busy: true,
                                summary: "Syncing channel history...".to_string(),
                            });
                            match sync_channel_history(&team_id, &channel_id, &fast_graph, &fast_storage, &fast_event_tx).await {
                                Ok(()) => {
                                    active_err_backoff.record_success();
                                    let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                        busy: false,
                                        summary: "Synced".to_string(),
                                    });
                                }
                                Err(err) => {
                                    let _ = fast_event_tx.send(CoreEvent::SyncError(format!("Failed to sync channel: {err}")));
                                    let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                        busy: false,
                                        summary: POLL_RETRY_SUMMARY.to_string(),
                                    });
                                }
                            }
                        }
                        Some(SyncCommand::NotifyUserActivity) => {
                            let now = Instant::now();
                            let (prev_idle, _) = fast_shared.idle_snapshot(now);
                            fast_shared.record_activity(now);
                            let returning_from_idle =
                                prev_idle >= Duration::from_secs(IDLE_THRESHOLD_SECS);
                            let throttled = last_active_sync_at
                                .is_some_and(|t| now.saturating_duration_since(t) < resume_min_gap);
                            if returning_from_idle
                                && !throttled
                                && !fast_shared.is_auth_paused(now)
                                && !active_err_backoff.is_backed_off(now)
                            {
                                let focus = focus_rx.borrow_and_update().clone();
                                let allowed = focus
                                    .target
                                    .as_ref()
                                    .is_some_and(|t| !restricted_convs.contains(&t.conv_key()));
                                if allowed {
                                    match run_active_sync_cancellable(
                                        &focus,
                                        &fast_graph,
                                        &fast_storage,
                                        &fast_event_tx,
                                        &mut last_active_sig,
                                        true,
                                        &mut focus_rx,
                                        &mut fast_shutdown_rx,
                                    )
                                    .await
                                    {
                                        ActiveSyncRunOutcome::Completed(Ok(())) => {
                                            last_active_sync_at = Some(Instant::now());
                                            if active_err_backoff.record_success() {
                                                let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                                    busy: false,
                                                    summary: "Synced".to_string(),
                                                });
                                            }
                                            active_tick.reset();
                                        }
                                        ActiveSyncRunOutcome::Completed(Err(err)) => {
                                            handle_lane1_error(
                                                &err,
                                                &focus,
                                                &fast_shared,
                                                &mut restricted_convs,
                                                &mut active_err_backoff,
                                                &fast_event_tx,
                                            );
                                            active_tick.reset();
                                        }
                                        ActiveSyncRunOutcome::FocusChanged => {
                                            pending_focus_sync = true;
                                            continue;
                                        }
                                        ActiveSyncRunOutcome::Shutdown => break,
                                    }
                                }
                            }
                        }
                        Some(SyncCommand::SetWindowFocus { focused }) => {
                            let now = Instant::now();
                            let (prev_idle, _) = fast_shared.idle_snapshot(now);
                            let next_state = if focused {
                                WindowFocusState::Focused
                            } else {
                                WindowFocusState::Unfocused
                            };
                            let prev_focus = fast_shared.set_window_focus(next_state);
                            if focused {
                                fast_shared.record_activity(now);
                                let should_resume_check = prev_focus == WindowFocusState::Unfocused
                                    || prev_idle >= Duration::from_secs(IDLE_THRESHOLD_SECS);
                                let throttled = last_active_sync_at.is_some_and(|t| {
                                    now.saturating_duration_since(t) < resume_min_gap
                                });
                                if should_resume_check
                                    && !throttled
                                    && !fast_shared.is_auth_paused(now)
                                    && !active_err_backoff.is_backed_off(now)
                                {
                                    let focus = focus_rx.borrow_and_update().clone();
                                    let allowed = focus
                                        .target
                                        .as_ref()
                                        .is_some_and(|t| !restricted_convs.contains(&t.conv_key()));
                                    if allowed {
                                        match run_active_sync_cancellable(
                                            &focus,
                                            &fast_graph,
                                            &fast_storage,
                                            &fast_event_tx,
                                            &mut last_active_sig,
                                            true,
                                            &mut focus_rx,
                                            &mut fast_shutdown_rx,
                                        )
                                        .await
                                        {
                                            ActiveSyncRunOutcome::Completed(Ok(())) => {
                                                last_active_sync_at = Some(Instant::now());
                                                if active_err_backoff.record_success() {
                                                    let _ = fast_event_tx.send(
                                                        CoreEvent::SyncStateChanged {
                                                            busy: false,
                                                            summary: "Synced".to_string(),
                                                        },
                                                    );
                                                }
                                                active_tick.reset();
                                            }
                                            ActiveSyncRunOutcome::Completed(Err(err)) => {
                                                handle_lane1_error(
                                                    &err,
                                                    &focus,
                                                    &fast_shared,
                                                    &mut restricted_convs,
                                                    &mut active_err_backoff,
                                                    &fast_event_tx,
                                                );
                                                active_tick.reset();
                                            }
                                            ActiveSyncRunOutcome::FocusChanged => {
                                                pending_focus_sync = true;
                                                continue;
                                            }
                                            ActiveSyncRunOutcome::Shutdown => break,
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                changed = focus_rx.changed() => {
                    if changed.is_err() {
                        let _ = shutdown_tx.send(true);
                        break;
                    }
                    pending_focus_sync = true;
                }
                _ = active_tick.tick() => {
                    let now = Instant::now();
                    let (idle, seq) = fast_shared.idle_snapshot(now);
                    let mult = effective_active_idle_multiplier(fast_shared.window_focus(), idle);
                    if active_backoff.on_tick_with_multiplier(mult, seq)
                        && !fast_shared.is_auth_paused(now)
                        && !active_err_backoff.is_backed_off(now)
                    {
                        let focus = focus_rx.borrow_and_update().clone();
                        let allowed = focus
                            .target
                            .as_ref()
                            .is_some_and(|t| !restricted_convs.contains(&t.conv_key()));
                        if allowed {
                            match run_active_sync_cancellable(
                                &focus,
                                &fast_graph,
                                &fast_storage,
                                &fast_event_tx,
                                &mut last_active_sig,
                                true,
                                &mut focus_rx,
                                &mut fast_shutdown_rx,
                            )
                            .await
                            {
                                ActiveSyncRunOutcome::Completed(Ok(())) => {
                                    last_active_sync_at = Some(Instant::now());
                                    if active_err_backoff.record_success() {
                                        let _ = fast_event_tx.send(CoreEvent::SyncStateChanged {
                                            busy: false,
                                            summary: "Synced".to_string(),
                                        });
                                    }
                                }
                                ActiveSyncRunOutcome::Completed(Err(err)) => {
                                    handle_lane1_error(
                                        &err,
                                        &focus,
                                        &fast_shared,
                                        &mut restricted_convs,
                                        &mut active_err_backoff,
                                        &fast_event_tx,
                                    );
                                }
                                ActiveSyncRunOutcome::FocusChanged => {
                                    pending_focus_sync = true;
                                    continue;
                                }
                                ActiveSyncRunOutcome::Shutdown => break,
                            }
                        }
                    }
                }
            }
        }
    });

    spawn_background_lane(BackgroundLaneArgs {
        graph,
        storage,
        event_tx,
        shared: Arc::clone(&shared),
        bg_focus_rx: focus_tx.subscribe(),
        bg_rx,
        shutdown_rx,
        config_pinned,
        chat_ms,
        channel_ms,
    });

    SyncController {
        focus_tx,
        nudge_tx,
        shared,
    }
}
