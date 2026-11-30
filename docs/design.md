# `teams` Engineering Design

This document describes the architecture, verified runtime invariants, design tradeoffs, explicit non-goals, security model, and terminal compatibility contract of `BiteFoundry/teams`.

---

## 1. Architecture Overview

`teams` compiles into a single native binary (`teams-cli`) that shares one authentication layer, one Microsoft Graph client, one bundled SQLite WAL + FTS5 local cache, and one adaptive two-lane sync engine across four user/agent interfaces: interactive TUI, scriptable CLI, local Axum HTTP REST API (`127.0.0.1:8788`), and stdio MCP server.

```mermaid
flowchart LR
    subgraph Auth["Auth & Credentials (src/auth.rs)"]
        KR["OS Keychain (keyring)<br/>Windows / macOS / Linux"]
        EXT["External Token Brokers<br/>TEAMS_ACCESS_TOKEN /<br/>TEAMS_TOKEN_FILE / REFRESH_CMD"]
        OAUTH["OAuth 2.0 PKCE /<br/>Device Code"]
    end

    subgraph Cloud["Microsoft Cloud"]
        GRAPH["Microsoft Graph v1.0<br/>(Chats, Channels, Threads,<br/>Presence, $batch, Delta)"]
        FILES["OneDrive / SharePoint<br/>(Upload Sessions, hostedContents)"]
    end

    subgraph Core["Local Core (Single Binary)"]
        HTTP["reqwest + rustls<br/>(Mozilla + OS Roots /<br/>TEAMS_EXTRA_CA_PEM)"]
        SYNC["2-Lane Adaptive Sync Engine (src/sync/)<br/>Lane 1: Fast Interactive Focus<br/>Lane 2: Background Poll + $batch + Delta"]
        DB["SQLite WAL + FTS5 (cache.db)<br/>trigram / unicode61 + LIKE fallback<br/>@odata.nextLink & delta cursors"]
    end

    subgraph Surfaces["4-in-1 Interfaces"]
        TUI["Interactive TUI (src/tui.rs, src/ui/)<br/>Ratatui 0.30 + bitefoundry-tui-chrome"]
        CLI["Scriptable CLI (src/cli/)<br/>--json / -p --print / --pager"]
        API["Local HTTP API (src/serve.rs)<br/>Axum on 127.0.0.1:8788"]
        MCP["MCP Server (src/mcp/)<br/>stdio JSON-RPC 2.0 (16 tools)"]
    end

    KR --> HTTP
    EXT --> HTTP
    OAUTH --> KR
    HTTP <--> GRAPH
    HTTP <--> FILES
    HTTP <--> SYNC
    SYNC <--> DB
    DB <--> TUI
    DB <--> CLI
    DB <--> API
    DB <--> MCP
    SYNC --> TUI
    SYNC --> API
```

---

## 2. Measured Footprint & Performance Characteristics

All claims below separate **code-verified invariants** (enforced in unit tests) from **reproducible local measurements** (no fabricated benchmark numbers).

### Verified Runtime & Rendering Invariants

- **Zero-wakeup idle loop (`0.0%` steady-state idle UI CPU)**:
  - Terminal input is read on a dedicated OS-blocking `EventReader` (`bitefoundry_tui_chrome::EventReader`, `src/tui.rs`) instead of polling crossterm on a fixed timer.
  - `next_ui_deadline(app, ui, now)` returns `None` whenever no transient animation (spinner), toast expiry, or `which-key` leader popup timeout is active, allowing `tokio::select!` to sleep indefinitely until the next input or sync event. Verified by `tui::tests::next_ui_deadline_returns_none_when_idle_and_earliest_when_active`.
