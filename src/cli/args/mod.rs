//! CLI argument definitions (`clap`) and hyphen-leading value normalization.

mod normalize;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[cfg(test)]
pub(super) use self::normalize::has_candidate_hyphen_value;
use self::normalize::normalize_cli_args;

const ENV_AFTER_HELP: &str = "\
Environment Variables:
  TEAMS_TOKEN_FILE=<PATH>               Load an external token file (JWT or JSON) directly (skips OS keyring)
  TEAMS_TOKEN_REFRESH_CMD=<CMD>         Command hook to run automatically when the token is about to expire
  TEAMS_TOKEN_REFRESH_MINS=<MINS>       Minutes remaining before triggering refresh hook [default: 5]
  TEAMS_ACCESS_TOKEN=<JWT>              Inject a Bearer access token directly (skips OS keyring)
  TEAMS_DISABLE_KEYRING=1               Disable the OS keyring (use credentials.json file only)
  TEAMS_CLIENT_ID / TEAMS_TENANT_ID     Override Entra app Client ID / Tenant ID
  TEAMS_CONFIG_DIR / TEAMS_DATA_DIR     Override config and local SQLite cache directories
  TEAMS_CLI_CACHE_SECS=<SECS>           Local cache TTL in seconds for CLI read commands [default: 0; --cached/--fast prefers cache]
  TEAMS_AUTO_DAEMON=1                   Auto-start/connect to background sync daemon (config.toml: auto_daemon = true) [default: false]
  TEAMS_IMAGE_PROTOCOL=<PROTO>          Terminal image protocol (auto, kitty, iterm2, sixel, halfblock)
  TEAMS_EXTRA_CA_PEM=<PATH>             Extra trusted root CAs (PEM) for TLS-inspecting proxies; SSL_CERT_FILE and NODE_EXTRA_CA_CERTS are also read

Background Sync Daemon:
  teams daemon start | status | stop | restart";

#[derive(Parser, Debug)]
#[command(
    name = "teams",
    version,
    about = "Microsoft Teams terminal client (CLI · TUI · HTTP API · MCP)",
    long_about = "Terminal client for Microsoft Teams powered by Microsoft Graph v1.0.\n\
                  Running without a subcommand checks authentication and launches the TUI.",
    after_help = ENV_AFTER_HELP
)]
pub struct Cli {
    /// Color theme name override for this session (e.g. default, midnight-dark, catppuccin-mocha, tokyo-night, nord, dracula, or custom .toml stem)
    #[arg(long, global = true, value_name = "THEME")]
    pub theme: Option<String>,
    /// Use pure 7-bit ASCII glyphs instead of Unicode icons (also enabled by BITEFOUNDRY_ASCII=1 or TERM=dumb)
    #[arg(long, global = true)]
    pub no_nerd_fonts: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    pub fn parse() -> Self {
        Self::parse_from(std::env::args_os())
    }

    pub fn parse_from<I, T>(itr: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        match Self::try_parse_from(itr) {
            Ok(cli) => cli,
            Err(err) => err.exit(),
        }
    }

