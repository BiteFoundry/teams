use std::borrow::Cow;
use std::sync::Arc;

use unicode_width::UnicodeWidthStr;

use crate::ui::app::{AppState, UiState};

use super::row::{spaces_cow, truncate, truncate_with_width, MARKER_WIDTH};
use super::*;

#[test]
fn three_tabs_map_roundtrip() {
    assert_eq!(TAB_COUNT, 3);
    assert_eq!(TAB_LABELS.len(), TAB_COUNT);
    assert_eq!(TAB_LABELS[TAB_CHATS], "Chats");
    assert_eq!(TAB_LABELS[TAB_TEAMS], "Teams");
    assert_eq!(TAB_LABELS[TAB_ACTIVITY], "Activity");
    for i in 0..TAB_COUNT {
        let tab = NavTab::from_index(i);
        assert_eq!(tab.index(), i);
    }
    assert_eq!(UnicodeWidthStr::width("▎ "), MARKER_WIDTH);
}

#[test]
fn truncate_and_spaces_helpers_handle_ascii_and_wide_chars() {
    assert_eq!(UnicodeWidthStr::width("▸ "), MARKER_WIDTH);
    assert_eq!(UnicodeWidthStr::width("• "), MARKER_WIDTH);
    assert_eq!(UnicodeWidthStr::width("  "), MARKER_WIDTH);

    assert_eq!(truncate("hello", 10), "hello");
    assert_eq!(truncate("hello", 5), "hello");
    assert_eq!(truncate("hello world", 5), "hello");
    assert_eq!(truncate("hello", 0), "");

    let (s, w) = truncate_with_width("한글ABC", 4);
    assert_eq!(s, "한글");
    assert_eq!(w, 4);

    let (s2, w2) = truncate_with_width("한글ABC", 5);
    assert_eq!(s2, "한글A");
    assert_eq!(w2, 5);

    assert_eq!(spaces_cow(0).as_ref(), "");
    assert_eq!(spaces_cow(5).as_ref(), "     ");
    assert!(matches!(spaces_cow(128), Cow::Borrowed(_)));
    assert_eq!(spaces_cow(140).len(), 140);
}

fn make_populated_test_state() -> (AppState, UiState, crate::sync::SyncController) {
    use crate::auth::AuthManager;
    use crate::config::AppConfig;
    use crate::graph::GraphClient;
    use crate::models::{
        ChannelSummary, ConversationSummary, ConversationTarget, MessageItem, TeamSummary,
    };
    use crate::storage::Storage;
    use crate::sync;

    let cfg = AppConfig::default();
    let auth = AuthManager::new(cfg.clone()).unwrap();
    let graph = GraphClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), graph.clone(), storage.clone(), event_tx);
    let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();

    let mut app = AppState::new(cfg, auth, graph, storage, sync_ctrl.clone(), ui_tx);
    let ui = UiState::new();

    app.conversations = vec![
        ConversationSummary {
            conv_key: "chat:c1".to_string(),
            target: ConversationTarget::Chat {
                chat_id: "c1".to_string(),
            },
            kind: ConversationKind::OneOnOne,
            team_id: None,
            team_name: None,
            title: "Alice".to_string(),
            topic: None,
            unread_count: 2,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: None,
            pinned: false,
            peer_user_id: Some("u1".to_string()),
            web_url: None,
        },
        ConversationSummary {
            conv_key: "chat:c2".to_string(),
            target: ConversationTarget::Chat {
                chat_id: "c2".to_string(),
            },
            kind: ConversationKind::Group,
            team_id: None,
            team_name: None,
            title: "Design Sync".to_string(),
            topic: None,
            unread_count: 0,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: None,
            pinned: false,
            peer_user_id: None,
            web_url: None,
        },
        ConversationSummary {
            conv_key: "chan:t1:ch1".to_string(),
            target: ConversationTarget::Channel {
                team_id: "t1".to_string(),
                channel_id: "ch1".to_string(),
            },
            kind: ConversationKind::Channel,
            team_id: Some("t1".to_string()),
            team_name: Some("Core".to_string()),
            title: "General".to_string(),
            topic: None,
            unread_count: 5,
            last_read_at: None,
            last_msg_id: None,
            last_msg_author: None,
            last_msg_preview: None,
            last_updated_at: None,
            pinned: false,
            peer_user_id: None,
            web_url: None,
        },
    ];

    app.teams = vec![
        TeamSummary {
            id: "t1".to_string(),
            display_name: "Core".to_string(),
            description: None,
            channels: vec![
                ChannelSummary {
                    id: "ch1".to_string(),
                    team_id: "t1".to_string(),
                    team_name: "Core".to_string(),
                    display_name: "General".to_string(),
                    description: None,
                    membership_type: "standard".to_string(),
                    web_url: None,
                },
                ChannelSummary {
                    id: "ch2".to_string(),
                    team_id: "t1".to_string(),
                    team_name: "Core".to_string(),
                    display_name: "Secret".to_string(),
                    description: None,
                    membership_type: "private".to_string(),
                    web_url: None,
                },
            ],
        },
        TeamSummary {
            id: "t2".to_string(),
            display_name: "Infra".to_string(),
            description: None,
            channels: vec![ChannelSummary {
                id: "ch3".to_string(),
                team_id: "t2".to_string(),
                team_name: "Infra".to_string(),
                display_name: "Alerts".to_string(),
                description: None,
                membership_type: "standard".to_string(),
                web_url: None,
            }],
        },
    ];

    app.activity_mentions = vec![MessageItem {
        msg_key: "chan:t1:ch1|m1".to_string(),
        conv_key: "chan:t1:ch1".to_string(),
        msg_id: "m1".to_string(),
        parent_msg_id: None,
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: None,
        author_id: None,
        author_name: "Bob".to_string(),
        is_me: false,
        created_at: "2026-11-18T00:00:00Z".to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: String::new(),
        body_plain: "ping\nline2".to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        reactions: Vec::new(),
        reply_count: 0,
        web_url: None,
        etag: None,
    }];

    (app, ui, sync_ctrl)
}

