//! Sidebar chat drag-and-drop payload, drop-target resolution, and pin/reorder/unpin application.

use bitefoundry_tui_mouse::{classify_vertical_drop, DropFeedback, DropPosition, VerticalZone};
use ratatui::layout::{Position, Rect};

use crate::models::ConversationKind;
use crate::ui::app::{AppState, UiState};
use crate::ui::hitmap::HitTarget;
use crate::ui::nav_pane::{self, NavRow, TAB_CHATS};

/// Payload carried while dragging a chat row in the sidebar (`TAB_CHATS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamsDragPayload {
    pub conv_key: String,
    pub title: String,
    pub was_pinned: bool,
}

/// Drop targets inside the sidebar Chats pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamsDropTarget {
    PinnedHeader,
    PinnedRow { conv_key: String },
    UnpinnedArea,
}

pub(crate) fn is_chat_pinned(app: &AppState, ui: &UiState, conv_key: &str) -> bool {
    ui.is_pinned(conv_key)
        || app
            .conversations
            .iter()
            .any(|c| c.conv_key == conv_key && c.pinned)
}

/// Resolves the hovered sidebar drop target & visual feedback during an active chat drag.
pub(super) fn resolve_drop_feedback(
    column: u16,
    row: u16,
    app: &AppState,
    ui: &UiState,
) -> Option<DropFeedback<TeamsDropTarget>> {
    let payload = ui.item_drag.active_payload()?;
    if ui.active_nav_tab != TAB_CHATS {
        return None;
    }

    let pos = Position::new(column, row);
    let target = ui.hitmap.hit(row, column);
    let rows = nav_pane::nav_rows_cached(app, ui);

    match target {
        Some(HitTarget::NavPinDropZone) => {
            let rect = ui.hitmap.region_of(HitTarget::NavPinDropZone)?;
            Some(DropFeedback::valid(
                DropPosition::Into(TeamsDropTarget::PinnedHeader),
                rect,
                "Pin",
            ))
        }
        Some(HitTarget::NavSectionHeader(idx)) => {
            let rect = ui.hitmap.region_of(HitTarget::NavSectionHeader(idx))?;
            match rows.get(idx) {
                Some(NavRow::SectionHeader { label: "PINNED" }) => Some(DropFeedback::valid(
                    DropPosition::Into(TeamsDropTarget::PinnedHeader),
                    rect,
                    if payload.was_pinned {
                        "Move to top"
                    } else {
                        "Pin"
                    },
                )),
                Some(NavRow::SectionHeader {
                    label: "UNREAD" | "RECENT",
                }) if payload.was_pinned => Some(DropFeedback::valid(
                    DropPosition::Into(TeamsDropTarget::UnpinnedArea),
                    rect,
                    "Unpin",
                )),
                _ => None,
            }
        }
        Some(HitTarget::NavRow(idx)) => {
            let rect = ui.hitmap.region_of(HitTarget::NavRow(idx))?;
            let Some(NavRow::Chat {
                conv_key: target_key,
                ..
            }) = rows.get(idx)
            else {
                return None;
            };
            if is_chat_pinned(app, ui, target_key) {
                if target_key == &payload.conv_key {
                    return None;
                }
                let zone = resolve_pinned_row_zone(rect, row, &rows, &payload.conv_key, target_key);
                let target_drop = TeamsDropTarget::PinnedRow {
                    conv_key: target_key.clone(),
                };
                let position = match zone {
                    VerticalZone::After => DropPosition::After(target_drop),
                    VerticalZone::Before | VerticalZone::Into => DropPosition::Before(target_drop),
                };
                let label = if payload.was_pinned { "Move" } else { "Pin" };
                Some(DropFeedback::valid(position, rect, label))
            } else if payload.was_pinned {
                Some(DropFeedback::valid(
                    DropPosition::Into(TeamsDropTarget::UnpinnedArea),
                    rect,
                    "Unpin",
                ))
            } else {
                None
            }
        }
        None if payload.was_pinned && ui.nav_area.contains(pos) => {
            let rect = Rect::new(ui.nav_area.x, row, ui.nav_area.width, 1);
            Some(DropFeedback::valid(
                DropPosition::Into(TeamsDropTarget::UnpinnedArea),
                rect,
                "Unpin",
            ))
        }
        _ => None,
    }
}

