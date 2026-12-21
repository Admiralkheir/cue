# Repository Guidelines

## Project Structure

Cue is a Rust 2024 workspace with two crates. Keep UI-independent logic in
`crates/cue-core/src/`, including screen capture, profiles, configuration, provider
clients, and key storage. Put Rune windows, overlay behavior, hotkeys, and tray
integration in `crates/cue-app/src/`.

App icons live in `assets/`. Platform metadata lives in `packaging/`, and setup
and packaging scripts live in `scripts/`.

## Build and Development

Use rustup to install the toolchain pinned in `rust-toolchain.toml`. Use MSVC on
Windows. On macOS, install Xcode Command Line Tools and grant Screen Recording
permission to the terminal or app. Linux support is experimental. On Debian or
Ubuntu, run `scripts/install-linux-deps.sh` first.

Run these commands from the repository root.

- `cargo build --workspace` builds both crates.
- `cargo run -p cue-app` launches the desktop app.
- `cargo run -p cue-app -- --snap settings.png` renders the settings window without
  accessing the keychain or network.

## Coding Style and CI Checks

Use four spaces per indentation level, `snake_case` for modules and functions,
`UpperCamelCase` for types, and `SCREAMING_SNAKE_CASE` for constants. Apply
rustfmt with `cargo fmt --all`. Before opening a PR, check formatting, treat
Clippy warnings as errors, and run the workspace tests.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Testing

Place Rust `#[test]` functions beside the implementation in a `#[cfg(test)]`
`mod tests` block. Name tests after observable behavior, such as
`lists_models_with_vision_support`. Run that test with
`cargo test -p cue-core lists_models_with_vision_support`. Use
`crates/cue-core/src/providers/mock.rs` for provider tests so they need no API
keys or external services. CI has no minimum coverage percentage.

## Capture and Privacy

Use screen capture only. Never read game memory, inject code, hook renderers,
or automate input. Keep keys in the OS keychain and send screenshots only to
the selected provider. Never log keys, screenshots, questions, answers, or
window titles. Do not add telemetry, analytics, or a hosted backend.

## Commits and Pull Requests

Write short, imperative commit subjects, such as “Add a text size setting for
the overlay”. Follow the [PR template](.github/pull_request_template.md).
Explain what changed and why, link any related issue, mark tested platforms,
and confirm the checks and capture restrictions. For bug fixes, attach the
relevant log. See [CONTRIBUTING.md](CONTRIBUTING.md) for log locations and
Rune upgrade instructions.

## Agent Instructions

If the codebase-memory MCP server is installed, start code discovery with its
`search_graph` tool, check all evidence paths with `check_index_coverage`, and
read any flagged source ranges directly. Otherwise, search and read the source
as usual.
