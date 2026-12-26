# Contributing to Cue

Thanks for helping out! Issues and pull requests are welcome.

## Ground rules

- **Screen capture only.** Cue must never read game memory, inject code, hook a game's
  renderer or automate input. Changes in that direction will be declined, because they
  put players' accounts at risk with anti-cheat systems.
- **Bring your own key.** Don't add a hosted backend, telemetry or analytics. Keys stay in
  the OS keychain and screenshots only go to the provider the user picked.
- **macOS and Windows** are both first-class. If you can only test one, say so in the PR.

## Building

You need [rustup](https://rustup.rs); it installs the Rust version `rust-toolchain.toml`
pins on the first build.

```sh
cargo run -p cue-app
```

- **macOS:** the Xcode Command Line Tools are enough; Rune ships its Metal shaders
  precompiled. Grant the terminal (or the built app) Screen Recording permission in System
  Settings so Cue can capture windows. `scripts/package-macos.sh` builds `Cue.app`; run
  `scripts/macos-signing-cert.sh` once first, or each rebuilt `Cue.app` loses its Screen
  Recording permission (see `packaging/macos/SIGNING.md`).
- **Windows:** use the MSVC toolchain. Cue captures with Windows Graphics Capture.
- **Linux (experimental):** run `scripts/install-linux-deps.sh` on Debian/Ubuntu first.

Tagging `vX.Y.Z` builds downloadable packages for all three platforms and drafts a
GitHub release with them. For a test build of any branch, start the Package workflow by
hand (Actions > Package > Run workflow); its `cue-macos`, `cue-windows` and `cue-linux`
artifacts hold the packages.

Each rebuilt development binary has a new code signature, so macOS asks for your login
keychain password the first time it reads a stored API key.

## Checks

CI runs these on macOS and Windows; please run them before opening a PR:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Provider clients are tested against a local mock server (`providers/mock.rs`), so the
tests need no API keys or network access.

## Logs

Cue logs to `~/Library/Logs/Cue` (macOS), `%LOCALAPPDATA%\Cue\logs` (Windows) or
`~/.local/state/cue` (Linux), one file per day, kept for a week. `CUE_LOG=debug` turns up
the detail. Never log API keys, screenshots, questions, answers or window titles. The HTTP
client writes API keys at `trace`, so Cue drops those lines whatever `CUE_LOG` says.

## Handy for development

- `CUE_ASK_AFTER=3 cargo run -p cue-app` acts as if the fast hotkey was pressed three
  seconds after launch.
- Debug builds can draw a window to a PNG without opening it, with nothing read from the
  keychain or the network: `target/debug/cue --snap settings.png` for the settings
  (`--scene home` for a configured example, `--scene providers` and so on for its
  other pages), `--window game-editor` for the
  profile editor and `--window overlay-preview` for the overlay with a sample conversation
  (`--list-scenes` names its other states, for `--scene`). `--script taps.json --at 0.3`
  plays clicks and typing first and draws the frame at that time, which is how a
  transition gets looked at halfway. `--tree out.json` writes the element tree instead.
  The flags are Rune's; see "Agent tooling" in its README. Set
  `CUE_SNAPSHOT_LANGUAGE=tr` to render Turkish text in a snapshot. The snapshot uses
  in-memory settings and doesn't open an existing instance. Use `--scene usage`,
  `--scene usage-empty` or `--scene ollama` for the corresponding settings pages.
  Use `--scene evren` for the EVREN setup form or `--scene evren-ready` for
  a sample account with a vision model. Neither scene requires a real key.
  In `--window overlay-preview`, use `--scene refreshed` to inspect a follow-up
  or `--scene voice` for the dictation prompt. Neither uses live capture or audio.
  `--scene history`, `--scene history-search`, `--scene history-reader` and
  `--scene custom` render sample settings. Use `--window overlay-preview --scene favorites`
  to inspect reusable questions. Try `--scene dota` with either `--window game-editor` or
  `--window overlay-preview` to inspect role-aware suggestions and preferences.
  In the overlay preview, `--scene dota-plan` and `--scene dota-compact` show
  a completed three-step answer. Use the `tactics-toggle` and `tactic-0` keys
  in a snapshot script to exercise the role-specific draft without sending.
- On Windows with a Microsoft desktop voice installed, run
  `cargo test -p cue-app windows_can_synthesize_an_answer_into_memory -- --ignored`
  to exercise speech synthesis using an in-memory output stream.
- `cargo run -p cue-core --example capture -- out.jpg 3` captures the frontmost window
  after three seconds, the same way the hotkey does, and saves the JPEG.
- `cargo run -p cue-core --example ask -- --model claude-haiku-5-5 --effort medium --search searxng "question"`
  asks a real model with a key from your config, the way the overlay does, and prints the
  answer, each web search and the usage. Every run is billed to that key.

## Layout

| Crate | Purpose |
| --- | --- |
| `crates/cue-core` | UI-independent core: config, game profiles, capture, provider clients, key storage |
| `crates/cue-app` | The desktop app, built on Rune: overlay, settings, profile editor, hotkeys, tray icon |

## Bumping Rune

Cue builds on [Rune](https://github.com/anomalyco/rune), which has no releases yet: apps pin
a commit of its `dev` branch. Rune also builds against its own patched copies of a few
crates (winit, wgpu-hal and others), and Cargo doesn't apply a dependency's patches to the
workspace that uses it, so the root `Cargo.toml` repeats them under `[patch.crates-io]`.

To move to a newer Rune:

1. Pick a commit of `dev` and put it in every `rev = "…"` in the root `Cargo.toml`: `rune`,
   `rune-kit` and each `[patch.crates-io]` line. They must all name the same commit.
2. Compare the `[patch.crates-io]` list with the one in Rune's root `Cargo.toml` at that
   commit, and add or drop crates to match. Mirror the change in `.github/dependabot.yml`,
   which keeps Dependabot away from these crates.
3. If Rune's `rust-toolchain.toml` moved, change ours and the `toolchain:` lines in
   `.github/workflows` to the same version.
4. `cargo check` must print no "Patch … was not used in the crate graph" warning.
5. Rune's `CHANGELOG.md` lists what can change an app's look or input without a code
   change. Skim it, run the checks above, and look at the snapshots from "Handy for
   development".

## Licensing

Cue is MIT licensed, and by contributing you agree that your contributions are too.
New dependencies must use one of the licenses allowed in `deny.toml`; CI checks this
with `cargo-deny`.
