//! Navigation row list construction, row counting, and thread-local LRU row cache.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    models::ConversationKind,
    ui::app::{AppState, UiState},
};

use super::{ChannelMembership, NavRow, TAB_ACTIVITY, TAB_CHATS, TAB_TEAMS};

const NAV_CACHE_CAPACITY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NavRowsCacheKey {
    tab: usize,
    unread_only: bool,
    gen_a: u64,
    gen_b: u64,
    gen_c: u64,
    len_a: usize,
    len_b: usize,
}

type NavRowsCacheEntry = (NavRowsCacheKey, Arc<[NavRow]>);

struct NavRowsCache {
    entries: Vec<NavRowsCacheEntry>,
    max_entries: usize,
}

impl NavRowsCache {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: Vec::with_capacity(max_entries),
            max_entries: max_entries.max(1),
        }
    }

    fn get(&mut self, key: NavRowsCacheKey) -> Option<Arc<[NavRow]>> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        if pos + 1 < self.entries.len() {
            let entry = self.entries.remove(pos);
            self.entries.push(entry);
        }
        self.entries.last().map(|(_, val)| Arc::clone(val))
    }

    fn insert(&mut self, key: NavRowsCacheKey, val: Arc<[NavRow]>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.max_entries {
            self.entries.remove(0);
        }
        self.entries.push((key, val));
    }
}

thread_local! {
    static NAV_ROWS_CACHE: RefCell<NavRowsCache> = RefCell::new(NavRowsCache::new(NAV_CACHE_CAPACITY));
}

/// Computes an O(1) monotonic generation-counter key for all inputs that affect `NavRow` output.
#[inline]
fn compute_nav_sig(app: &AppState, ui: &UiState) -> NavRowsCacheKey {
    match ui.active_nav_tab {
        TAB_CHATS => NavRowsCacheKey {
            tab: TAB_CHATS,
            unread_only: ui.nav_unread_only,
            gen_a: app.conversations_gen,
            gen_b: ui.nav_prefs_gen,
            gen_c: 0,
            len_a: app.conversations.len(),
            len_b: ui.pinned_convs.len(),
        },
        TAB_TEAMS => NavRowsCacheKey {
            tab: TAB_TEAMS,
            unread_only: ui.nav_unread_only,
            gen_a: app.teams_gen,
            gen_b: app.conversations_gen,
            gen_c: ui.nav_prefs_gen,
            len_a: app.teams.len(),
            len_b: ui.collapsed_team_ids.len(),
        },
        TAB_ACTIVITY => NavRowsCacheKey {
            tab: TAB_ACTIVITY,
            unread_only: ui.nav_unread_only,
            gen_a: app.mentions_gen,
            gen_b: 0,
            gen_c: 0,
            len_a: app.activity_mentions.len(),
            len_b: 0,
        },
        other => NavRowsCacheKey {
            tab: other,
            unread_only: ui.nav_unread_only,
            gen_a: 0,
            gen_b: 0,
            gen_c: 0,
            len_a: 0,
            len_b: 0,
        },
    }
}

/// Returns the cached `Arc<[NavRow]>` slice for the active tab, rebuilding only on signature miss.
pub fn nav_rows_cached(app: &AppState, ui: &UiState) -> Arc<[NavRow]> {
    let sig = compute_nav_sig(app, ui);
    if let Some(hit) = NAV_ROWS_CACHE.with(|cache| cache.borrow_mut().get(sig)) {
        return hit;
    }
    let rows: Arc<[NavRow]> = build_nav_rows_uncached(app, ui).into();
    NAV_ROWS_CACHE.with(|cache| cache.borrow_mut().insert(sig, Arc::clone(&rows)));
    rows
}

#[inline]
fn is_conv_pinned(conv_key: &str, conv_pinned: bool, ui: &UiState) -> bool {
    conv_pinned || ui.is_pinned(conv_key)
}

/// Returns the number of visible rows in the active nav tab without allocating rows.
pub fn nav_row_count(app: &AppState, ui: &UiState) -> usize {
    match ui.active_nav_tab {
        TAB_CHATS => {
            let mut pinned = 0usize;
            let mut unread = 0usize;
            let mut recent = 0usize;
            for c in &app.conversations {
                if c.kind == ConversationKind::Channel {
                    continue;
                }
                if ui.nav_unread_only && c.unread_count <= 0 {
                    continue;
                }
                if is_conv_pinned(&c.conv_key, c.pinned, ui) {
                    pinned += 1;
                } else if c.unread_count > 0 {
                    unread += 1;
                } else {
                    recent += 1;
                }
            }
            if pinned == 0 && unread == 0 {
                recent
            } else {
                (if pinned > 0 { 1 + pinned } else { 0 })
                    + (if unread > 0 { 1 + unread } else { 0 })
                    + (if recent > 0 { 1 + recent } else { 0 })
            }
        }
        TAB_TEAMS => {
            if !ui.nav_unread_only {
                return app
                    .teams
                    .iter()
                    .map(|team| {
                        1 + if ui.collapsed_team_ids.contains(&team.id) {
                            0
                        } else {
                            team.channels.len()
                        }
                    })
                    .sum();
            }
            let mut channel_unread: HashMap<&str, i32> =
                HashMap::with_capacity(app.conversations.len());
            for c in &app.conversations {
                if c.kind == ConversationKind::Channel || c.conv_key.starts_with("chan:") {
                    channel_unread
                        .entry(c.conv_key.as_str())
                        .or_insert(c.unread_count);
                }
            }
            let mut total = 0usize;
            for team in &app.teams {
                let unread_chans = team
                    .channels
                    .iter()
                    .filter(|ch| {
                        channel_unread
                            .get(ch.conv_key().as_str())
                            .copied()
                            .unwrap_or(0)
                            > 0
                    })
                    .count();
                if unread_chans > 0 {
                    total += 1 + if ui.collapsed_team_ids.contains(&team.id) {
                        0
                    } else {
                        unread_chans
                    };
                }
            }
            total
        }
        TAB_ACTIVITY => app.activity_mentions.len(),
        _ => 0,
    }
}