#[tokio::test]
async fn nav_row_count_and_nav_row_at_match_build_nav_rows_across_all_tabs() {
    let (app, mut ui, sync_ctrl) = make_populated_test_state();

    for tab in 0..TAB_COUNT {
        ui.active_nav_tab = tab;
        let expected = build_nav_rows(&app, &ui);
        assert_eq!(
            nav_row_count(&app, &ui),
            expected.len(),
            "row count mismatch on tab {tab}"
        );
        for (idx, exp_row) in expected.iter().enumerate() {
            assert_eq!(
                nav_row_at(&app, &ui, idx).as_ref(),
                Some(exp_row),
                "nav_row_at mismatch on tab {tab} idx {idx}"
            );
        }
        assert_eq!(nav_row_at(&app, &ui, expected.len()), None);
    }

    // TAB_TEAMS with collapsed team
    ui.active_nav_tab = TAB_TEAMS;
    ui.collapsed_team_ids.insert("t1".to_string());
    let teams_collapsed = build_nav_rows(&app, &ui);
    assert_eq!(nav_row_count(&app, &ui), teams_collapsed.len());
    assert_eq!(teams_collapsed.len(), 3); // t1 header + t2 header + alerts

    sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[tokio::test]
async fn nav_rows_cached_reuses_arc_and_invalidates_on_relevant_mutations() {
    let (mut app, mut ui, sync_ctrl) = make_populated_test_state();

    // TAB_CHATS: unread_count mutation invalidates
    ui.active_nav_tab = TAB_CHATS;
    let c1 = nav_rows_cached(&app, &ui);
    let c2 = nav_rows_cached(&app, &ui);
    assert!(Arc::ptr_eq(&c1, &c2));
    app.conversations[0].unread_count = 9;
    app.bump_conversations_gen();
    let c3 = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&c1, &c3));
    assert!(matches!(
        c3.first(),
        Some(NavRow::SectionHeader { label: "UNREAD" })
    ));
    assert!(matches!(c3.get(1), Some(NavRow::Chat { unread: 9, .. })));

    // Pinning and unread filter invalidate cache and match nav_row_count
    ui.pinned_convs.push("chat:c2".to_string());
    ui.bump_nav_prefs_gen();
    let c4 = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&c3, &c4));
    assert!(matches!(
        c4.first(),
        Some(NavRow::SectionHeader { label: "PINNED" })
    ));
    assert_eq!(nav_row_count(&app, &ui), c4.len());

    ui.nav_unread_only = true;
    let c5 = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&c4, &c5));
    assert_eq!(nav_row_count(&app, &ui), c5.len());
    assert_eq!(c5.len(), 2); // UNREAD header + Alice
    ui.nav_unread_only = false;
    ui.pinned_convs.clear();
    ui.bump_nav_prefs_gen();

    // TAB_TEAMS: channel unread_count & collapsed_team_ids invalidate
    ui.active_nav_tab = TAB_TEAMS;
    let t1 = nav_rows_cached(&app, &ui);
    let t2 = nav_rows_cached(&app, &ui);
    assert!(Arc::ptr_eq(&t1, &t2));

    app.conversations[2].unread_count = 12;
    app.bump_conversations_gen();
    let t3 = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&t1, &t3));
    assert!(matches!(
        t3.first(),
        Some(NavRow::TeamHeader { unread: 12, .. })
    ));
    assert!(matches!(
        t3.get(1),
        Some(NavRow::TeamChannel { unread: 12, .. })
    ));

    ui.nav_unread_only = true;
    let t_unread = nav_rows_cached(&app, &ui);
    assert_eq!(nav_row_count(&app, &ui), t_unread.len());
    assert_eq!(t_unread.len(), 2); // Core header + General
                                   // `nav_row_count` reads the cached rows, so it follows unread changes too.
    app.conversations[2].unread_count = 0;
    app.bump_conversations_gen();
    assert_eq!(nav_row_count(&app, &ui), 0);
    app.conversations[2].unread_count = 12;
    app.bump_conversations_gen();
    assert_eq!(nav_row_count(&app, &ui), 2);
    ui.nav_unread_only = false;

    ui.collapsed_team_ids.insert("t1".to_string());
    ui.bump_nav_prefs_gen();
    let t4 = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&t3, &t4));
    assert_eq!(t4.len(), 3);

    sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