/// Resolves whether a drop onto a pinned chat row lands `Before` or `After` it.
///
/// Uses `classify_vertical_drop(rect, row, false)` for multi-row targets; for 1-row
/// sidebar rows, dragging a pinned item downward onto a lower pinned item classifies
/// as `After` so every slot (including the last position) is reachable in one drag.
fn resolve_pinned_row_zone(
    row_rect: Rect,
    cursor_y: u16,
    rows: &[NavRow],
    source_key: &str,
    target_key: &str,
) -> VerticalZone {
    if row_rect.height <= 1 {
        let src_row = rows
            .iter()
            .position(|r| matches!(r, NavRow::Chat { conv_key, .. } if conv_key == source_key));
        let dst_row = rows
            .iter()
            .position(|r| matches!(r, NavRow::Chat { conv_key, .. } if conv_key == target_key));
        if let (Some(src), Some(dst)) = (src_row, dst_row) {
            if src < dst {
                return VerticalZone::After;
            }
        }
    }
    classify_vertical_drop(row_rect, cursor_y, false)
}

/// Applies a completed sidebar chat drop, updating `ui.pinned_convs`, `app.config`, SQLite,
/// nav cache generation, selection, and user-facing toast feedback.
pub(super) fn apply_drop(
    payload: TeamsDragPayload,
    target: DropPosition<TeamsDropTarget>,
    app: &mut AppState,
    ui: &mut UiState,
) {
    // Seed any DB-only pinned chats in display order before mutating so user ordering stays intact.
    for conv in &app.conversations {
        if conv.kind != ConversationKind::Channel && conv.pinned && !ui.is_pinned(&conv.conv_key) {
            ui.pinned_convs.push(conv.conv_key.clone());
        }
    }

    let toast_msg = match target {
        DropPosition::Into(TeamsDropTarget::PinnedHeader) => {
            let before = ui.pinned_convs.clone();
            ui.pinned_convs.retain(|k| k != &payload.conv_key);
            ui.pinned_convs.insert(0, payload.conv_key.clone());
            if payload.was_pinned && ui.pinned_convs == before {
                return;
            }
            persist_pin_change(app, ui, &payload.conv_key, true);
            if payload.was_pinned {
                "Reordered pinned chats".to_string()
            } else {
                format!("Pinned {}", payload.title)
            }
        }
        DropPosition::Before(TeamsDropTarget::PinnedRow { conv_key: ref dst })
        | DropPosition::After(TeamsDropTarget::PinnedRow { conv_key: ref dst }) => {
            if dst == &payload.conv_key {
                return;
            }
            let before = ui.pinned_convs.clone();
            ui.pinned_convs.retain(|k| k != &payload.conv_key);
            let insert_idx = ui
                .pinned_convs
                .iter()
                .position(|k| k == dst)
                .map(|pos| if target.is_after() { pos + 1 } else { pos })
                .unwrap_or(ui.pinned_convs.len());
            ui.pinned_convs.insert(insert_idx, payload.conv_key.clone());
            if payload.was_pinned && ui.pinned_convs == before {
                return;
            }
            persist_pin_change(app, ui, &payload.conv_key, true);
            if payload.was_pinned {
                "Reordered pinned chats".to_string()
            } else {
                format!("Pinned {}", payload.title)
            }
        }
        DropPosition::Into(TeamsDropTarget::UnpinnedArea) => {
            if !payload.was_pinned {
                return;
            }
            ui.pinned_convs.retain(|k| k != &payload.conv_key);
            persist_pin_change(app, ui, &payload.conv_key, false);
            format!("Unpinned {}", payload.title)
        }
        _ => return,
    };

    let rows = nav_pane::nav_rows_cached(app, ui);
    if let Some(new_idx) = rows
        .iter()
        .position(|r| matches!(r, NavRow::Chat { conv_key, .. } if conv_key == &payload.conv_key))
    {
        ui.nav_selected = new_idx;
    }
    ui.info(toast_msg);
}

fn persist_pin_change(app: &mut AppState, ui: &mut UiState, conv_key: &str, pinned: bool) {
    ui.bump_nav_prefs_gen();
    app.config.pinned_convs = ui.pinned_convs.clone();
    let _ = app.config.save();
    let _ = app.storage.set_conversation_pinned(conv_key, pinned);
    if let Some(conv) = app
        .conversations
        .iter_mut()
        .find(|c| c.conv_key == conv_key)
    {
        conv.pinned = pinned;
        app.bump_conversations_gen();
    }
}
