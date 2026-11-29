# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/teams`.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --no-default-features --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
cargo nextest run --all-targets
cargo test --doc
node scripts/sync-version.mjs --check
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml`. Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Dependencies**: keep `Cargo.toml` lean; unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`. Verified by `.github/workflows/workflow-security.yml`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`) so `git-cliff` (`cliff.toml`) generates accurate changelogs.
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