// Track 5: shared channels (including ones shared into the team via /allChannels) get
// their own icon instead of the private lock.
#[test]
fn channel_membership_picks_shared_icon_apart_from_private_lock() {
    assert_eq!(
        ChannelMembership::from_membership_type("standard"),
        ChannelMembership::Standard
    );
    assert_eq!(
        ChannelMembership::from_membership_type("private"),
        ChannelMembership::Private
    );
    assert_eq!(
        ChannelMembership::from_membership_type(" Shared "),
        ChannelMembership::Shared
    );
    assert_eq!(
        ChannelMembership::from_membership_type("unknownFutureValue"),
        ChannelMembership::Private
    );
    assert_eq!(ChannelMembership::Standard.icon(), "  # ");
    assert_eq!(ChannelMembership::Private.icon(), "  🔒 ");
    assert_eq!(ChannelMembership::Shared.icon(), "  ⇄ ");
    assert_ne!(
        ChannelMembership::Shared.icon(),
        ChannelMembership::Private.icon()
    );
}

#[tokio::test]
async fn teams_tab_rows_mark_shared_channels() {
    let (mut app, mut ui, sync_ctrl) = make_populated_test_state();
    app.teams[1].channels.push(crate::models::ChannelSummary {
        id: "ch-shared".to_string(),
        team_id: "t2".to_string(),
        team_name: "Infra".to_string(),
        display_name: "Partner Room".to_string(),
        description: None,
        membership_type: "shared".to_string(),
        web_url: None,
    });
    ui.active_nav_tab = TAB_TEAMS;
    let rows = build_nav_rows(&app, &ui);
    let membership_of = |name: &str| {
        rows.iter().find_map(|r| match r {
            NavRow::TeamChannel {
                display_name,
                membership,
                ..
            } if display_name == name => Some(*membership),
            _ => None,
        })
    };
    assert_eq!(membership_of("General"), Some(ChannelMembership::Standard));
    assert_eq!(membership_of("Secret"), Some(ChannelMembership::Private));
    assert_eq!(
        membership_of("Partner Room"),
        Some(ChannelMembership::Shared)
    );

    // The cached rows are rebuilt when only the membership type changes.
    let before = nav_rows_cached(&app, &ui);
    app.teams[1].channels[1].membership_type = "private".to_string();
    app.bump_teams_gen();
    let after = nav_rows_cached(&app, &ui);
    assert!(!Arc::ptr_eq(&before, &after));

    sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}
