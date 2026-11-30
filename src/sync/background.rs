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

pub(super) fn spawn_background_lane(args: BackgroundLaneArgs) {
    let BackgroundLaneArgs {
        graph,
        storage,
        event_tx,
        shared,
        bg_focus_rx,
        mut bg_rx,
        shutdown_rx,
        config_pinned,
        chat_ms,
        channel_ms,
    } = args;
    // Lane 2: Background Poll Lane (chat preview diff + $batch, rotating channel delta, presence polling, bulk refreshes)
    let bg_shared = Arc::clone(&shared);
    tokio::spawn(async move {
        let mut chat_tick = time::interval(Duration::from_millis(chat_ms));
        chat_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut channel_tick = time::interval(Duration::from_millis(channel_ms));
        channel_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut chat_backoff = PeriodicBackoffTracker::default();
        let mut channel_backoff = PeriodicBackoffTracker::default();
        let mut was_idle = false;
        let mut chat_cache: ChatPollCache = HashMap::new();
        let mut chat_cache_seeded = false;
        let mut chats_cursor_initialized = false;
        let mut rolling_chat_cursor: usize = 0;
        let mut channel_rotation = ChannelRotationState::default();
        let mut restricted_channels: HashSet<String> = HashSet::new();
        let mut presence_cache: PresencePollCache = HashMap::new();
        let mut presence_disabled_for_token: Option<String> = None;
        let mut chat_err_backoff = ErrorBackoffState::new(chat_ms);
        let mut channel_err_backoff = ErrorBackoffState::new(channel_ms);
        let mut presence_err_backoff = ErrorBackoffState::new(channel_ms);

        // Consume initial immediate ticks so startup isn't flooded simultaneously before focus/commands arrive.
        chat_tick.tick().await;
        channel_tick.tick().await;

        let mut shutdown_rx = shutdown_rx;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                cmd = bg_rx.recv() => {
                    match cmd {
                        None => break,
                        Some(SyncCommand::RefreshConversations) => {
                            bg_shared.clear_auth_pause();
                            presence_disabled_for_token = None;
                            restricted_channels.clear();
                            chat_err_backoff.reset_window();
                            channel_err_backoff.reset_window();
                            presence_err_backoff.reset_window();
                            let current_pins = tokio::task::spawn_blocking(|| {
                                AppConfig::load_from(&crate::config::config_file_path())
                                    .ok()
                                    .map(|cfg| cfg.pinned_convs.into_iter().collect::<HashSet<_>>())
                            })
                            .await
                            .ok()
                            .flatten();
                            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                busy: true,
                                summary: "Syncing conversations...".to_string(),
                            });
                            match refresh_all_conversations_with_cache(
                                &graph,
                                &storage,
                                &event_tx,
                                &mut chat_cache,
                                &mut chat_cache_seeded,
                                &mut chats_cursor_initialized,
                                &mut rolling_chat_cursor,
                                current_pins.as_ref().unwrap_or(&config_pinned),
                                Some(&bg_focus_rx),
                                None,
                                Some(&mut presence_cache),
                            ).await {
                                Ok(()) => {
                                    chat_err_backoff.record_success();
                                    channel_err_backoff.record_success();
                                    presence_err_backoff.record_success();
                                    let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                        busy: false,
                                        summary: "Synced".to_string(),
                                    });
                                }
                                Err(err) => {
                                    let _ = event_tx.send(CoreEvent::SyncError(format!("Failed to sync conversations: {err}")));
                                    let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                        busy: false,
                                        summary: POLL_RETRY_SUMMARY.to_string(),
                                    });
                                }
                            }
                        }
                        Some(_) => {}
                    }
                }
                _ = chat_tick.tick() => {
                    let now = Instant::now();
                    let (idle, seq) = bg_shared.idle_snapshot(now);
                    maybe_shrink_on_idle_async(idle, &mut was_idle, &storage);
                    if chat_backoff.on_tick(idle, seq)
                        && !bg_shared.is_auth_paused(now)
                        && !chat_err_backoff.is_backed_off(now)
                    {
                        match poll_chats_tier2_with_rolling_cache(
                            &graph,
                            &storage,
                            &event_tx,
                            &mut chat_cache,
                            &mut chat_cache_seeded,
                            &mut chats_cursor_initialized,
                            &mut rolling_chat_cursor,
                        ).await {
                            Ok(()) => {
                                let was_degraded = chat_err_backoff.is_degraded()
                                    || channel_err_backoff.is_degraded()
                                    || presence_err_backoff.is_degraded();
                                chat_err_backoff.record_success();
                                let now_degraded = chat_err_backoff.is_degraded()
                                    || channel_err_backoff.is_degraded()
                                    || presence_err_backoff.is_degraded();
                                if was_degraded && !now_degraded {
                                    let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                        busy: false,
                                        summary: "Synced".to_string(),
                                    });
                                }
                            }
                            Err(err) => {
                                match classify_sync_error(&err) {
                                    SyncErrorKind::Unauthorized401 => {
                                        bg_shared.pause_auth(now, Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS));
                                    }
                                    SyncErrorKind::Forbidden403 => {
                                        // Quietly back off on forbidden /me/chats without toast spam.
                                        chat_err_backoff.record_transient_failure(now);
                                    }
                                    SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                                        let was_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        chat_err_backoff.record_transient_failure(now);
                                        let now_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        if !was_degraded && now_degraded {
                                            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                                busy: false,
                                                summary: POLL_RETRY_SUMMARY.to_string(),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ = channel_tick.tick() => {
                    let now = Instant::now();
                    let (idle, seq) = bg_shared.idle_snapshot(now);
                    maybe_shrink_on_idle_async(idle, &mut was_idle, &storage);
                    if channel_backoff.on_tick(idle, seq) && !bg_shared.is_auth_paused(now) {
                        let run_channels = !channel_err_backoff.is_backed_off(now);
                        let run_presence = idle < Duration::from_secs(IDLE_THRESHOLD_SECS)
                            && !presence_err_backoff.is_backed_off(now);

                        let active_key = bg_focus_rx
                            .borrow()
                            .target
                            .as_ref()
                            .map(ConversationTarget::conv_key);
                        let channel_fut = async {
                            if !run_channels {
                                return None;
                            }
                            let current_pins = tokio::task::spawn_blocking(|| {
                                AppConfig::load_from(&crate::config::config_file_path())
                                    .ok()
                                    .map(|cfg| cfg.pinned_convs.into_iter().collect::<HashSet<_>>())
                            })
                            .await
                            .ok()
                            .flatten();
                            Some(
                                poll_channels_tier3_rotating(
                                    &graph,
                                    &storage,
                                    &event_tx,
                                    Some(&bg_focus_rx),
                                    current_pins.as_ref().unwrap_or(&config_pinned),
                                    active_key.as_deref(),
                                    &mut channel_rotation,
                                    &mut restricted_channels,
                                )
                                .await,
                            )
                        };
                        let presence_fut = async {
                            if !run_presence {
                                return None;
                            }
                            let token_fp = current_token_fingerprint(&graph).await;
                            if presence_disabled_for_token.as_ref() == Some(&token_fp) {
                                return None;
                            }
                            let res = poll_presences_tier3_with_cache(
                                &graph,
                                &storage,
                                &event_tx,
                                &mut presence_cache,
                            )
                            .await;
                            Some((token_fp, res))
                        };

                        let (channel_res_opt, presence_res_opt) =
                            tokio::join!(channel_fut, presence_fut);

                        if let Some(channel_res) = channel_res_opt {
                            match channel_res {
                                Ok(()) => {
                                    let was_degraded = chat_err_backoff.is_degraded()
                                        || channel_err_backoff.is_degraded()
                                        || presence_err_backoff.is_degraded();
                                    channel_err_backoff.record_success();
                                    let now_degraded = chat_err_backoff.is_degraded()
                                        || channel_err_backoff.is_degraded()
                                        || presence_err_backoff.is_degraded();
                                    if was_degraded && !now_degraded {
                                        let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                            busy: false,
                                            summary: "Synced".to_string(),
                                        });
                                    }
                                }
                                Err(err) => match classify_sync_error(&err) {
                                    SyncErrorKind::Unauthorized401 => {
                                        bg_shared.pause_auth(
                                            now,
                                            Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS),
                                        );
                                    }
                                    SyncErrorKind::Forbidden403 => {}
                                    SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                                        let was_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        channel_err_backoff.record_transient_failure(now);
                                        let now_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        if !was_degraded && now_degraded {
                                            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                                busy: false,
                                                summary: POLL_RETRY_SUMMARY.to_string(),
                                            });
                                        }
                                    }
                                },
                            }
                        }

                        if let Some((token_fp, presence_res)) = presence_res_opt {
                            presence_disabled_for_token = None;
                            match presence_res {
                                Ok(()) => {
                                    let was_degraded = chat_err_backoff.is_degraded()
                                        || channel_err_backoff.is_degraded()
                                        || presence_err_backoff.is_degraded();
                                    presence_err_backoff.record_success();
                                    let now_degraded = chat_err_backoff.is_degraded()
                                        || channel_err_backoff.is_degraded()
                                        || presence_err_backoff.is_degraded();
                                    if was_degraded && !now_degraded {
                                        let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                            busy: false,
                                            summary: "Synced".to_string(),
                                        });
                                    }
                                }
                                Err(err) => match classify_sync_error(&err) {
                                    SyncErrorKind::Forbidden403 => {
                                        presence_disabled_for_token = Some(token_fp);
                                    }
                                    SyncErrorKind::Unauthorized401 => {
                                        bg_shared.pause_auth(
                                            now,
                                            Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS),
                                        );
                                    }
                                    SyncErrorKind::Transient | SyncErrorKind::NotFound404 => {
                                        let was_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        presence_err_backoff.record_transient_failure(now);
                                        let now_degraded = chat_err_backoff.is_degraded()
                                            || channel_err_backoff.is_degraded()
                                            || presence_err_backoff.is_degraded();
                                        if !was_degraded && now_degraded {
                                            let _ = event_tx.send(CoreEvent::SyncStateChanged {
                                                busy: false,
                                                summary: POLL_RETRY_SUMMARY.to_string(),
                                            });
                                        }
                                    }
                                },
                            }
                        }
                    }
                }
            }
        }
    });
}
