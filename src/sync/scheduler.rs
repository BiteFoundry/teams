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

enum ActiveStepOutcome {
    Completed,
    FocusChanged,
    Shutdown,
}

enum LaneStep {
    Continue,
    Shutdown,
}

struct FastLaneRunner {
    graph: GraphClient,
    storage: Storage,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
    shared: Arc<SyncSharedState>,
    focus_rx: watch::Receiver<FocusTarget>,
    nudge_rx: mpsc::UnboundedReceiver<SyncCommand>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    bg_tx: mpsc::UnboundedSender<SyncCommand>,
    active_ms: u64,
    resume_min_gap: Duration,
    active_backoff: PeriodicBackoffTracker,
    restricted_convs: HashSet<String>,
    last_active_sig: HashMap<String, u64>,
    active_err_backoff: ErrorBackoffState,
    last_active_sync_at: Option<Instant>,
    pending_focus_sync: bool,
}

impl FastLaneRunner {
    async fn run_active_sync_cancellable(
        &mut self,
        focus: &FocusTarget,
        is_periodic: bool,
    ) -> ActiveSyncRunOutcome {
        let check_focus_rx = self.focus_rx.clone();
        tokio::select! {
            biased;
            _ = self.shutdown_rx.changed() => {
                if *self.shutdown_rx.borrow() {
                    ActiveSyncRunOutcome::Shutdown
                } else {
                    ActiveSyncRunOutcome::Completed(Ok(()))
                }
            }
            changed = self.focus_rx.changed() => {
                if changed.is_err() {
                    ActiveSyncRunOutcome::Shutdown
                } else {
                    ActiveSyncRunOutcome::FocusChanged
                }
            }
            res = sync_active_focus_inner(
                focus,
                &self.graph,
                &self.storage,
                &self.event_tx,
                &mut self.last_active_sig,
                is_periodic,
                Some(&check_focus_rx),
            ) => ActiveSyncRunOutcome::Completed(res),
        }
    }