    pub fn try_parse_from<I, T>(itr: I) -> std::result::Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let raw: Vec<std::ffi::OsString> = itr.into_iter().map(Into::into).collect();
        match normalize_cli_args(&raw) {
            Some(normalized) => <Self as Parser>::try_parse_from(normalized),
            None => <Self as Parser>::try_parse_from(raw),
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Sign in with Microsoft Entra ID (OAuth 2.0) and store tokens
    #[command(visible_alias = "in")]
    Login {
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long)]
        tenant_id: Option<String>,
        #[arg(long)]
        device_code: bool,
        #[arg(long)]
        client_secret: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        json: bool,
    },
    /// Remove stored authentication tokens
    #[command(visible_alias = "out")]
    Logout {
        #[arg(long)]
        json: bool,
    },
    /// Display the currently signed-in user profile and token status
    Whoami {
        #[arg(long)]
        json: bool,
    },
    /// Show config/DB/keyring paths and optional Graph connectivity diagnostics
    Doctor {
        /// Probe live connectivity via Graph `/me` and `/me/presence`
        #[arg(long)]
        probe: bool,
        #[arg(long)]
        json: bool,
    },
    /// List 1:1, group, and meeting chats
    #[command(visible_alias = "ls")]
    Chats {
        /// Maximum number of chats to fetch
        #[arg(long, visible_alias = "top", default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        refresh: bool,
        /// Read from local SQLite cache first (skips network requests)
        #[arg(long, visible_alias = "fast")]
        cached: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a new 1:1 or group chat
    #[command(name = "new-chat")]
    NewChat {
        /// User email or Entra user ID to invite (repeatable)
        #[arg(long = "to", required = true, value_name = "email_or_id")]
        to: Vec<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        message: Option<String>,
        /// Read the first message from a file (`-` reads stdin)
        #[arg(long, value_name = "PATH", conflicts_with = "message")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Change the topic of an existing group chat
    #[command(after_help = "Requires delegated Chat.ReadWrite and access to the group chat.")]
    UpdateChat {
        target: String,
        /// New group chat topic (up to 250 characters, without colons)
        #[arg(long)]
        topic: String,
        #[arg(long)]
        json: bool,
    },
    /// List joined teams and channels
    Teams {
        /// Maximum number of teams per page [JSON default: 50; text output lists all]
        #[arg(long, visible_alias = "top")]
        limit: Option<usize>,
        /// Read the next page from the local cache; pass next_cursor from the previous page
        #[arg(long, conflicts_with = "refresh")]
        cursor: Option<String>,
        #[arg(long)]
        refresh: bool,
        /// Read from local SQLite cache first (skips network requests)
        #[arg(long, visible_alias = "fast")]
        cached: bool,
        #[arg(long)]
        json: bool,
    },
    /// List channels for a specific team
    Channels {
        team_query: String,
        /// Maximum number of channels per page [JSON default: 50; text output lists all]
        #[arg(long, visible_alias = "top")]
        limit: Option<usize>,
        /// Read the next page from the local cache; pass next_cursor from the previous page
        #[arg(long, conflicts_with = "refresh")]
        cursor: Option<String>,
        #[arg(long)]
        refresh: bool,
        /// Read from local SQLite cache first (skips network requests)
        #[arg(long, visible_alias = "fast")]
        cached: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read recent messages from a chat or channel, or a specific channel thread with `--thread`
    #[command(
        visible_alias = "cat",
        after_help = "Query modes:\n  Conversation history: teams read <TARGET> [--limit N] [--before TIMESTAMP_OR_MSG_ID]\n  Channel thread view:  teams read <TARGET> --thread <ROOT_MSG_ID> [--limit N]\nNote: --thread and --before are mutually exclusive (thread views do not support --before)."
    )]
    Read {
        target: String,
        /// Maximum number of messages, or replies when --thread includes the root separately
        #[arg(long, visible_alias = "top", default_value_t = 30)]
        limit: usize,
        /// Fetch messages older than this timestamp (ISO-8601 / YYYY-MM-DD) or message ID (conflicts with --thread)
        #[arg(long, value_name = "TIMESTAMP_OR_MSG_ID", conflicts_with = "thread")]
        before: Option<String>,
        /// Read a specific channel thread by root message ID (conflicts with --before)
        #[arg(long, conflicts_with = "before")]
        thread: Option<String>,
        #[arg(long)]
        offline: bool,
        /// Read from local SQLite cache first (falls back to network if empty or insufficient)
        #[arg(long, visible_alias = "fast")]
        cached: bool,
        #[arg(long)]
        json: bool,
        /// Compatibility alias: compact output is the --json default
        #[arg(long, requires = "json")]
        compact: bool,
        /// Return complete conversation and message objects instead of the compact default
        #[arg(long, requires = "json", conflicts_with = "compact")]
        full: bool,
        /// Render styled ANSI terminal output using the TUI message renderer (respects NO_COLOR=1)
        #[arg(short = 'p', long = "print", conflicts_with = "json")]
        print: bool,
        /// Pipe styled ANSI output through $PAGER (implies --print)
        #[arg(long, conflicts_with = "json")]
        pager: bool,
    },
    /// Read a team channel root post and its thread replies
    Thread {
        channel_target: String,
        root_msg_id: String,
        /// Maximum number of replies (the root is included separately)
        #[arg(long, visible_alias = "top", default_value_t = 50)]
        limit: usize,
        /// Read a previous thread fetch from the local cache
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        json: bool,
        /// Compatibility alias: compact output is the --json default
        #[arg(long, requires = "json")]
        compact: bool,
        /// Return complete conversation and message objects instead of the compact default
        #[arg(long, requires = "json", conflicts_with = "compact")]
        full: bool,
        /// Render styled ANSI terminal output using the TUI thread renderer (respects NO_COLOR=1)
        #[arg(short = 'p', long = "print", conflicts_with = "json")]
        print: bool,
        /// Pipe styled ANSI output through $PAGER (implies --print)
        #[arg(long, conflicts_with = "json")]
        pager: bool,
    },
    /// Send a Markdown message
    #[command(
        visible_alias = "msg",
        after_help = "Markdown support: converts **bold**, *italic*, `code`, ~~strike~~, [label](url), > quote, fenced code blocks, single-level `- ` bullet lists, and @mentions. Headings (#), tables (|...|), _italic_, nested lists, and numbered lists are sent verbatim."
    )]
    Send {
        target: String,
        /// Markdown body (`-` reads stdin)
        #[arg(required_unless_present = "body_file", conflicts_with = "body_file")]
        markdown: Option<String>,
        /// Read the Markdown body from a file (`-` reads stdin)
        #[arg(long, value_name = "PATH")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        subject: Option<String>,
        /// Add a mention: <user_id:DisplayName> (repeatable; @DisplayName must appear in the body or the command fails; duplicate display names are assigned in --mention order)
        #[arg(long = "mention", value_name = "user_id:DisplayName")]
        mention: Vec<String>,
        #[arg(long)]
        important: bool,
        #[arg(long)]
        json: bool,
        /// Return complete conversation and message objects instead of the compact default
        #[arg(long, requires = "json")]
        full: bool,
    },
    /// Reply to a channel thread or quote-reply to a chat message
    Reply {
        target: String,
        msg_id: String,
        /// Markdown body (`-` reads stdin)
        #[arg(required_unless_present = "body_file", conflicts_with = "body_file")]
        markdown: Option<String>,
        /// Read the Markdown body from a file (`-` reads stdin)
        #[arg(long, value_name = "PATH")]
        body_file: Option<PathBuf>,
        /// Add a mention: <user_id:DisplayName> (repeatable; @DisplayName must appear in the body or the command fails; duplicate display names are assigned in --mention order)
        #[arg(long = "mention", value_name = "user_id:DisplayName")]
        mention: Vec<String>,
        #[arg(long)]
        important: bool,
        #[arg(long)]
        json: bool,
        /// Return complete conversation and message objects instead of the compact default
        #[arg(long, requires = "json")]
        full: bool,
    },
    /// Upload and send a file via OneDrive/SharePoint (or inline image with `--inline`)
    #[command(name = "send-file", visible_alias = "file")]
    SendFile {
        target: String,
        path: PathBuf,
        #[arg(long)]
        caption: Option<String>,
        /// Read the caption from a file (`-` reads stdin)
        #[arg(long, value_name = "PATH", conflicts_with = "caption")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        inline: bool,
        #[arg(long)]
        json: bool,
        /// Return complete conversation and message objects instead of the compact default
        #[arg(long, requires = "json")]
        full: bool,
    },
    /// Download a message attachment
    #[command(visible_alias = "dl")]
    Download {
        target: String,
        msg_id: String,
        #[arg(long, default_value_t = 0)]
        index: usize,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Set or remove a reaction (like, heart, laugh, surprised, sad, angry) on a message
    React {
        target: String,
        msg_id: String,
        reaction: String,
        #[arg(long)]
        off: bool,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Edit a message you sent
    #[command(
        after_help = "Channel edits require delegated ChannelMessage.ReadWrite (or legacy Group.ReadWrite.All). Chat edits require delegated Chat.ReadWrite. Graph reports permission and policy denials as errors."
    )]
    Edit {
        target: String,
        msg_id: String,
        /// Replace the entire message body with this Markdown (`-` reads stdin)
        #[arg(required_unless_present_any = ["find", "subject", "body_file"], conflicts_with_all = ["find", "replace", "subject", "body_file"])]
        new_markdown: Option<String>,
        /// Read the replacement Markdown from a file (`-` reads stdin)
        #[arg(long, value_name = "PATH", conflicts_with_all = ["find", "replace", "subject"])]
        body_file: Option<PathBuf>,
        /// Find one exact phrase in a single editable text node in the current body
        #[arg(long, requires = "replace")]
        find: Option<String>,
        /// Replace the phrase with literal text and preserve the surrounding HTML
        #[arg(long, requires = "find")]
        replace: Option<String>,
        /// Set the subject of a channel root post you sent
        #[arg(long, conflicts_with_all = ["new_markdown", "find", "replace", "thread"])]
        subject: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        /// Edit only while the message's etag (from `read --json`) is unchanged; checked by
        /// reading the message first, nothing is written on a mismatch
        #[arg(long, value_name = "ETAG")]
        if_match: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Delete a message you sent
    Delete {
        target: String,
        msg_id: String,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// List members of a chat or channel
    Members {
        target: String,
        /// Maximum number of members per page [JSON default: 50; text output lists all]
        #[arg(long, visible_alias = "top")]
        limit: Option<usize>,
        /// Read the next page from the local cache; pass next_cursor from the previous page
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        json: bool,
    },
    /// Search directory users by display name or email prefix
    Users {
        query: String,
        /// Maximum number of users to return
        #[arg(long, visible_alias = "top", default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Search messages in the local SQLite FTS5 cache
    Search {
        query: String,
        #[arg(long)]
        target: Option<String>,
        /// Maximum number of results to return
        #[arg(long, visible_alias = "top", default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Sync chats, teams, channels, and message history to the local SQLite cache
    Sync {
        /// Deep-sync only a specific conversation or channel
        #[arg(long)]
        target: Option<String>,
        /// Number of recent chats to sync
        #[arg(long, default_value_t = 100)]
        chats: usize,
        /// Number of messages per conversation/channel to backfill into local FTS5 cache
        #[arg(long, visible_aliases = ["limit", "top"], default_value_t = 50)]
        depth: usize,
        #[arg(long)]
        json: bool,
    },
    /// Export a conversation to Markdown, JSON, or plain text
    Export {
        target: String,
        #[arg(long, default_value = "md", value_parser = ["md", "json", "txt"])]
        format: String,
        #[arg(long)]
        include_threads: bool,
        /// Maximum number of messages to export
        #[arg(long, visible_alias = "top", default_value_t = 200)]
        limit: usize,
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Get or set your presence status
    Presence {
        #[arg(
            long,
            value_name = "Available|Busy|DoNotDisturb|BeRightBack|Away|Reset"
        )]
        set: Option<String>,
        #[arg(long)]
        activity: Option<String>,
        #[arg(long)]
        expiration_mins: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Render a message image attachment or local image in the terminal
    Preview {
        target: Option<String>,
        msg_id: Option<String>,
        #[arg(long)]
        attachment: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        cols: Option<u16>,
        #[arg(long)]
        rows: Option<u16>,
        /// Image rendering protocol override (auto, kitty, iterm2, sixel, halfblock)
        #[arg(long, value_name = "PROTOCOL")]
        protocol: Option<String>,
    },
    /// Render a local image file in the terminal
    #[command(name = "preview-file")]
    PreviewFile {
        path: PathBuf,
        #[arg(long)]
        cols: Option<u16>,
        #[arg(long)]
        rows: Option<u16>,
        /// Image rendering protocol override (auto, kitty, iterm2, sixel, halfblock)
        #[arg(long, value_name = "PROTOCOL")]
        protocol: Option<String>,
    },
    /// Check for or apply updates from GitHub Releases
    Update {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Launch the interactive terminal UI (TUI)
    #[command(visible_alias = "chat")]
    Tui,
    /// Start the local HTTP JSON API server for agents
    #[command(visible_alias = "api")]
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(long, default_value_t = crate::serve::DEFAULT_PORT)]
        port: u16,
        /// Bearer token callers must present; without it a random one is generated and
        /// printed to stderr (loopback binds only)
        #[arg(long)]
        token: Option<String>,
        /// Run a loopback server with no bearer token at all
        #[arg(long, conflicts_with = "token")]
        allow_keyless: bool,
        /// Exact browser origin allowed to call the API, e.g. http://localhost:3000 (repeatable)
        #[arg(long = "cors-origin", value_name = "ORIGIN")]
        cors_origin: Vec<String>,
        /// Expose write tools on `POST /mcp` (read-only tools only by default)
        #[arg(long = "mcp-allow-write")]
        mcp_allow_write: bool,
        /// Character budget before truncating `POST /mcp` tool output
        #[arg(long = "mcp-max-output-chars", value_name = "CHARS", default_value_t = bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS)]
        mcp_max_output_chars: usize,
    },
    /// Start the stdio MCP (JSON-RPC 2.0) server for agents
    #[command(visible_alias = "mcp-server")]
    Mcp {
        /// Hide and reject tools that write data
        #[arg(long)]
        read_only: bool,
        /// Character budget before truncating MCP tool output
        #[arg(long, default_value_t = bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS)]
        max_output_chars: usize,
    },
    /// Control the background sync daemon (`start` | `stop` | `status` | `restart` | `run`)
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum DaemonCommand {
    /// Start the background sync daemon (returns status if already running)
    Start {
        #[arg(long)]
        json: bool,
    },
    /// Stop the running background sync daemon
    Stop {
        #[arg(long)]
        json: bool,
    },
    /// Query the background sync daemon status
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Restart the background sync daemon
    Restart {
        #[arg(long)]
        json: bool,
    },
    /// Run the background sync daemon in the foreground (internal use)
    Run,
}

impl Command {
    pub(super) fn json_output(&self) -> bool {
        match self {
            Command::Login { json, .. }
            | Command::Logout { json }
            | Command::Whoami { json }
            | Command::Doctor { json, .. }
            | Command::Chats { json, .. }
            | Command::NewChat { json, .. }
            | Command::UpdateChat { json, .. }
            | Command::Teams { json, .. }
            | Command::Channels { json, .. }
            | Command::Read { json, .. }
            | Command::Thread { json, .. }
            | Command::Send { json, .. }
            | Command::Reply { json, .. }
            | Command::SendFile { json, .. }
            | Command::Download { json, .. }
            | Command::React { json, .. }
            | Command::Edit { json, .. }
            | Command::Delete { json, .. }
            | Command::Members { json, .. }
            | Command::Users { json, .. }
            | Command::Search { json, .. }
            | Command::Sync { json, .. }
            | Command::Presence { json, .. }
            | Command::Update { json, .. } => *json,
            Command::Daemon { command } => match command {
                DaemonCommand::Start { json }
                | DaemonCommand::Stop { json }
                | DaemonCommand::Status { json }
                | DaemonCommand::Restart { json } => *json,
                DaemonCommand::Run => false,
            },
            Command::Export { .. }
            | Command::Preview { .. }
            | Command::PreviewFile { .. }
            | Command::Tui
            | Command::Serve { .. }
            | Command::Mcp { .. } => false,
        }
    }
}
