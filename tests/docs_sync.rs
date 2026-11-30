//! 1:1 cross-verification tests preventing drift between Rust code, TUI `?` Help,
//! `README.md`, `docs/MCP.md`, `docs/API.md`, `docs/openapi.yaml`, and `docs/design.md`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use clap::CommandFactory;
use ratatui::{backend::TestBackend, layout::Rect, Terminal};

use teams_cli::{
    cli::Cli,
    mcp,
    serve::{ServeOptions, DEFAULT_PORT},
    ui::{
        action::{registry::TEAMS_ACTION_DESCRIPTORS, TEAMS_ACTIONS},
        app::UiState,
        hitmap::HitMap,
        overlays::{build_help_columns, draw_help},
    },
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_doc(rel_path: &str) -> String {
    let path = repo_root().join(rel_path);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Extracts the first backticked token (`\`name\``) from every Markdown table row
/// under a section heading until the next `## ` or `### ` heading.
fn parse_markdown_table_first_column(doc: &str, heading_prefix: &str) -> BTreeSet<String> {
    let mut in_section = false;
    let mut names = BTreeSet::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with(heading_prefix) {
            in_section = true;
            continue;
        }
        if in_section && (trimmed.starts_with("## ") || trimmed.starts_with("### ")) {
            break;
        }
        if !in_section || !trimmed.starts_with('|') {
            continue;
        }
        let Some(first_cell) = trimmed.split('|').nth(1) else {
            continue;
        };
        let cell = first_cell.trim();
        if let Some(stripped) = cell.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
            if !stripped.is_empty() {
                names.insert(stripped.to_string());
            }
        }
    }
    names
}

/// Extracts all backticked snake_case tool names from the `### MCP Server` section in `README.md`.
fn parse_readme_mcp_tools(readme: &str) -> BTreeSet<String> {
    let mut in_section = false;
    let mut names = BTreeSet::new();
    for line in readme.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### MCP Server") {
            in_section = true;
            continue;
        }
        if in_section && (trimmed.starts_with("## ") || trimmed.starts_with("### ")) {
            break;
        }
        if !in_section {
            continue;
        }
        if trimmed.starts_with("Exposes ") {
            let mut rest = trimmed;
            while let Some(start) = rest.find('`') {
                let after = &rest[start + 1..];
                let Some(end) = after.find('`') else {
                    break;
                };
                let token = &after[..end];
                if token.contains('_')
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
                {
                    names.insert(token.to_string());
                }
                rest = &after[end + 1..];
            }
            break;
        }
    }
    names
}

// ---------------------------------------------------------------------------
// Invariant 1: clap CLI <-> README.md
// ---------------------------------------------------------------------------

