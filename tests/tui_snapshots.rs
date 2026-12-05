//! Deterministic Ratatui `TestBackend` snapshot tests for `teams-cli`.
//!
//! Uses `insta` to lock rendered TUI frames across 3-tier responsive layouts
//! (`120x36` wide, `80x24` medium, `72x24` narrow), side-by-side thread drawer,
//! multiline composer with staged inline image, Activity `@mentions`, and modal
//! overlays (Command Palette, Search, Room Info, Presence, Settings, Help).
//!
//! All fixtures use naive ISO-8601 timestamps (without trailing `Z`) so
//! `chat_view::format_date`/`format_time` hit their deterministic non-RFC3339
//! fallback identically across every timezone and calendar date, and scrub
//! host-dependent `config_file_path()` strings before asserting snapshots.

use std::path::PathBuf;

use ratatui::{
    backend::TestBackend,
    buffer::{Buffer, CellDiffOption},
    Terminal,
};
use teams_cli::{
    auth::AuthManager,
    config::{
        AppConfig, DensityMode, ImageProtocolPreference, ThemePreset, DEFAULT_AUTH_BASE_URL,
        DEFAULT_GRAPH_BASE_URL,
    },
    graph::GraphClient,
    models::{
        AttachmentInfo, ChannelSummary, ConversationKind, ConversationSummary, ConversationTarget,
        MemberInfo, MentionInfo, MessageItem, PresenceStatus, ReactionSummary, SearchHit,
        TeamSummary, ThreadView, UserProfile,
    },
    storage::Storage,
    sync::{FocusTarget, SyncCommand, SyncController},
    ui::{
        self,
        app::{AppState, Focus, NarrowPane, UiState},
        nav_pane::{TAB_ACTIVITY, TAB_CHATS, TAB_TEAMS},
        overlays::{
            command_palette::CommandPalette, presence::PresenceOverlay, room_info::RoomInfoState,
            search::SearchOverlay, settings::SettingsState, Overlay,
        },
        theme::Theme,
    },
};
use tokio::sync::{mpsc, watch};

/// Converts a Ratatui [`Buffer`] into a deterministic, human-readable UTF-8 string
/// suitable for `insta::assert_snapshot!`.
///
/// Each row is extracted cell-by-cell (skipping continuation cells of double-width
/// glyphs), trailing spaces are trimmed per line, and rows are joined with `\n`.
fn buffer_to_snapshot_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::with_capacity(area.height as usize);
    for y in area.top()..area.bottom() {
        let mut row = String::with_capacity(area.width as usize);
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell((x, y)) {
                if cell.diff_option == CellDiffOption::Skip {
                    continue;
                }
                let sym = cell.symbol();
                if sym.is_empty() {
                    row.push(' ');
                } else {
                    row.push_str(sym);
                }
            }
        }
        lines.push(row.trim_end_matches(' ').to_string());
    }
    lines.join("\n")
}

/// Renders a single frame of the full TUI into a `TestBackend` of size `width x height`
/// and returns its deterministic text snapshot representation.
fn render_snapshot(app: &mut AppState, ui: &mut UiState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| {
            let _ = ui::draw(frame, app, ui);
        })
        .expect("draw test frame");
    buffer_to_snapshot_string(terminal.backend().buffer())
}

