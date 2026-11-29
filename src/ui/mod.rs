//! Root UI module facade: exports layout/rendering pipeline, pure chrome helpers, and UI submodules.

pub mod action;
pub mod app;
pub mod chat_view;
pub mod chrome;
pub mod composer;
pub mod event;
pub mod hitmap;
pub mod keymap;
pub mod nav_pane;
pub mod notification;
pub mod overlays;
pub mod render;
pub mod theme;
pub mod thread_view;
pub mod toast;

pub use self::chrome::truncate_width;
pub use self::render::{
    compute_layout, compute_layout_with_options, draw, layout_mode, LayoutMode, LayoutPlan,
};
