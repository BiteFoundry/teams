<div align="center">

# `teams`

**Read Microsoft Teams chats and channel threads, send Markdown messages, and search cached conversations from the terminal.**

[![npm version](https://img.shields.io/npm/v/%40bitefoundry%2Fteams?color=7aa2f7&label=%40bitefoundry%2Fteams&logo=npm)](https://www.npmjs.com/package/@bitefoundry/teams)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-565f89)](https://github.com/BiteFoundry/teams/blob/master/docs/NPM.md)
[![Built with Rust & Ratatui](https://img.shields.io/badge/Rust-Ratatui-e0af68?logo=rust&logoColor=white)](https://ratatui.rs)
[![License: MIT](https://img.shields.io/badge/License-MIT-9ece6a)](https://github.com/BiteFoundry/teams/blob/master/LICENSE)
[![BiteFoundry/teams MCP server](https://glama.ai/mcp/servers/BiteFoundry/teams/badges/score.svg)](https://glama.ai/mcp/servers/BiteFoundry/teams)

[BiteFoundry](https://bitefoundry.dev/#app-teams) · [Latest release notes](https://github.com/BiteFoundry/teams/releases/latest)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://bitefoundry.dev/assets/demos/teams-dark.avif?v=20261221-4" type="image/avif">
  <source media="(prefers-color-scheme: light)" srcset="https://bitefoundry.dev/assets/demos/teams-light.avif?v=20261221-4" type="image/avif">
  <img alt="Teams TUI Demo" src="https://bitefoundry.dev/assets/demos/teams.gif?v=20261221-4">
</picture>

</div>

---

## Highlights

| Pillar | What You Get |
| --- | --- |
| **Minimal-Chrome TUI** | 3-tier responsive `ratatui` layout (`Wide` / `Medium` / `Narrow`), Pane Zoom (`z`), Composer-First workflow (`Ctrl+E` external `$EDITOR`), side-by-side Thread Drawer, `g` / `y` `which-key` leader popups, Nav Preview Scroll (`J`/`K`, `Ctrl+D`/`Ctrl+U`), Link Extractor (`u`), Interactive HTML Inspector (`H`), `zoxide` File Picker (`Ctrl+F`), Unified `Ctrl+K` Omni-Switcher, Cozy/Compact density (`Ctrl+D`), and a **Live-Preview Theme Picker (`T`)** across **14 built-in themes** (including Terminal Inherit `default`), custom `.toml` themes, `ANSI 256/16`, `NO_COLOR`, and `--no-nerd-fonts` pure ASCII mode. |
| **High-Res Terminal Images** | Native inline rendering for attachments & pasted `hostedContents` screenshots across **Kitty**, **iTerm2 (`OSC 1337`)**, **Sixel (`DCS q`)**, and **24-bit Half-Blocks (`▀`)** universal fallback with live zoom (`+`/`-`/`0`) and protocol switching (`p`). |
| **Local SQLite FTS5 + IPC Daemon** | Bundled SQLite WAL + FTS5 cache (`cache.db`) with `@odata.nextLink` deep history cursors, offline hybrid search (`teams search`), and cached CLI reads via `teams daemon`. |
| **4-in-1 Agent Interface** | One static binary (Windows, macOS, Linux **GLIBC 2.28 / AlmaLinux 8+**) delivers **TUI**, scriptable **CLI (`--json`)**, **Axum HTTP REST API (`teams serve`)**, and **stdio MCP server (`teams mcp`, 16 tools)**. |

---

## Quick Start

```bash
# 1. Install the native binary (choose one — no Node.js required for brew/curl/PowerShell)
brew install bitefoundry/tap/teams                          # macOS & Linux (Homebrew)
curl -fsSL https://bitefoundry.dev/i | sh -s teams          # macOS & Linux (SHA256-verified)
npm i -g @bitefoundry/teams                                 # Windows / macOS / Linux (npm)
# Windows PowerShell (no Node): & ([scriptblock]::Create((irm https://bitefoundry.dev/w))) teams

# 2. Sign in with the desktop application registered by your organization
teams login --client-id YOUR_CLIENT_ID --tenant-id YOUR_TENANT_ID

# 3. Launch the interactive TUI
teams
```

Docs & architecture: [bitefoundry.dev/teams](https://bitefoundry.dev/teams) · [Engineering Design (`docs/design.md`)](https://github.com/BiteFoundry/teams/blob/master/docs/design.md)

```sh
teams read "Release Room" --json
```

Read a conversation in compact JSON. The response identifies omitted fields and distinguishes loaded thread replies from the total. For full detail, add `--full` in the CLI or pass `compact: false` to `get_messages` and `get_thread` in MCP.

IT administrators can register the app, select delegated permissions and verify a sign-in in Entra. For the public Microsoft Graph Command Line Tools client, run `teams login`. [Company app registration guide](https://github.com/BiteFoundry/teams/blob/master/docs/ENTERPRISE.md)

Update a global npm install with `npm install -g @bitefoundry/teams@latest`. For a standalone binary from [GitHub Releases](https://github.com/BiteFoundry/teams/releases), use `teams update`. To build from source, run `cargo build --release --locked`.

> **External Token Brokers & Custom Entra ID Apps:** Supports `TEAMS_ACCESS_TOKEN`, `TEAMS_TOKEN_FILE`, `TEAMS_TOKEN_REFRESH_CMD` (including `az account get-access-token`), and custom `--client-id` / `--tenant-id`. Run `teams whoami` or `teams doctor --probe` for instant JWT scope diagnostics.
>
> **Corporate TLS-inspecting proxies:** Teams trusts the bundled Mozilla roots and the OS certificate store. If requests still fail with `tls_untrusted_certificate`, export the corporate root CA as PEM and set `TEAMS_EXTRA_CA_PEM=<path>` (`SSL_CERT_FILE` and `NODE_EXTRA_CA_CERTS` are also read). See [docs/ENTERPRISE.md](https://github.com/BiteFoundry/teams/blob/master/docs/ENTERPRISE.md#corporate-proxy-and-custom-root-ca).

---

## Keybindings Cheat Sheet

All TUI shortcuts are defined in a single action registry (`TEAMS_ACTIONS`) that drives `?` Help, `which-key` leader popups, scoped status hints, and the Command Palette.

| Key | Context | Action |
| --- | --- | --- |
| `Ctrl+K` | Global | **Omni-Switcher / Command Palette** (`>` commands, `#` channels, `@` chats, `/` search) |
| `1` / `2` / `3` (`Alt+1..3`) | Browse | Switch **Chats** / **Teams** / **Activity** (`@mentions`) tabs |
| `g s` / `g c` / `g t` / `g g` / `G` | Browse | `which-key` **Go** leader: Sidebar / Chat / Thread drawer / Top / Bottom |
| `u / Alt+u` / `U` / `` ` `` / `Tab` | Nav / Browse | Jump to next / previous unread · toggle last conversation · cycle pane focus |
| `j` / `k` / `↑` / `↓` | Nav / Chat | Navigate conversations, messages, or thread replies |
| `J` / `K` / `Ctrl+D` / `Ctrl+U` | Nav | Scroll right-hand **Chat Preview** down/up 3 lines (`J`/`K`) or half-page (`Ctrl+D`/`Ctrl+U`) |
| `y m` / `y y` / `y l` / `y i` | Browse | `which-key` **Yank** leader: copy message (`y m`, quick `y y`) / deep link (`y l`) / ID (`y i`) |
| `i` / `Enter` / `Ctrl+E` | Chat / Composer | Focus Composer (`Enter` sends, `Shift+Enter` newline, `Ctrl+V` pastes image) / open external `$EDITOR` |
| `t` / `Alt+T` / `Esc` | Chat / Thread | Open right-side **Thread Drawer** / toggle Composer target (`Thread` vs `Channel`) / close Thread Drawer |
| `Ctrl+S` / `Ctrl+Shift+X` | Composer | Toggle channel post **Subject** field / clear staged pending images |
| `r` / `+` / `Del` (`Shift+Y`) / `m` | Chat / Thread | Quote-reply / add reaction / delete own message (`Shift+Y` destructive confirm) / toggle read or unread (`Shift+F10` opens the context menu) |
| `u` / `h` / `H` | Chat / Thread | Open **Link Extractor** (`u`) / toggle inline `href` URLs (`h`) / **Inspect Message HTML** (`H`) |
| `v` / `d` / `Ctrl+T` | Browse / Global | **Inline Image Preview** (`+`/`-`/`0` zoom, `p` protocol, `d` save) / download latest attachment / view attachments |
| `Ctrl+F` / `Ctrl+O` | Global | Open built-in **File Picker** (with `z` `zoxide` quick-jump) / send file by path |
| `o` / `s` / `F5 / R` | Browse / Global | Load older message page (`o`) / sync deep history 150 (`s`) / refresh conversations (`F5 / R`) |
| `/` / `Ctrl+N` / `Ctrl+P` / `Ctrl+U` | Global / Stream | Search local FTS5 cache / new chat / update Presence / **Room Info & Members** (`Ctrl+U` in stream) |
| `z` / `Ctrl+B` / `Ctrl+D` | Browse / Global | **Toggle Pane Zoom** (`z`) / toggle left navigation rail / toggle **Cozy / Compact** density (`Ctrl+D` in stream) |
| `T` / `,` or `Ctrl+,` / `?` / `Ctrl+Q` | Browse / Global | **Live-Preview Theme Picker** (`T`) / **Settings** / full help overlay / safe quit |

By default, a sidebar click or arrow key previews a conversation. Enter or a double-click marks it read. Sending a chat message also marks the chat read. In Settings, change **Mark as read** to **Manually** to use only the toggle, or **Immediately** to mark chats read when previewing them and when new messages arrive. Channel read state is local to this client.

### Themes & Customization

Press `T` inside the TUI to browse **14 built-in themes** with live preview (`default` Terminal Inherit, `midnight-dark`, `obsidian-dark`, `daylight-light`, `warm-paper`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `gruvbox-dark`, `gruvbox-light`, `nord`, `dracula`, `everforest-dark`, `rose-pine`), plus `ANSI 256/16` and `NO_COLOR`.

```bash
# Override theme or disable Nerd/Unicode glyphs for a single session
teams --theme catppuccin-mocha
teams --theme default          # inherit terminal background & foreground
teams --no-nerd-fonts          # pure 7-bit ASCII glyphs (also BITEFOUNDRY_ASCII=1 or TERM=dumb)
```

Drop custom `.toml` theme files into `~/.config/teams-cli/themes/*.toml` (or `~/.config/bitefoundry/themes/*.toml` to share across all BiteFoundry apps) — they appear automatically in the Theme Picker with a `[User]` badge.

---

## CLI, HTTP API & MCP

### Global Flags & Command Reference

**Global flags:** `--theme <THEME>`, `--no-nerd-fonts` (pure 7-bit ASCII glyphs; also `BITEFOUNDRY_ASCII=1` or `TERM=dumb`).  
**Output flags:** `--json` (machine-readable output across CLI subcommands; `--full` / `--compact` on message commands), `-p` / `--print` (styled ANSI terminal output on `read` and `thread`, respecting `NO_COLOR`), `--pager` (pipes styled ANSI output through `$PAGER`).

| Category | Subcommands |
| --- | --- |
| **Auth & Diagnostics** | `login` (`in`), `logout` (`out`), `whoami`, `doctor`, `update` |
| **Browse & Read** | `chats` (`ls`), `teams`, `channels`, `read` (`cat`), `thread`, `members`, `users`, `search` |
| **Write & Manage** | `new-chat`, `update-chat`, `send` (`msg`), `reply`, `send-file` (`file`), `download` (`dl`), `react`, `edit`, `delete`, `presence` |
| **Media & Offline** | `preview`, `preview-file`, `sync`, `export` |
| **Interactive & Agent Surfaces** | `tui` (`chat`), `serve` (`api`), `mcp` (`mcp-server`), `daemon` (`start` \| `stop` \| `status` \| `restart` \| `run`) |

### CLI Examples

```bash
# List chats, read history (plain, --json, or styled -p / --pager), and send Markdown
teams chats --limit 50 --json
teams read "Acme Engineering/platform-release" --limit 30
teams read "Acme Engineering/platform-release" -p --pager
teams send "Acme Engineering/platform-release" "**v2.4.0** canary is green!" --subject "Release Update"
teams reply "Acme Engineering/platform-release" 1700000000000 "Confirmed zero 5xx spikes."
teams send-file "Elena Park" ./latency-p99.png --inline --caption "P99 latency benchmark"
teams download "Elena Park" 1700000000000 --index 0
teams react "Elena Park" 1700000000000 like
teams delete "Elena Park" 1700000000000 --yes

# Read a cached thread, edit a post, or manage chats
teams thread "Acme Engineering/platform-release" 1700000000000 --offline --limit 2 --json
teams edit "Acme Engineering/platform-release" 1700000000000 --find "STATE: STAGED" --replace "STATE: READY"
teams edit "Acme Engineering/platform-release" 1700000000000 --subject "Canary rollout"
teams new-chat --to alice@contoso.com --topic "Release handoff"
teams update-chat "Release handoff" --topic "Canary war room"

# Paginate members, channels, and teams (JSON defaults to 50 per page) and search directory users
teams members "Acme Engineering/platform-release" --limit 50 --json
teams users "Alice" --limit 10 --json
teams channels "Acme Engineering" --limit 50 --cursor 50-1795260879123 --json
teams teams --limit 50 --cursor 50-1795260879123 --json

# Offline FTS5 search, deep history sync, export, inline image preview, presence, and daemon
teams search "connection pooling" --json
teams sync --chats 100 --depth 100
teams export "Acme Engineering/platform-release" --format md --include-threads
teams preview "Elena Park" 1700000000000
teams preview-file ./latency-p99.png
teams presence --set DoNotDisturb --expiration-mins 60
teams daemon start
```

`teams edit TARGET MSG_ID MARKDOWN` replaces the entire body. `--find` and `--replace` edit one exact occurrence in a single text node of the latest body, preserving links, mentions, images, and attachment references. A missing, repeated, or cross-tag match fails before the write. Channel edits require a signed-in author's delegated token with `ChannelMessage.ReadWrite` (or legacy `Group.ReadWrite.All`). Chat edits use `Chat.ReadWrite`. Graph returns an error when permissions or Teams policy deny the edit. [Microsoft Graph message update](https://learn.microsoft.com/en-us/graph/api/chatmessage-update?view=graph-rest-1.0)

`--if-match ETAG` (the `etag` field of `read --json`) edits only that version of the message: `teams` reads it first and fails without writing when the etag has changed. Graph documents no `If-Match` header for this PATCH, so an edit landing between that read and the write is not detected.

`teams edit --subject` changes the plain-text title of a channel root post you sent. Use the subject option by itself for a PATCH containing only `subject`. `teams update-chat --topic` changes an existing group chat's title using delegated `Chat.ReadWrite`. Topics allow up to 250 characters and exclude colons. [Microsoft Graph chat update](https://learn.microsoft.com/en-us/graph/api/chat-patch?view=graph-rest-1.0)

`read --json`, `read --thread --json`, and `thread --json` return compact objects by default with top-level `omitted` (omitted mention/reaction counts and field names) and a `hint` command; compact messages also include `links` (`[{ "text", "url" }]`) when `<a href>` links in `body_html` do not appear verbatim in `body_plain`. Pass `--json --full` for complete conversation and message objects (`--compact` remains a compatibility alias). In a thread, `--limit` caps the replies while including the root separately, and responses report `thread.returned`, `thread.has_more`, and `thread.root.reply_count` (the total reply count when known, or `null` when truncated). Use `--offline` after an online thread read that covered the requested replies.

`send`, `reply`, `edit`, `new-chat`, and `send-file` read the body (caption for `send-file`, first message for `new-chat`) from a file with `--body-file PATH`; `--body-file -`, or a lone `-` as the `send`/`reply`/`edit` body, reads stdin. Text such as `- item` is still sent as a Markdown list.

`send --json`, `reply --json`, and `send-file --json` also return compact acknowledgements by default (`ok`, `conversation.{conv_key,title,team_name?}`, `message.{msg_id,created_at,mentions?,attachments?}`, plus `reply_to` or `path`/`inline`); pass `--json --full` for complete conversation and message objects.

Markdown sent via `send` / `reply` converts `**bold**`, `*italic*`, `` `code` ``, `~~strike~~`, `[label](url)`, `> quote`, fenced code blocks, single-level `- ` bullet lists, and `@mentions`. Headings (`#`), tables (`|...|`), `_italic_`, nested lists, and numbered lists are sent verbatim.

When any `--json` command fails at runtime (exit `1`), stdout emits a single JSON line `{"ok":false,"error":{"code":"...","message":"..."}}` alongside the existing stderr `Error: ...` message (`error.code` is one of `target_ambiguous` with `candidates`, `target_not_found`, `not_authenticated`, `token_expired` with `details` on `whoami`, `permission_denied` with `http_status: 403`, `unauthorized` with `http_status: 401`, `not_found` with `http_status: 404`, or `error`). Usage/flag errors from argument parsing exit with code `2` and print usage text on stderr without stdout JSON.

For `members`, `channels`, and `teams`, passing `--cursor` reads the next page directly from the local SQLite cache without calling Microsoft Graph. A verified empty member list (`0` members from a completed fetch) returns `members: []` even with `--offline`, whereas an unfetched conversation fails with an error until fetched online. `teams users <QUERY>` searches directory users by display name or email prefix (`startswith`).

### Local HTTP REST API (`teams serve`)

Start an Axum JSON server on `127.0.0.1:8788`. Every route except `/health` needs a Bearer token: pass `--token <secret>`, or use the random one `teams serve` prints to stderr at start-up (`--allow-keyless` turns authentication off on loopback). Browser origins must be allowed one by one with `--cors-origin <ORIGIN>`; requests with a foreign `Host` or `Origin` get `403`.

```bash
teams serve --port 8788 --token "$TEAMS_API_TOKEN"
curl http://127.0.0.1:8788/conversations -H "Authorization: Bearer $TEAMS_API_TOKEN"
curl -X POST http://127.0.0.1:8788/conversations/Elena%20Park/messages \
  -H "Authorization: Bearer $TEAMS_API_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"markdown":"Build is green — ready to ship!"}'
```

The same server answers MCP clients at `POST /mcp` (Streamable HTTP, same bearer token). It offers read tools only unless started with `--mcp-allow-write`, never offers `send_file` or `download_attachment` (they read and write files on the server host; use `teams mcp` locally), and truncates tool output past `--mcp-max-output-chars` (default `32000`).

Full endpoint & schema docs: **[docs/API.md](https://github.com/BiteFoundry/teams/blob/master/docs/API.md)** · **[docs/openapi.yaml](https://github.com/BiteFoundry/teams/blob/master/docs/openapi.yaml)**

### MCP Server (`teams mcp`)

Exposes **16 Microsoft Teams tools** (`list_chats`, `create_chat`, `update_chat`, `list_teams_channels`, `get_messages`, `get_thread`, `send_message`, `reply_message`, `send_file`, `download_attachment`, `edit_message`, `delete_message`, `search_messages`, `list_members`, `search_users`, `get_presence`) over newline-delimited stdio JSON-RPC 2.0:

```bash
# Claude Code
claude mcp add teams -- teams mcp
```

```json
// Claude Desktop / Cursor / Windsurf MCP config
{
  "mcpServers": {
    "teams": {
      "command": "teams",
      "args": ["mcp"]
    }
  }
}
```

Full tool schemas & client setups: **[docs/MCP.md](https://github.com/BiteFoundry/teams/blob/master/docs/MCP.md)** · **[docs/NPM.md](https://github.com/BiteFoundry/teams/blob/master/docs/NPM.md)**

---

## Security & Privacy

Teams uses delegated Microsoft Graph permissions for the signed-in account. OAuth tokens use the OS keyring when available, with a local credentials file as fallback. Cached messages live in SQLite on the machine running Teams.

Start an agent with `teams mcp --read-only` to hide and reject write tools, including tools that save attachments to disk. Use `--max-output-chars <usize>` to set the tool output budget before truncation. The local HTTP API binds to loopback by default and requires a bearer token for data routes unless you explicitly enable keyless mode.

### Verifying Release Binaries

Download the release asset and its matching `SHA256SUMS.txt` from the same GitHub Release. Current releases publish `SHA256SUMS.txt` and GitHub build-provenance attestations for release archives (`.tar.gz`/`.zip`), standalone Windows x64 `teams.exe`, and `SHA256SUMS.txt` itself (npm packages also publish with `--provenance`):

```sh
# Verify build provenance for a downloaded archive or teams.exe (and optionally SHA256SUMS.txt)
gh attestation verify teams.exe --repo BiteFoundry/teams
gh attestation verify SHA256SUMS.txt --repo BiteFoundry/teams

# Verify SHA-256 checksum (confirm your downloaded filename prints "OK")
sha256sum -c SHA256SUMS.txt --ignore-missing
```

Windows executables are not yet Authenticode-signed; verify downloaded binaries with `gh attestation verify` or `SHA256SUMS.txt` before running.

---

## `@bitefoundry` Enterprise Terminal Suite

| Package | Command | Domain | Interfaces |
| --- | --- | --- | --- |
| **`@bitefoundry/teams`** *(this repo)* | `teams` | Microsoft Teams (Chats, Channels, Threads, Presence) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/outlook`](https://github.com/BiteFoundry/outlook) | `outlook` | Microsoft Outlook (Mail, Calendar, To Do, Contacts) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/onenote`](https://github.com/BiteFoundry/onenote) | `onenote` | Microsoft OneNote (Notebooks, Sections, Pages) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/sharepoint`](https://github.com/BiteFoundry/sharepoint) | `sharepoint`, `bitefoundry-onedrive` | SharePoint & OneDrive (Sites, Drives, Lists, Files) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/atlassian`](https://github.com/BiteFoundry/atlassian) | `atlassian`, `confluence`, `conf` | Jira & Confluence (Issues, Boards, Sprints, Wiki) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/notion`](https://github.com/BiteFoundry/notion) | `notion` | Notion (Pages, Databases, Blocks, Comments) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/gdocs`](https://github.com/BiteFoundry/google) | `gdocs` | Google Docs (Documents, Formatting, Comments) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/linear`](https://github.com/BiteFoundry/linear) | `linear` | Linear (Issues, Projects, Cycles) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/obsidian`](https://github.com/BiteFoundry/obsidian) | `bitefoundry-obsidian` | Obsidian (Local Vaults, Backlinks & Knowledge Graph) | TUI · CLI · HTTP · MCP |

---

## License & Disclaimer

Licensed under the [MIT License](https://opensource.org/license/mit).

Unofficial terminal client for Microsoft Teams. Not affiliated with, endorsed by, or sponsored by Microsoft Corporation.