/// Scrubs the OS-dependent `Config file` row value inside the borderless `SettingsState`
/// modal while preserving exact visual column alignment for background cells to the right.
fn scrub_settings_config_path(rendered: &str) -> String {
    const LABEL_PREFIX: &str = " Config file           ";
    const REPLACEMENT: &str = "/config/teams-cli/config.toml";
    const VALUE_SLOT_WIDTH: usize = 52;

    rendered
        .lines()
        .map(|line| {
            let Some(label_idx) = line.find(LABEL_PREFIX) else {
                return line.to_string();
            };
            let value_start = label_idx + LABEL_PREFIX.len();
            let rest = &line[value_start..];
            let mut consumed = 0usize;
            let mut suffix_byte = rest.len();
            for (byte_idx, ch) in rest.char_indices() {
                if consumed >= VALUE_SLOT_WIDTH {
                    suffix_byte = byte_idx;
                    break;
                }
                consumed += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
            }
            let suffix = &rest[suffix_byte..];
            let repl_width = unicode_width::UnicodeWidthStr::width(REPLACEMENT);
            let padded = if repl_width < VALUE_SLOT_WIDTH {
                format!("{REPLACEMENT}{}", " ".repeat(VALUE_SLOT_WIDTH - repl_width))
            } else {
                REPLACEMENT.chars().take(VALUE_SLOT_WIDTH).collect()
            };
            format!("{}{}{}", &line[..value_start], padded, suffix)
                .trim_end_matches(' ')
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn make_presence(user_id: &str, availability: &str, activity: &str) -> PresenceStatus {
    PresenceStatus {
        user_id: user_id.to_string(),
        availability: availability.to_string(),
        activity: activity.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_msg(
    conv_key: &str,
    msg_id: &str,
    parent_msg_id: Option<&str>,
    subject: Option<&str>,
    author_id: &str,
    author_name: &str,
    is_me: bool,
    created_at: &str,
    body_html: &str,
    body_plain: &str,
    attachments: Vec<AttachmentInfo>,
    mentions: Vec<MentionInfo>,
    reactions: Vec<ReactionSummary>,
    reply_count: usize,
) -> MessageItem {
    MessageItem {
        msg_key: MessageItem::make_msg_key(conv_key, msg_id),
        conv_key: conv_key.to_string(),
        msg_id: msg_id.to_string(),
        parent_msg_id: parent_msg_id.map(ToString::to_string),
        reply_to_id: None,
        reply_to_author: None,
        reply_to_preview: None,
        subject: subject.map(ToString::to_string),
        author_id: Some(author_id.to_string()),
        author_name: author_name.to_string(),
        is_me,
        created_at: created_at.to_string(),
        last_modified_at: None,
        deleted: false,
        importance: "normal".to_string(),
        message_type: "message".to_string(),
        body_html: body_html.to_string(),
        body_plain: body_plain.to_string(),
        attachments,
        mentions,
        reactions,
        reply_count,
        web_url: None,
        etag: None,
    }
}

struct SnapshotFixture {
    app: AppState,
    ui: UiState,
    chan_key: String,
    chan_target: ConversationTarget,
    dm_elena_key: String,
    dm_elena_target: ConversationTarget,
    channel_msgs: Vec<MessageItem>,
    elena_msgs: Vec<MessageItem>,
    thread: ThreadView,
    _focus_rx: watch::Receiver<FocusTarget>,
    _cmd_rx: mpsc::UnboundedReceiver<SyncCommand>,
    _ui_rx: mpsc::UnboundedReceiver<teams_cli::ui::app::UiMsg>,
}

impl SnapshotFixture {
    fn new() -> Self {
        let cfg = AppConfig {
            graph_base_url: DEFAULT_GRAPH_BASE_URL.to_string(),
            auth_base_url: DEFAULT_AUTH_BASE_URL.to_string(),
            notify: true,
            show_nav_rail: true,
            auto_thread_pane: true,
            inline_images: false,
            image_protocol: ImageProtocolPreference::Auto,
            download_dir: "/downloads/teams".to_string(),
            density: DensityMode::Cozy,
            theme: ThemePreset::Dark,
            pinned_convs: Vec::new(),
            ..AppConfig::default()
        };

        let auth = AuthManager::new(cfg.clone()).expect("auth init");
        let graph = GraphClient::new(cfg.clone(), auth.clone()).expect("graph init");
        let storage = Storage::open_in_memory().expect("in-memory sqlite");
        let (focus_tx, focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx, false);
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();

        let mut app = AppState::new(cfg.clone(), auth, graph, storage, sync_ctrl, ui_tx);
        // Never allow host drafts.json or host download paths to leak into snapshots.
        app.drafts.clear();
        app.download_dir = PathBuf::from("/downloads/teams");
        app.syncing = false;
        app.loading_messages = false;
        app.loading_thread = false;
        app.loading_older = false;
        app.loading_older_chats = false;
        app.sync_summary = "Synced".to_string();
        app.daemon_attached = true;
        app.daemon_pid = Some(4821);
        app.my_user_id = "u-alex".to_string();
        app.my_profile = Some(UserProfile {
            id: "u-alex".to_string(),
            display_name: "Alex Rivera".to_string(),
            mail: Some("alex.rivera@acme.dev".to_string()),
            user_principal_name: Some("alex.rivera@acme.dev".to_string()),
        });
        app.my_presence = Some(make_presence("u-alex", "Available", "Available"));

        app.presences.insert(
            "u-elena".into(),
            make_presence("u-elena", "Available", "Available"),
        );
        app.presences.insert(
            "u-marcus".into(),
            make_presence("u-marcus", "Busy", "InAMeeting"),
        );
        app.presences.insert(
            "u-priya".into(),
            make_presence("u-priya", "Available", "Available"),
        );
        app.presences
            .insert("u-david".into(), make_presence("u-david", "Away", "Away"));
        app.presences.insert(
            "u-sofia".into(),
            make_presence("u-sofia", "DoNotDisturb", "Presenting"),
        );

        let chan_target = ConversationTarget::Channel {
            team_id: "team-eng".to_string(),
            channel_id: "ch-release".to_string(),
        };
        let chan_key = chan_target.conv_key();
        let dm_elena_target = ConversationTarget::Chat {
            chat_id: "chat-elena".to_string(),
        };
        let dm_elena_key = dm_elena_target.conv_key();

        app.teams = vec![
            TeamSummary {
                id: "team-eng".to_string(),
                display_name: "Acme Engineering".to_string(),
                description: Some("Core platform & infrastructure".to_string()),
                channels: vec![
                    ChannelSummary {
                        id: "ch-release".to_string(),
                        team_id: "team-eng".to_string(),
                        team_name: "Acme Engineering".to_string(),
                        display_name: "platform-release".to_string(),
                        description: Some("Release coordination & canary telemetry".to_string()),
                        membership_type: "standard".to_string(),
                        web_url: None,
                    },
                    ChannelSummary {
                        id: "ch-general".to_string(),
                        team_id: "team-eng".to_string(),
                        team_name: "Acme Engineering".to_string(),
                        display_name: "general".to_string(),
                        description: Some("Engineering announcements".to_string()),
                        membership_type: "standard".to_string(),
                        web_url: None,
                    },
                    ChannelSummary {
                        id: "ch-incidents".to_string(),
                        team_id: "team-eng".to_string(),
                        team_name: "Acme Engineering".to_string(),
                        display_name: "incidents".to_string(),
                        description: Some("On-call triage".to_string()),
                        membership_type: "private".to_string(),
                        web_url: None,
                    },
                ],
            },
            TeamSummary {
                id: "team-des".to_string(),
                display_name: "Product Design".to_string(),
                description: None,
                channels: vec![ChannelSummary {
                    id: "ch-ds".to_string(),
                    team_id: "team-des".to_string(),
                    team_name: "Product Design".to_string(),
                    display_name: "design-systems".to_string(),
                    description: None,
                    membership_type: "standard".to_string(),
                    web_url: None,
                }],
            },
        ];

        // Naive ISO timestamps (no trailing `Z`) guarantee timezone-independent formatting.
        app.conversations = vec![
            ConversationSummary {
                conv_key: "chat:chat-release-squad".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "chat-release-squad".to_string(),
                },
                kind: ConversationKind::Group,
                team_id: None,
                team_name: None,
                title: "Release Squad v2.4".to_string(),
                topic: Some("Release Squad v2.4".to_string()),
                unread_count: 3,
                last_read_at: Some("2026-11-19T09:20:00".to_string()),
                last_msg_id: Some("m-104".to_string()),
                last_msg_author: Some("Priya Patel".to_string()),
                last_msg_preview: Some("Attached the final Q4 load-test summary".to_string()),
                last_updated_at: Some("2026-11-19T09:31:00".to_string()),
                pinned: true,
                peer_user_id: None,
                web_url: None,
            },
            ConversationSummary {
                conv_key: dm_elena_key.clone(),
                target: dm_elena_target.clone(),
                kind: ConversationKind::OneOnOne,
                team_id: None,
                team_name: None,
                title: "Elena Park".to_string(),
                topic: None,
                unread_count: 1,
                last_read_at: Some("2026-11-19T08:40:00".to_string()),
                last_msg_id: Some("dm-203".to_string()),
                last_msg_author: Some("Elena Park".to_string()),
                last_msg_preview: Some("Here is the benchmark chart".to_string()),
                last_updated_at: Some("2026-11-19T08:52:00".to_string()),
                pinned: true,
                peer_user_id: Some("u-elena".to_string()),
                web_url: None,
            },
            ConversationSummary {
                conv_key: "chat:chat-marcus".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "chat-marcus".to_string(),
                },
                kind: ConversationKind::OneOnOne,
                team_id: None,
                team_name: None,
                title: "Marcus Chen".to_string(),
                topic: None,
                unread_count: 0,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: Some("Marcus Chen".to_string()),
                last_msg_preview: Some("Zero error-budget burn".to_string()),
                last_updated_at: Some("2026-11-19T08:30:00".to_string()),
                pinned: false,
                peer_user_id: Some("u-marcus".to_string()),
                web_url: None,
            },
            ConversationSummary {
                conv_key: "chat:chat-priya".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "chat-priya".to_string(),
                },
                kind: ConversationKind::OneOnOne,
                team_id: None,
                team_name: None,
                title: "Priya Patel".to_string(),
                topic: None,
                unread_count: 2,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: Some("Priya Patel".to_string()),
                last_msg_preview: Some("EU-West telemetry looks green".to_string()),
                last_updated_at: Some("2026-11-19T08:15:00".to_string()),
                pinned: false,
                peer_user_id: Some("u-priya".to_string()),
                web_url: None,
            },
            ConversationSummary {
                conv_key: "chat:chat-standup".to_string(),
                target: ConversationTarget::Chat {
                    chat_id: "chat-standup".to_string(),
                },
                kind: ConversationKind::Meeting,
                team_id: None,
                team_name: None,
                title: "Platform Daily Standup".to_string(),
                topic: Some("Platform Daily Standup".to_string()),
                unread_count: 0,
                last_read_at: None,
                last_msg_id: None,
                last_msg_author: Some("David Kim".to_string()),
                last_msg_preview: Some("Notes posted to #general".to_string()),
                last_updated_at: Some("2026-11-19T07:50:00".to_string()),
                pinned: false,
                peer_user_id: None,
                web_url: None,
            },
            ConversationSummary {
                conv_key: chan_key.clone(),
                target: chan_target.clone(),
                kind: ConversationKind::Channel,
                team_id: Some("team-eng".to_string()),
                team_name: Some("Acme Engineering".to_string()),
                title: "#platform-release".to_string(),
                topic: Some("Release coordination & canary telemetry".to_string()),
                unread_count: 1,
                last_read_at: None,
                last_msg_id: Some("m-104".to_string()),
                last_msg_author: Some("Priya Patel".to_string()),
                last_msg_preview: Some("Attached the final Q4 load-test summary".to_string()),
                last_updated_at: Some("2026-11-19T09:31:00".to_string()),
                pinned: false,
                peer_user_id: None,
                web_url: None,
            },
        ];

        app.members = vec![
            MemberInfo {
                user_id: "u-alex".into(),
                member_id: None,
                display_name: "Alex Rivera".into(),
                email: Some("alex.rivera@acme.dev".into()),
                roles: vec!["owner".into()],
                presence: Some(make_presence("u-alex", "Available", "Available")),
            },
            MemberInfo {
                user_id: "u-elena".into(),
                member_id: None,
                display_name: "Elena Park".into(),
                email: Some("elena.park@acme.dev".into()),
                roles: vec!["owner".into()],
                presence: Some(make_presence("u-elena", "Available", "Available")),
            },
            MemberInfo {
                user_id: "u-marcus".into(),
                member_id: None,
                display_name: "Marcus Chen".into(),
                email: Some("marcus.chen@acme.dev".into()),
                roles: vec!["member".into()],
                presence: Some(make_presence("u-marcus", "Busy", "InAMeeting")),
            },
            MemberInfo {
                user_id: "u-priya".into(),
                member_id: None,
                display_name: "Priya Patel".into(),
                email: Some("priya.patel@acme.dev".into()),
                roles: vec!["member".into()],
                presence: Some(make_presence("u-priya", "Available", "Available")),
            },
        ];

        let channel_msgs = vec![
            make_msg(
                &chan_key,
                "m-101",
                None,
                Some("v2.4.0 Canary Rollout - US-East & EU-West"),
                "u-elena",
                "Elena Park",
                false,
                "2026-11-19T09:12:00",
                "<p>Canary deployed to 25% of traffic. P99 gateway latency dropped from <b>48ms</b> to <b>19ms</b> after enabling connection pooling.</p>\
                 <p>Track live metrics on <a href=\"https://metrics.acme.dev/d/gw-v24\">Grafana Latency Board</a> and review <a href=\"https://github.com/acme/platform/pull/482\">PR #482</a>.</p>",
                "Canary deployed to 25% of traffic. P99 gateway latency dropped from 48ms to 19ms after enabling connection pooling.\nTrack live metrics on Grafana Latency Board and review PR #482.",
                vec![],
                vec![],
                vec![
                    ReactionSummary {
                        reaction_type: "like".to_string(),
                        count: 4,
                        me_reacted: true,
                        users: vec!["Alex Rivera".into(), "Marcus Chen".into()],
                    },
                    ReactionSummary {
                        reaction_type: "heart".to_string(),
                        count: 2,
                        me_reacted: false,
                        users: vec!["Priya Patel".into()],
                    },
                ],
                3,
            ),
            make_msg(
                &chan_key,
                "m-102",
                None,
                None,
                "u-marcus",
                "Marcus Chen",
                false,
                "2026-11-19T09:18:00",
                "<p>Zero error-budget burn across both regions. <at id=\"0\">Alex Rivera</at> can you double-check the <a href=\"https://docs.acme.dev/runbooks/v24-rollout\">v2.4 Rollout Runbook</a> before we bump to 100%?</p>",
                "Zero error-budget burn across both regions. @Alex Rivera can you double-check the v2.4 Rollout Runbook before we bump to 100%?",
                vec![],
                vec![MentionInfo {
                    id: 0,
                    user_id: "u-alex".to_string(),
                    display_name: "Alex Rivera".to_string(),
                }],
                vec![ReactionSummary {
                    reaction_type: "like".to_string(),
                    count: 2,
                    me_reacted: false,
                    users: vec!["Elena Park".into()],
                }],
                0,
            ),
            make_msg(
                &chan_key,
                "m-103",
                None,
                None,
                "u-alex",
                "Alex Rivera",
                true,
                "2026-11-19T09:24:00",
                "<p>Verified all smoke tests and rollback triggers. Ready to promote to 100% at 10:00 UTC.</p>",
                "Verified all smoke tests and rollback triggers. Ready to promote to 100% at 10:00 UTC.",
                vec![],
                vec![],
                vec![ReactionSummary {
                    reaction_type: "heart".to_string(),
                    count: 3,
                    me_reacted: true,
                    users: vec!["Elena Park".into(), "Priya Patel".into()],
                }],
                0,
            ),
            make_msg(
                &chan_key,
                "m-104",
                None,
                None,
                "u-priya",
                "Priya Patel",
                false,
                "2026-11-19T09:31:00",
                "<p>Attached the final Q4 load-test summary and updated <a href=\"https://status.acme.dev/releases/v2.4\">Release Dashboard</a> for stakeholders.</p>",
                "Attached the final Q4 load-test summary and updated Release Dashboard for stakeholders.",
                vec![AttachmentInfo {
                    id: "att-bench-1".to_string(),
                    content_type: "reference".to_string(),
                    content_url: Some("https://acme.sharepoint.com/docs/v24-load-test.pdf".into()),
                    name: Some("v24-load-test.pdf".to_string()),
                    content_json: None,
                    thumbnail_url: None,
                }],
                vec![],
                vec![],
                0,
            ),
        ];

        let elena_msgs = vec![
            make_msg(
                &dm_elena_key,
                "dm-201",
                None,
                None,
                "u-elena",
                "Elena Park",
                false,
                "2026-11-19T08:45:00",
                "<p>Morning Alex! Quick heads-up before standup: the SQLite FTS5 cache cut cold-start query time down to <b>3.2ms</b>.</p>",
                "Morning Alex! Quick heads-up before standup: the SQLite FTS5 cache cut cold-start query time down to 3.2ms.",
                vec![],
                vec![],
                vec![ReactionSummary {
                    reaction_type: "like".to_string(),
                    count: 1,
                    me_reacted: true,
                    users: vec!["Alex Rivera".into()],
                }],
                0,
            ),
            make_msg(
                &dm_elena_key,
                "dm-202",
                None,
                None,
                "u-alex",
                "Alex Rivera",
                true,
                "2026-11-19T08:49:00",
                "<p>Nice! Did we keep WAL mode enabled for concurrent daemon reads?</p>",
                "Nice! Did we keep WAL mode enabled for concurrent daemon reads?",
                vec![],
                vec![],
                vec![],
                0,
            ),
            make_msg(
                &dm_elena_key,
                "dm-203",
                None,
                None,
                "u-elena",
                "Elena Park",
                false,
                "2026-11-19T08:52:00",
                "<p>Yes, WAL + busy_timeout=5000. Here is the benchmark chart from the staging cluster:</p>",
                "Yes, WAL + busy_timeout=5000. Here is the benchmark chart from the staging cluster:",
                vec![AttachmentInfo {
                    id: "att-img-1".to_string(),
                    content_type: "image/png".to_string(),
                    content_url: Some("https://acme.sharepoint.com/charts/latency-p99.png".into()),
                    name: Some("latency-p99.png".to_string()),
                    content_json: None,
                    thumbnail_url: None,
                }],
                vec![],
                vec![ReactionSummary {
                    reaction_type: "heart".to_string(),
                    count: 1,
                    me_reacted: true,
                    users: vec!["Alex Rivera".into()],
                }],
                0,
            ),
        ];

        let thread = ThreadView {
            conv_key: chan_key.clone(),
            root: channel_msgs[0].clone(),
            replies: vec![
                make_msg(
                    &chan_key,
                    "r-301",
                    Some("m-101"),
                    None,
                    "u-marcus",
                    "Marcus Chen",
                    false,
                    "2026-11-19T09:14:00",
                    "<p>CPU utilization on edge nodes also dropped 18% after the pool tweak.</p>",
                    "CPU utilization on edge nodes also dropped 18% after the pool tweak.",
                    vec![],
                    vec![],
                    vec![ReactionSummary {
                        reaction_type: "like".to_string(),
                        count: 2,
                        me_reacted: true,
                        users: vec!["Alex Rivera".into()],
                    }],
                    0,
                ),
                make_msg(
                    &chan_key,
                    "r-302",
                    Some("m-101"),
                    None,
                    "u-priya",
                    "Priya Patel",
                    false,
                    "2026-11-19T09:16:00",
                    "<p>Confirmed EU-West TLS handshake latency is flat. Green light from SRE.</p>",
                    "Confirmed EU-West TLS handshake latency is flat. Green light from SRE.",
                    vec![],
                    vec![],
                    vec![],
                    0,
                ),
                make_msg(
                    &chan_key,
                    "r-303",
                    Some("m-101"),
                    None,
                    "u-alex",
                    "Alex Rivera",
                    true,
                    "2026-11-19T09:19:00",
                    "<p>Awesome, promoting canary to 100% after the 10:00 UTC checkpoint.</p>",
                    "Awesome, promoting canary to 100% after the 10:00 UTC checkpoint.",
                    vec![],
                    vec![],
                    vec![],
                    0,
                ),
            ],
        };

        app.activity_mentions = vec![
            channel_msgs[1].clone(),
            make_msg(
                "chat:chat-release-squad",
                "m-209",
                None,
                None,
                "u-priya",
                "Priya Patel",
                false,
                "2026-11-19T09:05:00",
                "<p><at id=\"0\">Alex Rivera</at> load-test signoff ready for review.</p>",
                "@Alex Rivera load-test signoff ready for review.",
                vec![],
                vec![MentionInfo {
                    id: 0,
                    user_id: "u-alex".to_string(),
                    display_name: "Alex Rivera".to_string(),
                }],
                vec![],
                0,
            ),
        ];

        app.active_conv_key = Some(chan_key.clone());
        app.active_target = Some(chan_target.clone());
        app.messages = channel_msgs.clone();

        let mut ui = UiState::from_config(&cfg);
        ui.theme = Theme::midnight_dark();
        ui.theme_preset = ThemePreset::Dark;
        ui.density = DensityMode::Cozy;
        ui.show_nav_rail = true;
        ui.inline_images = false;
        ui.active_nav_tab = TAB_CHATS;
        ui.nav_selected = 1;
        ui.focus = Focus::Chat;
        ui.chat_scroll.selected_idx = Some(0);
        ui.spinner_tick = 0;
        ui.toasts.clear();

        Self {
            app,
            ui,
            chan_key,
            chan_target,
            dm_elena_key,
            dm_elena_target,
            channel_msgs,
            elena_msgs,
            thread,
            _focus_rx: focus_rx,
            _cmd_rx: cmd_rx,
            _ui_rx: ui_rx,
        }
    }
}

#[test]
fn snapshot_channel_chat_wide_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.unread_anchor = Some((fx.chan_key.clone(), "2026-11-19T09:26:00".to_string()));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_channel_with_thread_drawer_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.active_nav_tab = TAB_TEAMS;
    fx.ui.nav_selected = 1;
    fx.app.active_conv_key = Some(fx.chan_key.clone());
    fx.app.active_target = Some(fx.chan_target.clone());
    fx.app.messages = fx.channel_msgs.clone();
    fx.app.active_thread = Some(fx.thread.clone());
    fx.ui.thread_drawer_open = true;
    fx.ui.focus = Focus::Thread;
    fx.ui.chat_scroll.selected_idx = Some(0);
    fx.ui.thread_scroll.selected_idx = Some(2);
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_dm_chat_medium_80x24() {
    let mut fx = SnapshotFixture::new();
    fx.ui.active_nav_tab = TAB_CHATS;
    fx.ui.nav_selected = 2;
    fx.app.active_conv_key = Some(fx.dm_elena_key.clone());
    fx.app.active_target = Some(fx.dm_elena_target.clone());
    fx.app.messages = fx.elena_msgs.clone();
    fx.ui.focus = Focus::Chat;
    fx.ui.chat_scroll.selected_idx = Some(2);
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 80, 24);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_narrow_chat_72x24() {
    let mut fx = SnapshotFixture::new();
    fx.ui.narrow_pane = NarrowPane::Chat;
    fx.ui.focus = Focus::Chat;
    fx.ui.chat_scroll.selected_idx = Some(1);
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 72, 24);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_composer_draft_with_staged_image_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.focus = Focus::Composer;
    fx.ui.composer.load_text(
        "Promoting v2.4.0 to 100% now.\nAttaching the final P99 latency snapshot for signoff.",
    );
    fx.ui.composer.stage_inline_image(
        vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        "image/png",
        Some("latency-p99.png".to_string()),
    );
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_activity_mentions_tab_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.active_nav_tab = TAB_ACTIVITY;
    fx.ui.nav_selected = 0;
    fx.ui.focus = Focus::Nav;
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_command_palette_120x36() {
    let mut fx = SnapshotFixture::new();
    let mut palette = CommandPalette::new();
    palette.query = ">".to_string();
    palette.selected = 3;
    fx.ui.push_overlay(Overlay::CommandPalette(palette));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_search_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.search_query = "canary".to_string();
    fx.app.search_results = vec![
        SearchHit {
            conv_key: fx.chan_key.clone(),
            conv_title: "#platform-release".to_string(),
            kind: ConversationKind::Channel,
            msg_id: "m-101".to_string(),
            parent_msg_id: None,
            author_name: "Elena Park".to_string(),
            created_at: "2026-11-19T09:12:00".to_string(),
            snippet: "Canary deployed to 25% of traffic. P99 gateway latency dropped to 19ms."
                .to_string(),
        },
        SearchHit {
            conv_key: fx.chan_key.clone(),
            conv_title: "#platform-release".to_string(),
            kind: ConversationKind::Channel,
            msg_id: "r-303".to_string(),
            parent_msg_id: Some("m-101".to_string()),
            author_name: "Alex Rivera".to_string(),
            created_at: "2026-11-19T09:19:00".to_string(),
            snippet: "Awesome, promoting canary to 100% after the 10:00 UTC checkpoint."
                .to_string(),
        },
    ];
    let overlay = SearchOverlay {
        query: "canary".to_string(),
        selected: 0,
    };
    fx.ui.push_overlay(Overlay::Search(overlay));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_room_info_120x36() {
    let mut fx = SnapshotFixture::new();
    let info = RoomInfoState { selected: 1 };
    fx.ui.push_overlay(Overlay::RoomInfo(info));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_presence_120x36() {
    let mut fx = SnapshotFixture::new();
    let presence = PresenceOverlay { selected: 1 };
    fx.ui.push_overlay(Overlay::Presence(presence));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_settings_120x36() {
    let mut fx = SnapshotFixture::new();
    let settings = SettingsState { selected: 5 };
    fx.ui.push_overlay(Overlay::Settings(settings));
    let rendered = scrub_settings_config_path(&render_snapshot(&mut fx.app, &mut fx.ui, 120, 36));
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_help_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.push_overlay(Overlay::help());
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_theme_picker_120x36() {
    let mut fx = SnapshotFixture::new();
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    fx.ui.push_overlay(Overlay::theme_picker(picker));
    let rendered = render_snapshot(&mut fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}
