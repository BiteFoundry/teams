//! Mouse hit-testing, click/double-click routing, drag selection, pane divider resize,
//! scrollbar click/drag, hover tracking, wheel scrolling, attachment clicks, and context menus.

mod click;
pub mod drag_drop;
mod gestures;
mod targets;

pub use self::drag_drop::{TeamsDragPayload, TeamsDropTarget};
pub use self::gestures::{handle_drag, handle_move};

pub(super) use self::click::{click_attachment, handle_click};
pub(super) use self::gestures::{handle_mouse_scroll, handle_up, toggle_mouse_capture};
pub(super) use self::targets::open_context_menu_at;
