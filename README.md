# <img src="assets/icon.png" alt="" width="40" align="top"> Cue

[![CI](https://github.com/Admiralkheir/cue/actions/workflows/ci.yml/badge.svg)](https://github.com/Admiralkheir/cue/actions/workflows/ci.yml)

An open-source, AI-powered game assistant. Press a hotkey while you play, Cue grabs the
game window, and you ask your question: "how do I solve this puzzle?", "what's the best
way to deal with this boss?". The answer streams into a translucent overlay on top of
the game.

## Using Cue in a game

1. Choose English or Türkçe in the settings sidebar. Under **Models & answers**,
   choose a separate answer language or leave it on Auto.
2. Connect your provider, check the models on Home, and bring your game to the front.
   Press **Ctrl+Shift+Space** for a quick answer or **Ctrl+Shift+Enter** for a detailed
   answer. On macOS use Command instead of Ctrl.
3. Before asking, use **Select area** to preview the full window, its center strip,
   or one half. The selection stays in effect until you change it or start a new
   conversation. Cropping changes the image only.
   Cue still includes game and window names and any profile notes in the request.
4. Choose a suggestion to edit it or type a question, check the model, then press
   **Enter** to send. Picking a suggestion alone never contacts the provider.
5. Use **Refresh** to replace the image from the same game window. The draft,
   text history and selected area stay in place. Only the latest image goes with
   the next question. Check the thumbnail before sending. If the window has
   changed or capture fails, Cue keeps the previous image and shows a warning.
6. Return focus to the game to keep a compact, click-through answer on screen.
   **Ctrl+Shift+Backspace** reopens the conversation, and **Esc** hides the panel.
   You can turn compact mode off under **Overlay**.

Click the game name in the capture row to expand the thumbnail, check the
resolution, open profile notes or see token counts and timing after a successful
response. The wait indicator counts seconds until the first visible text.
Both first-text and total times start when you send the question, after capture.
Click again to collapse. Capture warnings and errors stay visible either way.
When you return to the game, the compact panel puts the resume shortcut in
the header. Reopen the conversation to read truncated lines in full.

For tactical decisions, Cue asks for a brief **Now**, **Next** and optional
**Risk** plan in English or Turkish. The panel highlights these steps and short
lists after streaming finishes. Responses with additional commentary,
links on separate lines or other formats retain their normal Markdown layout.

### Help level

Choose how much answers give away. **Hint** gives a small clue, **Guide** points
the way with a first step, and **Full**, the default, tells you what to do. Set it
under **Models**, override it in a game profile, or select **Help** above the
question box to change it for the current conversation. The new level applies from
your next question. Questions about facts on the screen get a direct answer at
every level. Short plans and highlighted steps appear only with **Full**.
This is an instruction to the model, so an answer can still give away too much.

### Fallback model

Under **Models & answers**, you can choose a **Fallback** for when the picked
model fails, for example because of an outage, a used-up quota or a missing key.
It's off until you choose one, because Cue then sends the screenshot and
conversation to that model's provider too. Cue switches only while no text has
arrived, never after you press stop or the model declines to answer. A line under
the answer says which model gave it, and the capture details show the reason. A
provider that doesn't respond at all can take up to two minutes to fail.

### Dota 2 tactics

Choose **Tactics** before asking or after any answer. Pick a topic to add a
question to your draft. The first topic follows your preferred role (farm,
rotation, pressure, roaming or wards), with positioning as the default. The
others cover lanes, items, fights, map routes, objectives and match results.
On the post-match scoreboard, **Results** asks for the winner, score, duration and
one suggestion based on a visible stat. For an individual card, specify the team
and count from the left within that team. Review the text and the screenshot before
sending. Use **Refresh** when the match has moved on.
The model sees the captured view and your conversation. It has no live feed of
enemy locations, timers or game events. Check its advice against the current match.

### Game profiles

Under **Games**, choose a recently captured window to create a profile. Give it
up to three reusable questions and optionally override its theme, opacity, text
size and models. In Dota 2 profiles, you can set a preferred role, hero and play
style. These details are included in the game's prompt. Leave the three question
fields blank to get suggestions that follow your role and the display language.
Questions you explicitly save as templates and notes are part of your local
settings. Setup remembers only whether you received a successful answer.

## Saved chats

After an answer, select **Save** in the overlay to keep a copy on this device.
**Update save** adds later exchanges to that copy only when you choose to.
Open **Saved chats** to search by game, question or answer. Search runs on this
device and accepts Turkish words with or without diacritics. Open a result to
read from the first matching exchange. **Show earlier questions** reveals the
preceding messages. Returning to the list keeps your search and filter.

Select a star to add a chat to **Favorites**. When you open a new overlay for
the same game label, choose **Favorites** to see the opening questions from
starred chats. The panel groups identical questions and shows three per page.
Choosing one fills the editable draft. No saved answers or previous images are
included. Review the draft and current capture before pressing **Enter**.

Choose **Delete chat** and confirm to remove a conversation from the library.
Deleting a saved copy leaves any open conversation in the overlay intact.

The library stores plain, unencrypted JSON in the user's local Cue data directory
under `saved-chats`. Each file contains the game label, question and answer text,
an identifier, the save time and an optional favorite flag. Screenshots, window titles and system prompts are
excluded. Text you or the model mention can still include private details. The
library holds up to 100 chats, each up to 64 exchanges and 256 KiB. When full it
asks you to remove a chat before saving a new one.

## Appearance and performance

Under **Overlay**, preview the theme, accent, panel width, corners, opacity and
text size. Accent, width and corner choices apply across games. **Performance
mode** limits the long edge of new and refreshed frames to 1280 pixels instead
of 1920. It also groups rapid text updates and removes the panel shadow. Turn
it off and refresh the image if the model struggles with small text.

## Voice questions and answers on Windows

Choose **Listen** on a completed response to read it aloud with the default
Microsoft desktop voice. Playback continues when you return to the game.
Use **Stop** or hide the panel with **Esc** to end playback. Beginning dictation
or submitting another question also stops speech.

Select the microphone in the question box, then **Start listening**. Speak one
phrase in the language of the installed Microsoft desktop speech recognizer.
Cue listens for up to 20 seconds. Cancel, hide the panel or switch away to stop.
The transcription is appended to the editable draft. Review it and press Enter
to send. Cue does not save audio or send it to the model.

The Windows speech language is independent of Cue's interface and answer languages.
For other languages including Turkish, you can also focus the question box and
start [Windows voice typing](https://support.microsoft.com/tr-tr/accessibility/windows/use-voice-typing-to-talk-instead-of-type-on-your-pc)
yourself with **Win+H**. This separate Windows feature uses Microsoft's online service.

## EVREN (SSYZ)

1. In the [EVREN portal](https://evren.ssyz.org.tr/llm/models), check your
   account's LLM terms and obtain an LLM inference key.
2. Under **Providers**, choose **EVREN (SSYZ)** and select **Add key** after
   pasting the key. Cue stores it in your system keychain. Use **Refresh**
   after resolving a permissions issue or changing model access.
3. Select **Pick models** and choose an EVREN entry for both **Fast** and
   **Detailed** if you want to switch both shortcuts. Check game profile
   overrides too. Adding a key preserves existing model selections.

Cue uses the [EVREN API](https://evren-llmapi.ssyz.org.tr/openapi.json) at
`https://evren-llmapi.ssyz.org.tr/v1`. It checks the key's model list before
sending an image and only accepts image-capable chat models. An empty list can
mean the key only has access to text or non-chat models. The model list request
does not include a screenshot. Answers use streaming Chat Completions with
the model's default output budget and reasoning settings. SearXNG is available
only for models advertising tool support. Cue does not enable EVREN-hosted tools.

## Local vision models

Start Ollama on this computer with a vision model installed. Under **Providers**,
choose **Ollama (local)** and connect. If it's the only vision model installed, Cue
selects it for shortcuts that don't have a model yet. Otherwise choose one under
**Models & answers**. Check game-specific model overrides too. Cue uses the
local service at `http://127.0.0.1:11434` without an API key, lists models
reporting vision support, and checks the selected model again before each request.
Cue excludes cloud tags and models reported as remote. The Ollama client
does not call web search. If you install a model later, refresh the provider.
Cue asks Ollama for a 16k context so the screenshot stays in the conversation, which
takes more memory than Ollama's 4k default. A model with a smaller limit keeps its own.

## Usage and estimates

**Usage** shows counts reported by providers during the current app session,
grouped by account and model. Reset clears the counters. Quitting discards them.
Enter the model's input and output prices in USD per million tokens to see an
estimate on answers and recalculate the session at the current rates. Follow-ups
reread most of the conversation from the provider's prompt cache at a lower price,
so add the cached input price too, or Cue counts that input at the full rate. Saved
rates live in local settings. Missing reports, interrupted requests, cache writes,
search charges and other fees can make the estimate differ from a bill.

## Principles

- **Screen capture only.** Cue never reads game memory, injects code or automates input,
  so it stays clear of anti-cheat systems. It sees exactly what you see.
- **Choose a provider.** Use a local vision model via Ollama or add keys for
  Anthropic, OpenAI, EVREN (SSYZ), Google Gemini, OpenCode Zen or OpenCode Go.
- **Two tiers.** A *fast* model for quick in-game questions and a *deep* model for
  strategy, each with its own hotkey and its own thinking effort.
- **Optional web search.** Off by default. Turn on your provider's own search (billed per
  search) or point Cue at a SearXNG instance you run yourself, for free.
- **You decide what leaves your machine.** Cue captures when you ask for a new
  screenshot with a hotkey or the Refresh button.
  Keys are stored in the OS keychain. No telemetry.

## Features

- Translucent, always-on-top, click-through overlay (borderless/windowed games)
- Global hotkeys for the fast and deep tiers
- Capture of the game window only
- Streaming answers with follow-up questions on the same capture
- Game detection from the active window, plus per-game profiles (notes and models)
- Providers: Anthropic, OpenAI, EVREN (SSYZ), Google Gemini, OpenCode Zen and OpenCode Go
- Thinking effort per tier, and web search through the provider or SearXNG
- Local vision models through Ollama
- Refresh the image within a conversation and keep the selected area
- Voice questions with Windows desktop speech recognition
- Session usage and optional model-specific token cost estimates

Windows and macOS are both first-class targets; so far Cue has been run on macOS and
built and tested in CI on Windows. Linux builds are experimental and haven't been run
since Cue moved to Rune: the overlay needs X11 or a Wayland compositor with layer-shell
(so not GNOME), and on Wayland the hotkeys go through the desktop's global shortcuts portal.

## Download

Get the latest build from [Releases](https://github.com/Admiralkheir/cue/releases):
a universal `Cue.app` for macOS 13+, a zip with `cue.exe` for Windows 10/11, and a
tarball for Linux (x86_64, experimental). `Cue.app` is signed with Cue's own certificate
but not notarized by Apple, and the Windows build isn't signed, so both systems ask
before the first launch; the release notes say how to get past that.

## Building

Cue is written in Rust on top of [Rune](https://github.com/anomalyco/rune), a GPU-rendered
UI framework, and its `rune-kit` components. Rune has no releases yet, so `Cargo.toml` pins
one commit of it and `rust-toolchain.toml` pins the Rust version it builds with; rustup
installs that version on the first build.

```sh
cargo run -p cue-app
```

On macOS the Xcode Command Line Tools are enough, since Rune ships its Metal shaders
precompiled. On Linux, `scripts/install-linux-deps.sh` installs the system libraries
(Debian/Ubuntu). `scripts/package-macos.sh` builds the universal `Cue.app` locally.

When something goes wrong, Cue writes logs to `~/Library/Logs/Cue` (macOS),
`%LOCALAPPDATA%\Cue\logs` (Windows) or `~/.local/state/cue` (Linux); Settings →
About opens the folder.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for the ground rules, the checks CI runs and some
development shortcuts.

## License

[MIT](LICENSE). Cue builds on many open-source crates; their licenses are collected with
[cargo-about](https://github.com/EmbarkStudios/cargo-about) (`cargo about generate
about.hbs --output-file THIRD_PARTY_LICENSES.html`), and every release package includes
the result.