- **Incremental per-message render cache (`1/500` edit, `0/500` hover/selection)**:
  - `src/ui/chat_view/cache.rs` maintains a thread-local `MsgRenderCache` backed by `FxHashMap<MsgRenderKey, (u64, u64, RenderedMsg)>` (`MSG_RENDER_CACHE_MAX = 2048` with LRU half-eviction to `1024`).
  - Assembled streams are stored as `ChatStream { segments: Arc<[StreamSegment]>, prefix_sums: Arc<[usize]>, ... }`. Visible viewport slicing runs in `O(log S)` via `prefix_sums.partition_point(...)` without flattening or cloning the full line vector, and inline click targets use `SmallVec<[(u16, u16, HitTarget); 2]>`.
  - Unit tests in `src/ui/chat_view/tests.rs` verify: editing 1 message in the middle of a 500-message stream re-renders **1/500** message bodies; changing hover, selection, or scroll offset re-renders **0/500** message bodies.
- **Bounded frame pacing & allocation-free layout invalidation**:
  - `FramePacer` (`bitefoundry_tui_chrome::FramePacer`, ~10 ms frame pacing) batches bursts using dual-bounded draining (`BATCH_EVENT_CAP = 4096`, `BATCH_TIME_CAP = 16ms`) with scroll/resize coalescing (`coalesce_pushed_event`).
  - `LayoutSnapshot` is `Copy` (statically checked via `assert_copy::<LayoutSnapshot>()` in `src/tui.rs`), so per-event layout change checks perform zero heap allocations.
- **Minimal CLI runtime overhead**:
  - `try_fast_help_or_version()` in `src/main.rs` handles `--help` and `--version` before constructing a Tokio runtime or TLS provider.
  - `needs_multi_thread_runtime()` selects `tokio::runtime::Builder::new_current_thread()` for one-shot CLI commands and spawns a multi-thread runtime only for long-lived interactive/server commands (`tui`, `serve`, `mcp`, `daemon run`).

### Reproducible Local Measurement Commands

```sh
# 1. Verify zero-wakeup idle deadline, Copy LayoutSnapshot, and 1/500 + 0/500 render cache invariants
cargo nextest run --all-targets -E 'test(next_ui_deadline) | test(layout_snapshot) | test(msg_render_cache)'

# 2. Measure stripped release binary size (opt-level="s", lto="fat", codegen-units=1, panic="abort")
cargo build --release --locked
ls -lh target/release/teams   # or: (Get-Item target\release\teams.exe).Length

# 3. Observe steady-state idle CPU & RSS of the TUI vs Electron desktop client
# Launch `teams`, wait ~5s for initial sync to settle, then inspect with `ps -o pid,%cpu,rss,comm` or `Get-Process teams`.
```

Qualitatively, `teams` eliminates the Chromium/V8/Electron runtime, DOM layout engine, and multi-process webview overhead of the official Microsoft Teams desktop client by running directly on native Rust, Ratatui cell diffs, and bundled SQLite.

---

## 3. Core Design Tradeoffs

