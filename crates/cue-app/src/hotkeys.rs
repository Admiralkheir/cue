//! System-wide shortcuts that fire while the game has focus.

use anyhow::{Result, anyhow};
use cue_core::{Hotkeys, Tier};
use rune::{AppHandle, Shortcut, ShortcutError, ShortcutId};

use crate::app_state::Hub;
use crate::i18n::tr;
use crate::settings::Settings;

/// What a shortcut asks the overlay to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Capture the game and ask with this tier.
    Ask(Tier),
    /// Bring back the last conversation without a new capture.
    Show,
}

struct Binding {
    id: ShortcutId,
    shortcut: Shortcut,
    press: Press,
}

/// Owns the registered shortcuts; they stay registered while the app runs.
pub struct HotkeyService {
    hub: Hub,
    active: Vec<Binding>,
}

impl HotkeyService {
    /// Nothing is bound until [`Self::bind`]. Shortcuts can only be registered once the app
    /// is running, from its own thread.
    pub fn new(hub: Hub) -> Self {
        Self {
            hub,
            active: Vec::new(),
        }
    }

    /// Swaps in the shortcuts from `config`, each on its own: one that another app holds
    /// doesn't cost the player the others. Returns the ones that couldn't be registered,
    /// with why.
    pub fn bind(&mut self, config: &Hotkeys) -> Vec<(Press, String)> {
        let app = self.hub.settings().clone();
        for binding in self.active.drain(..) {
            let _ = app.unregister_shortcut(binding.id);
        }
        let mut failed = Vec::new();
        for (press, text) in presses(config) {
            // The show shortcut is optional; leaving it empty turns it off.
            if press == Press::Show && text.trim().is_empty() {
                continue;
            }
            let bound = parse(text).and_then(|shortcut| {
                self.rebind(press, Some(&shortcut))
                    .map_err(|err| anyhow!(describe(&err, &app, &shortcut)))
            });
            if let Err(err) = bound {
                failed.push((press, format!("{err:#}")));
            }
        }
        failed
    }

    /// Gives `press` another shortcut, or none. The new one is registered before the old one
    /// is let go, so a refusal leaves the old one working.
    pub fn rebind(
        &mut self,
        press: Press,
        shortcut: Option<&Shortcut>,
    ) -> Result<(), ShortcutError> {
        let app = self.hub.settings().clone();
        let current = self
            .active
            .iter()
            .position(|binding| binding.press == press);
        if let Some(shortcut) = shortcut {
            if current.is_some_and(|index| &self.active[index].shortcut == shortcut) {
                return Ok(());
            }
            // Cue itself is the other app here, and the system wouldn't say so.
            if self
                .active
                .iter()
                .any(|binding| &binding.shortcut == shortcut)
            {
                return Err(ShortcutError::Conflict);
            }
            let binding = self.register(&app, shortcut.clone(), press)?;
            self.active.push(binding);
        }
        if let Some(index) = current {
            let _ = app.unregister_shortcut(self.active.remove(index).id);
        }
        Ok(())
    }

    fn register(
        &self,
        app: &AppHandle<Settings>,
        shortcut: Shortcut,
        press: Press,
    ) -> Result<Binding, ShortcutError> {
        let hub = self.hub.clone();
        let id = app.register_shortcut(shortcut.clone(), move |_, _| {
            hub.overlay()
                .update(move |overlay, tx| overlay.press(press, tx));
        })?;
        Ok(Binding {
            id,
            shortcut,
            press,
        })
    }
}

/// Each thing a shortcut can do, with the shortcut `config` gives it.
pub fn presses(config: &Hotkeys) -> [(Press, &str); 3] {
    [
        (Press::Ask(Tier::Fast), &config.ask),
        (Press::Ask(Tier::Deep), &config.ask_deep),
        (Press::Show, &config.show),
    ]
}

fn describe(err: &ShortcutError, app: &AppHandle<Settings>, shortcut: &Shortcut) -> String {
    let shown = chord(shortcut);
    match err {
        ShortcutError::Conflict => match app.shortcut_owner(shortcut) {
            Some(owner) => format!(
                "{shown} {} {owner}",
                tr("is in use by", "kısayolunu kullanan uygulama:")
            ),
            None => format!("{shown} {}", tr("is already in use", "zaten kullanımda")),
        },
        err => format!(
            "{shown} {}: {err}",
            tr("couldn't be registered", "kaydedilemedi")
        ),
    }
}

