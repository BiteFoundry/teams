//! TUI entry shell and zero-idle-CPU event loop backed by `bitefoundry-tui-chrome`
//! and `bitefoundry-media`.

mod frame;
mod input;
mod runner;
mod supervisor;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_tui_chrome::{next_loop_deadline, WHICH_KEY_TIMEOUT};

use crate::auth::AuthManager;
use crate::config::{AppConfig, Persona};
use crate::graph::GraphClient;
use crate::storage::Storage;
use crate::ui::{
    self,
    app::{AppState, UiState},
    overlays::Overlay,
};

#[cfg(test)]
use frame::pixel_graphics_allowed_for_overlays;

const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(120);

fn has_active_spinner(app: &AppState, ui: &UiState) -> bool {
    ui.poll_retrying || app.syncing || ui.tasks.first_running().is_some()
}

fn next_ui_deadline(app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    next_loop_deadline(
        has_active_spinner(app, ui),
        SPINNER_TICK_INTERVAL,
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
        None,
        None,
        now,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutSnapshot {
    overlays_len: usize,
    top_overlay: Option<ui::overlays::OverlayKind>,
    active_nav_tab: usize,
    show_nav_rail: bool,
    narrow_pane: ui::app::NarrowPane,
    thread_drawer_open: bool,
    zoomed_pane: Option<ui::app::Focus>,
    leader: Option<char>,
    composer_target_thread: bool,
    show_subject: bool,
    mention_active: bool,
    active_conv_epoch: u64,
    nav_width_override: Option<u16>,
    thread_width_override: Option<u16>,
    item_drag_active: bool,
    term_size: (u16, u16),
}

impl LayoutSnapshot {
    fn capture(app: &AppState, ui: &UiState) -> Self {
        Self {
            overlays_len: ui.overlays.len(),
            top_overlay: ui.overlays.last().map(Overlay::kind),
            active_nav_tab: ui.active_nav_tab,
            show_nav_rail: ui.show_nav_rail,
            narrow_pane: ui.narrow_pane,
            thread_drawer_open: ui.thread_drawer_open,
            zoomed_pane: ui.zoomed_pane,
            leader: ui.leader.map(|l| l.leader),
            composer_target_thread: ui.composer_target_thread,
            show_subject: ui.show_subject,
            mention_active: ui.composer.mention_active(),
            active_conv_epoch: app.active_conv_epoch,
            nav_width_override: ui.nav_width_override,
            thread_width_override: ui.thread_width_override,
            item_drag_active: ui.item_drag.is_active(),
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

pub async fn run(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
) -> Result<()> {
    run_with_theme(config, auth, graph, storage, None).await
}

pub async fn run_with_theme(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
) -> Result<()> {
    run_with_options(config, auth, graph, storage, theme_override, false).await
}

pub async fn run_with_options(
    config: AppConfig,
    auth: AuthManager,
    graph: GraphClient,
    storage: Storage,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    runner::run_with_persona_and_theme(
        config,
        Persona::detect(),
        auth,
        graph,
        storage,
        theme_override,
        no_nerd_fonts,
    )
    .await
}