| Decision | Chosen Design | Alternative Rejected | Rationale |
| --- | --- | --- | --- |
| **Local search engine** | Bundled SQLite WAL (`cache.db`, `PRAGMA journal_mode = WAL`, `synchronous = NORMAL`, `mmap_size = 64 MiB`, `cache_size = -8000`) + FTS5 `trigram` (fallback `unicode61`) + automatic `LIKE` fallback for 1–2 char tokens (`src/storage/search.rs`) | External search server (Tantivy sidecar / Meilisearch) or Graph-only online search | Single zero-dependency binary, instant offline search, accurate CJK/Korean substring matching via `trigram` for ≥ 3-char tokens and `LIKE` for short tokens, bounded memory footprint. |
| **Stream rendering cache** | Per-message `FxHashMap` LRU half-eviction (`2048 → 1024`) + `Arc<[StreamSegment]>` + `prefix_sums` binary search (`src/ui/chat_view/cache.rs`) | Full-conversation `Vec<Line>` rebuild on every frame or unbounded cache | Avoids `O(N)` re-wrapping/parsing on middle edits, hover, or selection while bounding memory during long multi-room sessions. |
| **Crash & binary size profile** | Release profile `panic = "abort"` + `opt-level = "s"` + `lto = "fat"` + `strip = "symbols"`, paired with `TerminalGuard` + `std::panic::set_hook` calling `restore_terminal_best_effort()` and Kitty graphics cleanup (`src/tui.rs`) | Unwinding panics (`panic = "unwind"`) with large unwind tables | Smaller static binary without leaving the user's terminal stuck in raw mode, alternate screen, or mouse-capture mode on a panic. |
| **Dual-lane sync engine** | Two cooperating Tokio tasks (`src/sync/scheduler.rs`, `src/sync/background.rs`): Lane 1 cancels stale in-flight focus fetches on conversation switch (`tokio::select!`); Lane 2 batches dirty chat refreshes (`$batch` ≤ 20 subrequests), rotates channel deltas, polls presence, and applies idle/deep-idle/error exponential backoff + 403/404 circuit breakers | Naive fixed-interval polling of every chat/channel, or single-lane sequential queue | Keeps active room latency low while preventing Graph `429` throttling and avoiding noisy retries on restricted (`403`) or deleted (`404`) channels. |
| **Single action registry** | Static `TEAMS_ACTIONS` (`ActionRegistry` in `src/ui/action/registry.rs`) feeds `?` Help, `which-key` leader popups, scoped footer hints, and Command Palette; enforced against `README.md` by `tests/docs_sync.rs` | Separate hand-maintained keymaps, help text, and README tables | Prevents keybinding drift across UI surfaces and documentation. |

---

## 4. Explicit Non-Goals

- **No WebRTC audio, video calls, or screen sharing**: `teams` focuses on asynchronous and real-time text, threads, files, reactions, search, and presence.
- **No Electron or full browser HTML/DOM replication**: Teams HTML bodies and Adaptive Cards are parsed into terminal-native `RichBlock`s (with an interactive `H` HTML inspector for raw/structured inspection), rather than embedding a browser engine.
- **No forced background auto-updater**: `teams` never silently replaces its own binary in the background; updates occur only when the user explicitly runs `teams update` or upgrades via their package manager (`brew`, `npm`, `cargo-binstall`).
- **No telemetry or usage analytics**: No analytics SDKs, crash-report uploads, or phone-home beacons exist anywhere in the codebase.

---

## 5. Security & Privacy Model

- **Zero telemetry**: Outbound network connections go exclusively to Microsoft Entra ID / Microsoft Graph / OneDrive / SharePoint endpoints (plus GitHub Releases only when the user invokes `teams update`). Foreign `@odata.nextLink` hosts never receive the Bearer token (tested in `mock_graph_e2e`).
- **Credential storage & corporate TLS**:
  - OAuth tokens are stored in the native OS keychain via `keyring` (Windows Credential Manager, macOS Keychain, Linux Secret Service), with explicit opt-outs (`TEAMS_ACCESS_TOKEN`, `TEAMS_TOKEN_FILE`, `TEAMS_TOKEN_REFRESH_CMD`, `TEAMS_DISABLE_KEYRING=1`).
  - TLS trusts Mozilla roots plus OS native root certificates, and supports corporate TLS-inspecting proxies via `TEAMS_EXTRA_CA_PEM`, `SSL_CERT_FILE`, and `NODE_EXTRA_CA_CERTS`.