pub fn nav_row_at(app: &AppState, ui: &UiState, index: usize) -> Option<NavRow> {
    nav_rows_cached(app, ui).get(index).cloned()
}

pub fn build_nav_rows(app: &AppState, ui: &UiState) -> Vec<NavRow> {
    nav_rows_cached(app, ui).to_vec()
}

fn build_nav_rows_uncached(app: &AppState, ui: &UiState) -> Vec<NavRow> {
    match ui.active_nav_tab {
        TAB_CHATS => {
            let mut pinned = Vec::new();
            let mut unread = Vec::new();
            let mut recent = Vec::new();
            for c in &app.conversations {
                if c.kind == ConversationKind::Channel {
                    continue;
                }
                if ui.nav_unread_only && c.unread_count <= 0 {
                    continue;
                }
                let row = NavRow::Chat {
                    conv_key: c.conv_key.clone(),
                    title: c.title.clone(),
                    kind: c.kind,
                    peer_user_id: c.peer_user_id.clone(),
                    unread: c.unread_count,
                };
                if is_conv_pinned(&c.conv_key, c.pinned, ui) {
                    pinned.push(row);
                } else if c.unread_count > 0 {
                    unread.push(row);
                } else {
                    recent.push(row);
                }
            }
            if pinned.is_empty() && unread.is_empty() {
                return recent;
            }
            pinned.sort_by_key(|row| match row {
                NavRow::Chat { conv_key, .. } => ui.pin_index(conv_key).unwrap_or(usize::MAX),
                _ => usize::MAX,
            });
            let mut rows = Vec::with_capacity(pinned.len() + unread.len() + recent.len() + 3);
            if !pinned.is_empty() {
                rows.push(NavRow::SectionHeader { label: "PINNED" });
                rows.extend(pinned);
            }
            if !unread.is_empty() {
                rows.push(NavRow::SectionHeader { label: "UNREAD" });
                rows.extend(unread);
            }
            if !recent.is_empty() {
                rows.push(NavRow::SectionHeader { label: "RECENT" });
                rows.extend(recent);
            }
            rows
        }
        TAB_TEAMS => {
            let mut channel_unread: HashMap<&str, i32> =
                HashMap::with_capacity(app.conversations.len());
            for c in &app.conversations {
                if c.kind == ConversationKind::Channel || c.conv_key.starts_with("chan:") {
                    channel_unread
                        .entry(c.conv_key.as_str())
                        .or_insert(c.unread_count);
                }
            }
            let mut rows = Vec::new();
            for team in &app.teams {
                let collapsed = ui.collapsed_team_ids.contains(&team.id);
                let team_unread: i32 = team
                    .channels
                    .iter()
                    .map(|ch| {
                        channel_unread
                            .get(ch.conv_key().as_str())
                            .copied()
                            .unwrap_or(0)
                            .max(0)
                    })
                    .sum();
                if ui.nav_unread_only && team_unread <= 0 {
                    continue;
                }
                rows.push(NavRow::TeamHeader {
                    team_id: team.id.clone(),
                    display_name: team.display_name.clone(),
                    collapsed,
                    channel_count: team.channels.len(),
                    unread: team_unread,
                });
                if !collapsed {
                    for ch in &team.channels {
                        let conv_key = ch.conv_key();
                        let unread = channel_unread.get(conv_key.as_str()).copied().unwrap_or(0);
                        if ui.nav_unread_only && unread <= 0 {
                            continue;
                        }
                        rows.push(NavRow::TeamChannel {
                            conv_key,
                            display_name: ch.display_name.clone(),
                            membership: ChannelMembership::from_membership_type(
                                &ch.membership_type,
                            ),
                            unread,
                        });
                    }
                }
            }
            rows
        }
        TAB_ACTIVITY => app
            .activity_mentions
            .iter()
            .map(|m| NavRow::ActivityMention {
                conv_key: m.conv_key.clone(),
                msg_id: m.msg_id.clone(),
                parent_msg_id: m.parent_msg_id.clone(),
                author_name: m.author_name.clone(),
                preview: m.body_plain.replace(['\n', '\r'], " "),
                created_at: m.created_at.clone(),
            })
            .collect(),
        _ => Vec::new(),
    }
}
