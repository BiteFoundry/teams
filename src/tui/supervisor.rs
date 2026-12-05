//! Background daemon/local sync supervisor bridging TUI channels to the active sync engine.

use tokio::sync::{mpsc, watch};

use crate::auth::AuthManager;
use crate::config::AppConfig;
use crate::graph::GraphClient;
use crate::models::CoreEvent;
use crate::storage::Storage;
use crate::sync::{self, FocusTarget, SyncCommand};
use crate::ui::app::UiMsg;

pub(super) struct SyncSupervisorChannels {
    pub(super) core_tx: mpsc::UnboundedSender<CoreEvent>,
    pub(super) ui_tx: mpsc::UnboundedSender<UiMsg>,
    pub(super) proxy_focus_rx: watch::Receiver<FocusTarget>,
    pub(super) proxy_nudge_rx: mpsc::UnboundedReceiver<SyncCommand>,
}

pub(super) fn spawn_sync_supervisor(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    channels: SyncSupervisorChannels,
) {
    let SyncSupervisorChannels {
        core_tx,
        ui_tx,
        mut proxy_focus_rx,
        mut proxy_nudge_rx,
    } = channels;
    tokio::spawn(async move {
        let expected_user_id = auth
            .current_tokens()
            .await
            .and_then(|t| t.user_id)
            .filter(|id| !id.is_empty());

        if core_tx.is_closed() {
            return;
        }

        if config.auto_daemon {
            let _ = crate::daemon::ensure_daemon_auto_started(&config, expected_user_id.as_deref())
                .await;
        }

        if core_tx.is_closed() {
            return;
        }

        let mut fell_back_from_daemon = false;

        if let Some(mut conn) =
            crate::daemon::try_connect_tui(&config, expected_user_id.as_deref()).await
        {
            let _ = ui_tx.send(UiMsg::DaemonAttached {
                pid: conn.status.pid,
                sync_busy: conn.status.sync_busy,
            });
            let initial_focus = proxy_focus_rx.borrow_and_update().clone();
            if initial_focus.target.is_some() || initial_focus.thread_root_id.is_some() {
                conn.sync_ctrl
                    .set_focus(initial_focus.target, initial_focus.thread_root_id);
            }

            loop {
                tokio::select! {
                    ev = conn.events_rx.recv() => {
                        match ev {
                            Some(core_ev) => {
                                if core_tx.send(core_ev).is_err() {
                                    return;
                                }
                            }
                            None => {
                                fell_back_from_daemon = true;
                                break;
                            }
                        }
                    }
                    cmd = proxy_nudge_rx.recv() => {
                        match cmd {
                            None | Some(SyncCommand::Shutdown) => return,
                            Some(cmd) => conn.sync_ctrl.request(cmd),
                        }
                    }
                    changed = proxy_focus_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let focus = proxy_focus_rx.borrow_and_update().clone();
                        conn.sync_ctrl.set_focus(focus.target, focus.thread_root_id);
                    }
                }
            }
        }

        if core_tx.is_closed() {
            return;
        }

        let local_ctrl = sync::spawn_sync_engine(config, graph, storage, core_tx);
        if fell_back_from_daemon {
            let _ = ui_tx.send(UiMsg::DaemonDetached);
        } else {
            let _ = ui_tx.send(UiMsg::StartLocalBootstrap);
        }

        let current_focus = proxy_focus_rx.borrow_and_update().clone();
        if current_focus.target.is_some() || current_focus.thread_root_id.is_some() {
            local_ctrl.set_focus(current_focus.target, current_focus.thread_root_id);
        }

        loop {
            tokio::select! {
                cmd = proxy_nudge_rx.recv() => {
                    match cmd {
                        None | Some(SyncCommand::Shutdown) => {
                            local_ctrl.request(SyncCommand::Shutdown);
                            break;
                        }
                        Some(cmd) => local_ctrl.request(cmd),
                    }
                }
                changed = proxy_focus_rx.changed() => {
                    if changed.is_err() {
                        local_ctrl.request(SyncCommand::Shutdown);
                        break;
                    }
                    let focus = proxy_focus_rx.borrow_and_update().clone();
                    local_ctrl.set_focus(focus.target, focus.thread_root_id);
                }
            }
        }
    });
}