/// Reads a shortcut as Cue's config writes it: Rune's own spelling (`ctrl+shift+space`), or
/// the `CmdOrCtrl+Shift+Space` of configs written before Cue recorded shortcuts.
pub fn parse(text: &str) -> Result<Shortcut> {
    let translated = text
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            // Rune calls the platform's main modifier `mod`.
            "cmdorctrl" | "commandorcontrol" | "cmdorcontrol" | "commandorctrl" => "mod".to_owned(),
            _ => part.trim().to_owned(),
        })
        .collect::<Vec<_>>()
        .join("+");
    let shortcut: Shortcut = translated.parse().map_err(|_| {
        anyhow!(
            "{text:?} {}",
            tr("isn't a valid shortcut", "geçerli bir kısayol değil")
        )
    })?;
    // A bare Space or Shift+A would take that key away from typing in every app.
    shortcut.require_modifier().map_err(|_| {
        anyhow!(
            "{text:?} {}",
            tr(
                "needs Ctrl, Alt or Cmd, or to be an F key",
                "için Ctrl, Alt, Cmd veya bir işlev tuşu gerekli"
            )
        )
    })?;
    Ok(shortcut)
}

/// The keys of a shortcut from the config, as their keycaps read on this platform: `⇧`, `⌘`
/// and `Space` on macOS; `Ctrl`, `Shift` and `Space` elsewhere. Empty for no shortcut.
pub fn keycaps(text: &str) -> Vec<String> {
    match parse(text) {
        Ok(shortcut) => shortcut.keycaps(),
        // Shown as written, so a broken config still says what it holds.
        Err(_) => text
            .split('+')
            .map(|part| part.trim().to_owned())
            .filter(|part| !part.is_empty())
            .collect(),
    }
}

/// A shortcut in a sentence: `⇧⌘Space` on macOS, `Ctrl+Shift+Space` elsewhere.
pub fn pretty(text: &str) -> String {
    keycaps(text).join(SEPARATOR)
}

fn chord(shortcut: &Shortcut) -> String {
    shortcut.keycaps().join(SEPARATOR)
}

const SEPARATOR: &str = if cfg!(target_os = "macos") { "" } else { "+" };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_prints_for_the_platform() {
        let shown = pretty("CmdOrCtrl+Shift+Space");
        if cfg!(target_os = "macos") {
            assert_eq!(shown, "⇧⌘Space");
            assert_eq!(pretty("CmdOrCtrl+Shift+Enter"), "⇧⌘↩");
        } else {
            assert_eq!(shown, "Ctrl+Shift+Space");
        }
        // What a recorded shortcut is saved as reads the same.
        let saved = parse("CmdOrCtrl+Shift+Space").unwrap().to_string();
        assert_eq!(pretty(&saved), shown);
        assert_eq!(pretty(""), "");
    }

    #[test]
    fn a_broken_shortcut_is_shown_as_written() {
        assert_eq!(keycaps("Shift + Nope"), ["Shift", "Nope"]);
        assert!(keycaps("").is_empty());
    }

    #[test]
    fn the_default_shortcuts_parse() {
        let defaults = Hotkeys::default();
        for text in [&defaults.ask, &defaults.ask_deep, &defaults.show] {
            parse(text).unwrap_or_else(|err| panic!("{text}: {err:#}"));
        }
        // Rune writes a shortcut back with its modifiers in a fixed order.
        let expected = if cfg!(target_os = "macos") {
            "shift+super+space"
        } else {
            "ctrl+shift+space"
        };
        assert_eq!(
            parse("CmdOrCtrl+Shift+Space").unwrap().to_string(),
            expected
        );
    }

    #[test]
    fn shortcuts_that_would_block_typing_are_refused() {
        assert!(parse("Space").is_err());
        assert!(parse("Shift+A").is_err());
        assert!(parse("F8").is_ok());
        assert!(parse("not a key").is_err());
    }
}