    async fn run_active_sync_step(
        &mut self,
        focus: &FocusTarget,
        is_periodic: bool,
    ) -> ActiveStepOutcome {
        match self.run_active_sync_cancellable(focus, is_periodic).await {
            ActiveSyncRunOutcome::Completed(Ok(())) => {
                self.last_active_sync_at = Some(Instant::now());
                if self.active_err_backoff.record_success() {
                    let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                        busy: false,
                        summary: "Synced".to_string(),
                    });
                }
                ActiveStepOutcome::Completed
            }
            ActiveSyncRunOutcome::Completed(Err(err)) => {
                handle_lane1_error(
                    &err,
                    focus,
                    &self.shared,
                    &mut self.restricted_convs,
                    &mut self.active_err_backoff,
                    &self.event_tx,
                );
                ActiveStepOutcome::Completed
            }
            ActiveSyncRunOutcome::FocusChanged => {
                self.pending_focus_sync = true;
                ActiveStepOutcome::FocusChanged
            }
            ActiveSyncRunOutcome::Shutdown => ActiveStepOutcome::Shutdown,
        }
    }

    async fn handle_pending_focus_sync(&mut self, active_tick: &mut time::Interval) -> LaneStep {
        self.pending_focus_sync = false;
        let now = Instant::now();
        self.shared.record_activity(now);
        let focus = self.focus_rx.borrow_and_update().clone();
        let is_restricted = focus
            .target
            .as_ref()
            .is_some_and(|t| self.restricted_convs.contains(&t.conv_key()));
        if !is_restricted
            && !self.shared.is_auth_paused(now)
            && !self.active_err_backoff.is_backed_off(now)
        {
            match self.run_active_sync_step(&focus, false).await {
                ActiveStepOutcome::Completed => {}
                ActiveStepOutcome::FocusChanged => return LaneStep::Continue,
                ActiveStepOutcome::Shutdown => return LaneStep::Shutdown,
            }
        }
        active_tick.reset();
        LaneStep::Continue
    }

    async fn handle_sync_channel_history(&mut self, team_id: &str, channel_id: &str) {
        self.shared.record_activity(Instant::now());
        self.shared.clear_auth_pause();
        let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
            busy: true,
            summary: "Syncing channel history...".to_string(),
        });
        match sync_channel_history(
            team_id,
            channel_id,
            &self.graph,
            &self.storage,
            &self.event_tx,
        )
        .await
        {
            Ok(()) => {
                self.active_err_backoff.record_success();
                let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                    busy: false,
                    summary: "Synced".to_string(),
                });
            }
            Err(err) => {
                let _ = self.event_tx.send(CoreEvent::SyncError(format!(
                    "Failed to sync channel: {err}"
                )));
                let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                    busy: false,
                    summary: POLL_RETRY_SUMMARY.to_string(),
                });
            }
        }
    }

    async fn handle_resume_check(
        &mut self,
        now: Instant,
        should_resume: bool,
        active_tick: &mut time::Interval,
    ) -> LaneStep {
        let throttled = self
            .last_active_sync_at
            .is_some_and(|t| now.saturating_duration_since(t) < self.resume_min_gap);
        if should_resume
            && !throttled
            && !self.shared.is_auth_paused(now)
            && !self.active_err_backoff.is_backed_off(now)
        {
            let focus = self.focus_rx.borrow_and_update().clone();
            let allowed = focus
                .target
                .as_ref()
                .is_some_and(|t| !self.restricted_convs.contains(&t.conv_key()));
            if allowed {
                match self.run_active_sync_step(&focus, true).await {
                    ActiveStepOutcome::Completed => active_tick.reset(),
                    ActiveStepOutcome::FocusChanged => return LaneStep::Continue,
                    ActiveStepOutcome::Shutdown => return LaneStep::Shutdown,
                }
            }
        }
        LaneStep::Continue
    }

    async fn handle_command(
        &mut self,
        cmd: Option<SyncCommand>,
        active_tick: &mut time::Interval,
    ) -> LaneStep {
        match cmd {
            None | Some(SyncCommand::Shutdown) => {
                let _ = self.shutdown_tx.send(true);
                LaneStep::Shutdown
            }
            Some(cmd @ SyncCommand::RefreshConversations) => {
                self.shared.record_activity(Instant::now());
                self.shared.clear_auth_pause();
                self.restricted_convs.clear();
                let _ = self.bg_tx.send(cmd);
                LaneStep::Continue
            }
            Some(SyncCommand::SyncActiveNow) => {
                self.shared.record_activity(Instant::now());
                self.shared.clear_auth_pause();
                self.restricted_convs.clear();
                self.active_err_backoff.reset_window();
                let focus = self.focus_rx.borrow_and_update().clone();
                match self.run_active_sync_step(&focus, false).await {
                    ActiveStepOutcome::Completed => {
                        active_tick.reset();
                        LaneStep::Continue
                    }
                    ActiveStepOutcome::FocusChanged => LaneStep::Continue,
                    ActiveStepOutcome::Shutdown => LaneStep::Shutdown,
                }
            }
            Some(SyncCommand::SyncChannelHistory {
                team_id,
                channel_id,
            }) => {
                self.handle_sync_channel_history(&team_id, &channel_id)
                    .await;
                LaneStep::Continue
            }
            Some(SyncCommand::NotifyUserActivity) => {
                let now = Instant::now();
                let (prev_idle, _) = self.shared.idle_snapshot(now);
                self.shared.record_activity(now);
                let returning_from_idle = prev_idle >= Duration::from_secs(IDLE_THRESHOLD_SECS);
                self.handle_resume_check(now, returning_from_idle, active_tick)
                    .await
            }
            Some(SyncCommand::SetWindowFocus { focused }) => {
                let now = Instant::now();
                let (prev_idle, _) = self.shared.idle_snapshot(now);
                let next_state = if focused {
                    WindowFocusState::Focused
                } else {
                    WindowFocusState::Unfocused
                };
                let prev_focus = self.shared.set_window_focus(next_state);
                if focused {
                    self.shared.record_activity(now);
                    let should_resume_check = prev_focus == WindowFocusState::Unfocused
                        || prev_idle >= Duration::from_secs(IDLE_THRESHOLD_SECS);
                    return self
                        .handle_resume_check(now, should_resume_check, active_tick)
                        .await;
                }
                LaneStep::Continue
            }
        }
    }

    async fn handle_active_tick(&mut self) -> LaneStep {
        let now = Instant::now();
        let (idle, seq) = self.shared.idle_snapshot(now);
        let mult = effective_active_idle_multiplier(self.shared.window_focus(), idle);
        if self.active_backoff.on_tick_with_multiplier(mult, seq)
            && !self.shared.is_auth_paused(now)
            && !self.active_err_backoff.is_backed_off(now)
        {
            let focus = self.focus_rx.borrow_and_update().clone();
            let allowed = focus
                .target
                .as_ref()
                .is_some_and(|t| !self.restricted_convs.contains(&t.conv_key()));
            if allowed
                && matches!(
                    self.run_active_sync_step(&focus, true).await,
                    ActiveStepOutcome::Shutdown
                )
            {
                return LaneStep::Shutdown;
            }
        }
        LaneStep::Continue
    }

    async fn run(mut self) {
        let mut active_tick = time::interval(Duration::from_millis(self.active_ms));
        active_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        // Consume initial immediate tick so startup isn't flooded simultaneously before focus/commands arrive.
        active_tick.tick().await;

        loop {
            if *self.shutdown_rx.borrow() {
                break;
            }
            if self.pending_focus_sync {
                if matches!(
                    self.handle_pending_focus_sync(&mut active_tick).await,
                    LaneStep::Shutdown
                ) {
                    break;
                }
                continue;
            }

            tokio::select! {
                _ = self.shutdown_rx.changed() => {
                    if *self.shutdown_rx.borrow() {
                        break;
                    }
                }
                cmd = self.nudge_rx.recv() => {
                    if matches!(
                        self.handle_command(cmd, &mut active_tick).await,
                        LaneStep::Shutdown
                    ) {
                        break;
                    }
                }
                changed = self.focus_rx.changed() => {
                    if changed.is_err() {
                        let _ = self.shutdown_tx.send(true);
                        break;
                    }
                    self.pending_focus_sync = true;
                }
                _ = active_tick.tick() => {
                    if matches!(self.handle_active_tick().await, LaneStep::Shutdown) {
                        break;
                    }
                }
            }
        }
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
    let (focus_tx, focus_rx) = watch::channel(FocusTarget::default());
    let (nudge_tx, nudge_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (bg_tx, bg_rx) = mpsc::unbounded_channel::<SyncCommand>();

    let active_ms = config.active_poll_ms.max(250);
    let chat_ms = config.chat_poll_ms.max(500);
    let channel_ms = config.channel_poll_ms.max(1_000);
    let resume_min_gap = Duration::from_millis((active_ms / 2).clamp(250, 1_500));
    let config_pinned: HashSet<String> = config.pinned_convs.iter().cloned().collect();
    let shared = Arc::new(SyncSharedState::new());

    // Lane 1: Fast Interactive Lane (active conversation/thread polling + immediate commands)
    let fast_lane = FastLaneRunner {
        graph: graph.clone(),
        storage: storage.clone(),
        event_tx: event_tx.clone(),
        shared: Arc::clone(&shared),
        focus_rx,
        nudge_rx,
        shutdown_tx,
        shutdown_rx: shutdown_rx.clone(),
        bg_tx,
        active_ms,
        resume_min_gap,
        active_backoff: PeriodicBackoffTracker::default(),
        restricted_convs: HashSet::new(),
        last_active_sig: HashMap::new(),
        active_err_backoff: ErrorBackoffState::new(active_ms),
        last_active_sync_at: None,
        pending_focus_sync: false,
    };
    tokio::spawn(fast_lane.run());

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
