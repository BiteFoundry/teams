//! Lane 2: Background Poll Lane (chat preview diff + $batch, rotating channel delta, presence polling, bulk refreshes).

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    sync::{mpsc, watch},
    time::{self, MissedTickBehavior},
};

use crate::{
    config::AppConfig,
    graph::GraphClient,
    models::{ConversationTarget, CoreEvent, POLL_RETRY_SUMMARY},
    storage::Storage,
};

use super::{
    backoff::{
        classify_sync_error, ErrorBackoffState, PeriodicBackoffTracker, SyncErrorKind,
        SyncSharedState,
    },
    channels::{poll_channels_tier3_rotating, ChannelRotationState},
    chats::{
        poll_chats_tier2_with_rolling_cache, refresh_all_conversations_with_cache, ChatPollCache,
    },
    current_token_fingerprint, maybe_shrink_on_idle_async,
    presence::{poll_presences_tier3_with_cache, PresencePollCache},
    FocusTarget, SyncCommand, AUTH_EXPIRY_PAUSE_SECS, IDLE_THRESHOLD_SECS,
};

pub(super) struct BackgroundLaneArgs {
    pub graph: GraphClient,
    pub storage: Storage,
    pub event_tx: mpsc::UnboundedSender<CoreEvent>,
    pub shared: Arc<SyncSharedState>,
    pub bg_focus_rx: watch::Receiver<FocusTarget>,
    pub bg_rx: mpsc::UnboundedReceiver<SyncCommand>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub config_pinned: HashSet<String>,
    pub chat_ms: u64,
    pub channel_ms: u64,
}

#[derive(Clone, Copy)]
enum PollBackoffLane {
    Chat,
    Channel,
    Presence,
}

async fn load_current_pins() -> Option<HashSet<String>> {
    tokio::task::spawn_blocking(|| {
        AppConfig::load_from(&crate::config::config_file_path())
            .ok()
            .map(|cfg| cfg.pinned_convs.into_iter().collect::<HashSet<_>>())
    })
    .await
    .ok()
    .flatten()
}

struct BackgroundLaneRunner {
    graph: GraphClient,
    storage: Storage,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
    shared: Arc<SyncSharedState>,
    bg_focus_rx: watch::Receiver<FocusTarget>,
    bg_rx: mpsc::UnboundedReceiver<SyncCommand>,
    shutdown_rx: watch::Receiver<bool>,
    config_pinned: HashSet<String>,
    chat_ms: u64,
    channel_ms: u64,
    chat_backoff: PeriodicBackoffTracker,
    channel_backoff: PeriodicBackoffTracker,
    was_idle: bool,
    chat_cache: ChatPollCache,
    chat_cache_seeded: bool,
    chats_cursor_initialized: bool,
    rolling_chat_cursor: usize,
    channel_rotation: ChannelRotationState,
    restricted_channels: HashSet<String>,
    presence_cache: PresencePollCache,
    presence_disabled_for_token: Option<String>,
    chat_err_backoff: ErrorBackoffState,
    channel_err_backoff: ErrorBackoffState,
    presence_err_backoff: ErrorBackoffState,
}

impl BackgroundLaneRunner {
    fn new(args: BackgroundLaneArgs) -> Self {
        let chat_ms = args.chat_ms;
        let channel_ms = args.channel_ms;
        Self {
            graph: args.graph,
            storage: args.storage,
            event_tx: args.event_tx,
            shared: args.shared,
            bg_focus_rx: args.bg_focus_rx,
            bg_rx: args.bg_rx,
            shutdown_rx: args.shutdown_rx,
            config_pinned: args.config_pinned,
            chat_ms,
            channel_ms,
            chat_backoff: PeriodicBackoffTracker::default(),
            channel_backoff: PeriodicBackoffTracker::default(),
            was_idle: false,
            chat_cache: HashMap::new(),
            chat_cache_seeded: false,
            chats_cursor_initialized: false,
            rolling_chat_cursor: 0,
            channel_rotation: ChannelRotationState::default(),
            restricted_channels: HashSet::new(),
            presence_cache: HashMap::new(),
            presence_disabled_for_token: None,
            chat_err_backoff: ErrorBackoffState::new(chat_ms),
            channel_err_backoff: ErrorBackoffState::new(channel_ms),
            presence_err_backoff: ErrorBackoffState::new(channel_ms),
        }
    }

