#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::ffi::OsStr;

use anyhow::Result;

const TEAMS_FLAGS_WITH_VALUE: &[&str] = &["--theme"];
const TEAMS_MULTI_THREAD_CMDS: &[&str] = &[
    "tui",
    "chat",
    "serve",
    "api",
    "mcp",
    "mcp-server",
    "daemon run",
];

fn needs_multi_thread_runtime<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    bitefoundry_runtime::cli::needs_multi_thread_runtime(
        args,
        TEAMS_FLAGS_WITH_VALUE,
        TEAMS_MULTI_THREAD_CMDS,
    )
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(version) = bitefoundry_runtime::cli::try_fast_help_or_version(
        &args,
        "teams",
        env!("CARGO_PKG_VERSION"),
    ) {
        println!("{version}");
        return Ok(());
    }

    let multi_thread = needs_multi_thread_runtime(std::env::args_os());
    bitefoundry_runtime::cli::run_with_adaptive_runtime(multi_thread, move || async move {
        if let Some(res) = teams_cli::cli::try_fast_help_or_version() {
            return res;
        }

        let _ = rustls::crypto::ring::default_provider().install_default();
        if multi_thread {
            tokio::task::spawn_blocking(teams_cli::updater::cleanup_stale_old_binary);
        } else {
            teams_cli::updater::cleanup_stale_old_binary();
        }
        teams_cli::cli::run_from_env().await
    })
}

#[cfg(test)]
mod tests {
    use super::needs_multi_thread_runtime;

    #[test]
    fn detects_multi_thread_commands_only_for_tui_serve_mcp() {
        assert!(needs_multi_thread_runtime(["teams"]));
        assert!(needs_multi_thread_runtime(["teams", "--theme", "dracula"]));
        assert!(needs_multi_thread_runtime(["teams", "--no-nerd-fonts"]));
        assert!(needs_multi_thread_runtime([
            "teams",
            "--no-nerd-fonts",
            "tui"
        ]));
        assert!(!needs_multi_thread_runtime([
            "teams",
            "--no-nerd-fonts",
            "read",
            "chat:1",
            "-p"
        ]));
        assert!(needs_multi_thread_runtime(["teams", "--theme=dracula"]));
        assert!(needs_multi_thread_runtime([
            "teams", "--theme", "nord", "tui"
        ]));
        assert!(!needs_multi_thread_runtime([
            "teams", "--theme", "nord", "chats"
        ]));
        assert!(needs_multi_thread_runtime(["teams", "tui"]));
        assert!(needs_multi_thread_runtime(["teams", "chat"]));
        assert!(needs_multi_thread_runtime(["teams", "serve"]));
        assert!(needs_multi_thread_runtime(["teams", "api"]));
        assert!(needs_multi_thread_runtime(["teams", "mcp"]));
        assert!(needs_multi_thread_runtime(["teams", "mcp-server"]));
        assert!(needs_multi_thread_runtime(["teams", "daemon", "run"]));

        for sub in ["status", "stop", "start", "restart"] {
            assert!(
                !needs_multi_thread_runtime(["teams", "daemon", sub]),
                "daemon {sub}"
            );
        }

        for cmd in [
            "chats",
            "teams",
            "channels",
            "read",
            "thread",
            "send",
            "reply",
            "sync",
            "search",
            "whoami",
            "doctor",
            "--help",
            "-h",
            "--version",
            "-V",
        ] {
            assert!(!needs_multi_thread_runtime(["teams", cmd]), "{cmd}");
        }
    }
}