#[test]
fn cli_subcommands_and_flags_are_documented_in_readme() {
    let readme = read_doc("README.md");
    let mut cmd = Cli::command();
    cmd.build();

    let mut missing_subcommands = Vec::new();
    let mut subcommand_count = 0usize;
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let name = sub.get_name();
        if name == "help" {
            continue;
        }
        subcommand_count += 1;
        let backticked = format!("`{name}`");
        let invoked = format!("teams {name}");
        if !readme.contains(&backticked) && !readme.contains(&invoked) {
            missing_subcommands.push(name.to_string());
        }
    }
    assert!(
        subcommand_count >= 25,
        "expected >= 25 top-level CLI subcommands, found {subcommand_count}"
    );
    assert!(
        missing_subcommands.is_empty(),
        "CLI subcommands missing from README.md: {missing_subcommands:?}"
    );

    // Every non-hidden global flag on Cli must appear in README.md.
    let mut missing_global_flags = Vec::new();
    for arg in cmd.get_arguments() {
        if !arg.is_global_set() || arg.is_hide_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            let flag = format!("--{long}");
            if !readme.contains(&flag) {
                missing_global_flags.push(flag);
            }
        }
    }
    assert!(
        missing_global_flags.is_empty(),
        "Global CLI flags missing from README.md: {missing_global_flags:?}"
    );

    // Key cross-command output flags must also be documented in README.md.
    for flag in [
        "--no-nerd-fonts",
        "--theme",
        "--json",
        "-p",
        "--print",
        "--pager",
    ] {
        assert!(
            readme.contains(flag),
            "expected key CLI flag `{flag}` to be documented in README.md"
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant 2: TEAMS_ACTIONS (ActionRegistry) <-> ? Help <-> README.md
// ---------------------------------------------------------------------------

#[test]
fn action_registry_matches_help_overlay_and_readme() {
    let readme = read_doc("README.md");

    // 1. Every descriptor in TEAMS_ACTION_DESCRIPTORS must appear in TEAMS_ACTIONS.help_groups().
    let help_groups = TEAMS_ACTIONS.help_groups();
    let grouped_count: usize = help_groups.iter().map(|(_, entries)| entries.len()).sum();
    assert_eq!(
        grouped_count,
        TEAMS_ACTION_DESCRIPTORS.len(),
        "TEAMS_ACTIONS.help_groups() count must match TEAMS_ACTION_DESCRIPTORS"
    );

    // 2. Every keyed action in TEAMS_ACTIONS must be present in the formatted ? Help columns
    //    AND documented in README.md.
    let ui = UiState::new();
    let cols = build_help_columns(&ui, [64, 64]);
    let help_text: String = cols
        .iter()
        .flat_map(|col| col.iter())
        .map(|line| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut missing_in_help = Vec::new();
    let mut missing_in_readme = Vec::new();
    for desc in TEAMS_ACTION_DESCRIPTORS {
        if desc.keys.is_empty() {
            continue;
        }
        let key_str = desc.keys.join(" ");
        if !help_text.contains(&key_str) {
            missing_in_help.push(format!("{:?} ({key_str})", desc.id));
        }
        let backticked = format!("`{key_str}`");
        if !readme.contains(&backticked) {
            missing_in_readme.push(format!("{:?} ({backticked})", desc.id));
        }
    }
    assert!(
        missing_in_help.is_empty(),
        "TEAMS_ACTIONS entries missing from ? Help render lines: {missing_in_help:?}"
    );
    assert!(
        missing_in_readme.is_empty(),
        "TEAMS_ACTIONS keybindings missing from README.md: {missing_in_readme:?}"
    );

    // 3. Wave S2 UX craft features must be documented in README.md.
    for token in [
        "`z`",
        "`J`",
        "`K`",
        "`Ctrl+D`",
        "`Ctrl+U`",
        "`which-key`",
        "`Shift+Y`",
    ] {
        assert!(
            readme.contains(token),
            "Wave S2 UX feature {token} missing from README.md"
        );
    }

    // 4. Smoke-render the `?` Help overlay onto a TestBackend and verify group headers appear.
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    let mut hitmap = HitMap::default();
    terminal
        .draw(|frame| {
            draw_help(frame, Rect::new(0, 0, 120, 36), &ui, &mut hitmap);
        })
        .expect("render help overlay");
    let rendered: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    for (group_title, _) in &help_groups {
        assert!(
            rendered.contains(group_title),
            "? Help TestBackend frame missing group header `{group_title}`"
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant 3: MCP tool definitions <-> docs/MCP.md & README.md
// ---------------------------------------------------------------------------

#[test]
fn mcp_tool_catalog_matches_docs_mcp_and_readme() {
    let mcp_md = read_doc("docs/MCP.md");
    let readme = read_doc("README.md");

    let rust_tools: BTreeSet<String> = mcp::tool_catalog()
        .into_iter()
        .map(|tool| {
            tool.get("name")
                .and_then(|v| v.as_str())
                .expect("MCP tool definition must have string name")
                .to_string()
        })
        .collect();
    let tool_count = rust_tools.len();
    assert!(tool_count > 0, "MCP tool catalog must not be empty");

    // Bidirectional equality: Rust MCP catalog <-> docs/MCP.md table.
    let doc_tools = parse_markdown_table_first_column(&mcp_md, "## Microsoft Teams Tools");
    assert_eq!(
        rust_tools, doc_tools,
        "MCP tool names drifted between src/mcp/catalog.rs and docs/MCP.md"
    );

    // Exact count in docs/MCP.md heading.
    let expected_heading = format!("## Microsoft Teams Tools ({tool_count})");
    assert!(
        mcp_md.contains(&expected_heading),
        "docs/MCP.md missing exact count heading `{expected_heading}`"
    );

    // Exact count & bidirectional tool list in README.md.
    let expected_highlight_count = format!("{tool_count} tools");
    let expected_section_count = format!("{tool_count} Microsoft Teams tools");
    assert!(
        readme.contains(&expected_highlight_count),
        "README.md missing exact MCP tool count `{expected_highlight_count}`"
    );
    assert!(
        readme.contains(&expected_section_count),
        "README.md missing exact MCP section count `{expected_section_count}`"
    );
    let readme_tools = parse_readme_mcp_tools(&readme);
    assert_eq!(
        rust_tools, readme_tools,
        "MCP tool names drifted between src/mcp/catalog.rs and README.md"
    );
}

// ---------------------------------------------------------------------------
// Invariant 4: Default HTTP API port consistency across code & docs
// ---------------------------------------------------------------------------

#[test]
fn default_http_port_is_consistent_across_code_and_docs() {
    // Rust constant <-> ServeOptions::default() <-> clap `serve --port` default.
    assert_eq!(ServeOptions::default().port, DEFAULT_PORT);

    let mut cmd = Cli::command();
    cmd.build();
    let serve_cmd = cmd
        .get_subcommands()
        .find(|sc| sc.get_name() == "serve")
        .expect("clap must define `serve` subcommand");
    let port_arg = serve_cmd
        .get_arguments()
        .find(|arg| arg.get_long() == Some("port"))
        .expect("`serve` subcommand must define `--port`");
    let clap_default = port_arg
        .get_default_values()
        .first()
        .and_then(|v| v.to_str())
        .expect("`serve --port` must have a default value");
    assert_eq!(
        clap_default,
        DEFAULT_PORT.to_string(),
        "clap `serve --port` default drifted from serve::DEFAULT_PORT"
    );

    // Docs consistency across README.md, docs/API.md, docs/openapi.yaml, and docs/design.md.
    let expected_loopback = format!("127.0.0.1:{DEFAULT_PORT}");
    for rel_path in [
        "README.md",
        "docs/API.md",
        "docs/openapi.yaml",
        "docs/design.md",
    ] {
        let content = read_doc(rel_path);
        assert!(
            content.contains(&expected_loopback),
            "{rel_path} must document default loopback address `{expected_loopback}`"
        );
    }
}