    fn any_degraded(&self) -> bool {
        self.chat_err_backoff.is_degraded()
            || self.channel_err_backoff.is_degraded()
            || self.presence_err_backoff.is_degraded()
    }

    fn backoff_mut(&mut self, lane: PollBackoffLane) -> &mut ErrorBackoffState {
        match lane {
            PollBackoffLane::Chat => &mut self.chat_err_backoff,
            PollBackoffLane::Channel => &mut self.channel_err_backoff,
            PollBackoffLane::Presence => &mut self.presence_err_backoff,
        }
    }

    fn record_lane_success(&mut self, lane: PollBackoffLane) {
        let was_degraded = self.any_degraded();
        self.backoff_mut(lane).record_success();
        if was_degraded && !self.any_degraded() {
            let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                busy: false,
                summary: "Synced".to_string(),
            });
        }
    }

    fn record_lane_transient_failure(&mut self, lane: PollBackoffLane, now: Instant) {
        let was_degraded = self.any_degraded();
        self.backoff_mut(lane).record_transient_failure(now);
        if !was_degraded && self.any_degraded() {
            let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                busy: false,
                summary: POLL_RETRY_SUMMARY.to_string(),
            });
        }
    }

    async fn handle_refresh_conversations(&mut self) {
        self.shared.clear_auth_pause();
        self.presence_disabled_for_token = None;
        self.restricted_channels.clear();
        self.chat_err_backoff.reset_window();
        self.channel_err_backoff.reset_window();
        self.presence_err_backoff.reset_window();
        let current_pins = load_current_pins().await;
        let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
            busy: true,
            summary: "Syncing conversations...".to_string(),
        });
        match refresh_all_conversations_with_cache(
            &self.graph,
            &self.storage,
            &self.event_tx,
            &mut self.chat_cache,
            &mut self.chat_cache_seeded,
            &mut self.chats_cursor_initialized,
            &mut self.rolling_chat_cursor,
            current_pins.as_ref().unwrap_or(&self.config_pinned),
            Some(&self.bg_focus_rx),
            None,
            Some(&mut self.presence_cache),
        )
        .await
        {
            Ok(()) => {
                self.chat_err_backoff.record_success();
                self.channel_err_backoff.record_success();
                self.presence_err_backoff.record_success();
                let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                    busy: false,
                    summary: "Synced".to_string(),
                });
            }
            Err(err) => {
                let _ = self.event_tx.send(CoreEvent::SyncError(format!(
                    "Failed to sync conversations: {err}"
                )));
                let _ = self.event_tx.send(CoreEvent::SyncStateChanged {
                    busy: false,
                    summary: POLL_RETRY_SUMMARY.to_string(),
                });
            }
        }
    }

    async fn handle_chat_tick(&mut self) {
        let now = Instant::now();
        let (idle, seq) = self.shared.idle_snapshot(now);
        maybe_shrink_on_idle_async(idle, &mut self.was_idle, &self.storage);
        if !self.chat_backoff.on_tick(idle, seq)
            || self.shared.is_auth_paused(now)
            || self.chat_err_backoff.is_backed_off(now)
        {
            return;
        }
        match poll_chats_tier2_with_rolling_cache(
            &self.graph,
            &self.storage,
            &self.event_tx,
            &mut self.chat_cache,
            &mut self.chat_cache_seeded,
            &mut self.chats_cursor_initialized,
            &mut self.rolling_chat_cursor,
        )
        .await
        {
            Ok(()) => self.record_lane_success(PollBackoffLane::Chat),
            Err(err) => match classify_sync_error(&err) {
                SyncErrorKind::Unauthorized401 => {
                    self.shared
                        .pause_auth(now, Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS));
                }
                SyncErrorKind::Forbidden403 => {
                    // Quietly back off on forbidden /me/chats without toast spam.
                    self.chat_err_backoff.record_transient_failure(now);
                }
                SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                    self.record_lane_transient_failure(PollBackoffLane::Chat, now);
                }
            },
        }
    }

    fn apply_channel_poll_result(&mut self, now: Instant, res: anyhow::Result<()>) {
        match res {
            Ok(()) => self.record_lane_success(PollBackoffLane::Channel),
            Err(err) => match classify_sync_error(&err) {
                SyncErrorKind::Unauthorized401 => {
                    self.shared
                        .pause_auth(now, Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS));
                }
                SyncErrorKind::Forbidden403 => {}
                SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                    self.record_lane_transient_failure(PollBackoffLane::Channel, now);
                }
            },
        }
    }

    fn apply_presence_poll_result(
        &mut self,
        now: Instant,
        token_fp: String,
        res: anyhow::Result<()>,
    ) {
        self.presence_disabled_for_token = None;
        match res {
            Ok(()) => self.record_lane_success(PollBackoffLane::Presence),
            Err(err) => match classify_sync_error(&err) {
                SyncErrorKind::Forbidden403 => {
                    self.presence_disabled_for_token = Some(token_fp);
                }
                SyncErrorKind::Unauthorized401 => {
                    self.shared
                        .pause_auth(now, Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS));
                }
                SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                    self.record_lane_transient_failure(PollBackoffLane::Presence, now);
                }
            },
        }
    }

    async fn handle_channel_tick(&mut self) {
        let now = Instant::now();
        let (idle, seq) = self.shared.idle_snapshot(now);
        maybe_shrink_on_idle_async(idle, &mut self.was_idle, &self.storage);
        if !self.channel_backoff.on_tick(idle, seq) || self.shared.is_auth_paused(now) {
            return;
        }

        let run_channels = !self.channel_err_backoff.is_backed_off(now);
        let run_presence = idle < Duration::from_secs(IDLE_THRESHOLD_SECS)
            && !self.presence_err_backoff.is_backed_off(now);
        let active_key = self
            .bg_focus_rx
            .borrow()
            .target
            .as_ref()
            .map(ConversationTarget::conv_key);

        let graph = &self.graph;
        let storage = &self.storage;
        let event_tx = &self.event_tx;
        let bg_focus_rx = &self.bg_focus_rx;
        let config_pinned = &self.config_pinned;
        let channel_rotation = &mut self.channel_rotation;
        let restricted_channels = &mut self.restricted_channels;
        let presence_disabled_for_token = &self.presence_disabled_for_token;
        let presence_cache = &mut self.presence_cache;

        let channel_fut = async {
            if !run_channels {
                return None;
            }
            let current_pins = load_current_pins().await;
            Some(
                poll_channels_tier3_rotating(
                    graph,
                    storage,
                    event_tx,
                    Some(bg_focus_rx),
                    current_pins.as_ref().unwrap_or(config_pinned),
                    active_key.as_deref(),
                    channel_rotation,
                    restricted_channels,
                )
                .await,
            )
        };
        let presence_fut = async {
            if !run_presence {
                return None;
            }
            let token_fp = current_token_fingerprint(graph).await;
            if presence_disabled_for_token.as_ref() == Some(&token_fp) {
                return None;
            }
            let res =
                poll_presences_tier3_with_cache(graph, storage, event_tx, presence_cache).await;
            Some((token_fp, res))
        };

        let (channel_res_opt, presence_res_opt) = tokio::join!(channel_fut, presence_fut);

        if let Some(channel_res) = channel_res_opt {
            self.apply_channel_poll_result(now, channel_res);
        }
        if let Some((token_fp, presence_res)) = presence_res_opt {
            self.apply_presence_poll_result(now, token_fp, presence_res);
        }
    }

    async fn run(mut self) {
        let mut chat_tick = time::interval(Duration::from_millis(self.chat_ms));
        chat_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut channel_tick = time::interval(Duration::from_millis(self.channel_ms));
        channel_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        // Consume initial immediate ticks so startup isn't flooded simultaneously before focus/commands arrive.
        chat_tick.tick().await;
        channel_tick.tick().await;

        loop {
            if *self.shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                _ = self.shutdown_rx.changed() => {
                    if *self.shutdown_rx.borrow() {
                        break;
                    }
                }
                cmd = self.bg_rx.recv() => {
                    match cmd {
                        None => break,
                        Some(SyncCommand::RefreshConversations) => {
                            self.handle_refresh_conversations().await;
                        }
                        Some(_) => {}
                    }
                }
                _ = chat_tick.tick() => {
                    self.handle_chat_tick().await;
                }
                _ = channel_tick.tick() => {
                    self.handle_channel_tick().await;
                }
            }
        }
    }
}

pub(super) fn spawn_background_lane(args: BackgroundLaneArgs) {
    // Lane 2: Background Poll Lane (chat preview diff + $batch, rotating channel delta, presence polling, bulk refreshes)
    let runner = BackgroundLaneRunner::new(args);
    tokio::spawn(runner.run());
}