- **Hardened local HTTP API (`teams serve`, default `127.0.0.1:8788`)**:
  - Binds to loopback `127.0.0.1:8788` by default. Non-loopback binds strictly require `--token <SECRET>` (`--allow-keyless` is rejected on non-loopback binds).
  - Every route except `GET /health` requires `Authorization: Bearer <token>` by default; without `--token`, a 32-byte random hex token is generated per session and printed once to `stderr`.
  - Loopback binds enforce a `Host` header DNS-rebinding guard (`403 host not allowed`) and strict `Origin` / `Sec-Fetch-Site: cross-site` CSRF checks (`403 cross-origin request refused`) with no wildcard CORS (`--cors-origin` matches exact origins only).
  - In `--allow-keyless` mode, attachment download `out_dir` is confined inside the configured download directory (rejecting `..`, outside absolute paths, drive-relative, UNC, and `\\?\` paths).
- **Read-only / safe agent boundaries & destructive confirmation**:
  - Offline/cache-only reads (`--offline`, `--cached`), MCP `readOnlyHint` annotations, and delegated OAuth scope separation allow safe read-only workflows without granting write scopes.
  - Irreversible remote deletion requires intentional friction on every surface: TUI message deletion uses `ConfirmFriction::DestructiveUppercaseY` (`Shift+Y` or Korean `Shift+ㅛ`, ignoring `Enter` and lowercase `y`) with a structured blast-radius summary (`src/ui/overlays/confirm.rs`); MCP `delete_message` rejects any call without literal JSON boolean `"confirm": true` before contacting Graph; CLI `delete` guards deletion behind `--yes`.
- **Supply-chain & CI hardening**:
  - Release binaries are compiled with `cargo auditable` to embed dependency SBOM metadata, and published with GitHub SLSA Build Provenance (`actions/attest-build-provenance`) plus npm `--provenance`.
  - Dependencies are audited with `cargo deny` (`deny.toml`) and pruned with `cargo machete`.
  - Every GitHub Action in `.github/workflows/` is pinned to a full 40-character commit SHA with minimal `permissions`, enforced by `actionlint`, `pinact`, and `zizmor` (`persona: "pedantic"`).

---

## 6. Terminal Compatibility Contract

- **Theme & color degradation**:
  - Resolution precedence: `NO_COLOR` (non-empty) > `--theme <name>` > persisted `config.theme_name` > `ThemePreset::Auto` (OSC 11 background luminance detection via `bitefoundry-theme`).
  - Automatic graceful degradation across **TrueColor (24-bit)** → **ANSI 256** → **ANSI 16** → **`NO_COLOR`**, preserving Teams Indigo `BrandAccent` (`#5B5FC7` light / `#8B8FF0` dark) on neutral presets.
- **Synchronized frames**:
  - Frame rendering wraps terminal writes in DEC Mode 2026 (`SyncGuard::begin()` / `CSI ? 2026 h` … `CSI ? 2026 l`) to prevent partial-frame tearing.
- **Pure ASCII & headless/pipe modes**:
  - `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, or `TERM=dumb` switches chrome icons to pure 7-bit ASCII glyphs.
  - `teams read -p` / `teams thread -p` (`--print`) and `--pager` render styled ANSI output outside alternate-screen raw mode (respecting `NO_COLOR=1`).
- **Inline terminal graphics**:
  - Probes and degrades cleanly across **Kitty** → **iTerm2 (`OSC 1337`)** → **Sixel (`DCS q`)** → **24-bit Half-Blocks (`▀`)**, with `PixelLayerTracker` erasing stale pixel regions on scroll/overlay transitions and gating pixel graphics strictly to `ImagePreview` / `HtmlPreview` overlays.
- **Windows ConPTY & mouse reporting**:
  - `ChromeTerminalGuard` snapshots and restores the original Windows console mode (preventing QuickEdit corruption) before probing graphics capabilities or enabling mouse capture.
  - `is_actionable_key` filters `KeyEventKind::Release` duplicate events emitted by Windows ConPTY.
  - VT SGR mouse reporting (`bitefoundry-tui-mouse`) provides consistent hover, drag, wheel, and click handling on Windows Terminal, ConPTY, xterm.js, and Unix terminals.
- **Korean 2-beolsik IME normalization**:
  - In non-text command modes, `which-key` leader sequences (`g`, `y`), and confirmation dialogs (`Shift+ㅛ` → `Shift+Y`), Hangul 2-beolsik jamo are normalized to their corresponding ASCII keystrokes (`src/ui/event.rs`, `src/ui/overlays/confirm.rs`), while text-input modes (`Composer`, search, filter inputs) pass Hangul through unmodified.
