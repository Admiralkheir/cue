//! App-wide state shared by every window, and the handles the windows reach each other by.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::{Context as _, Result};
use cue_core::providers::Usage;
use cue_core::usage::SessionUsage;
use cue_core::{Config, ModelInfo};
use rune::{AppHandle, OverlayHandle};

use crate::game_editor::GameEditor;
use crate::overlay::Overlay;
use crate::settings::Settings;
use crate::updates::UpdateStatus;

/// How many recently captured windows to offer as new game profiles.
const RECENT_WINDOWS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentWindow {
    pub app: String,
    pub title: String,
}

pub struct AppState {
    /// Scripted snapshots simulate successful edits without touching the user's files.
    snapshot: bool,
    pub config: Config,
    /// `None` when the platform has no config directory; changes then live in memory only.
    config_path: Option<PathBuf>,
    /// A problem loading the config, shown in the settings window.
    pub load_error: Option<String>,
    /// The models each account listed, by account id, for every model picker.
    pub models: HashMap<String, Vec<ModelInfo>>,
    /// Current run's usage metadata, cleared on reset or exit.
    pub usage: SessionUsage,
    /// Separate lock so a local write never blocks the overlay or provider stream.
    pub history: Arc<Mutex<cue_core::history::History>>,
    /// Windows captured during this run, newest first.
    pub recent_windows: Vec<RecentWindow>,
    /// Where the check for a newer release stands.
    pub update: UpdateStatus,
    /// Clicks on the overlay go to the game under it. The overlay sets it; the settings
    /// window shows it.
    pub overlay_click_through: bool,
}

impl AppState {
    pub fn load() -> Self {
        let (config, config_path, load_error) = match Config::default_path() {
            Err(err) => (Config::default(), None, Some(err.to_string())),
            Ok(path) => match Config::load_from(&path) {
                Ok(config) => (config, Some(path), None),
                // Keep the path so fixing the config in settings overwrites the broken file.
                Err(err) => (Config::default(), Some(path), Some(err.to_string())),
            },
        };
        Self {
            snapshot: false,
            config,
            config_path,
            load_error,
            models: HashMap::new(),
            usage: SessionUsage::default(),
            history: Arc::new(Mutex::new(cue_core::history::History::load())),
            recent_windows: Vec::new(),
            update: UpdateStatus::Idle,
            overlay_click_through: true,
        }
    }

    /// Default settings that are never written to disk, for headless snapshots and tests.
    pub fn in_memory() -> Self {
        let mut config = Config::default();
        if std::env::var("CUE_SNAPSHOT_LANGUAGE").as_deref() == Ok("tr") {
            config.language = cue_core::Language::Turkish;
        }
        Self {
            snapshot: false,
            config,
            config_path: None,
            load_error: None,
            models: HashMap::new(),
            usage: SessionUsage::default(),
            history: Arc::new(Mutex::new(cue_core::history::History::in_memory())),
            recent_windows: Vec::new(),
            update: UpdateStatus::Idle,
            overlay_click_through: true,
        }
    }

    pub fn snapshot() -> Self {
        Self {
            snapshot: true,
            ..Self::in_memory()
        }
    }

    pub fn save(&self) -> Result<()> {
        if self.snapshot {
            return Ok(());
        }
        let path = self
            .config_path
            .as_ref()
            .context("there's no config directory")?;
        self.config.save_to(path).map_err(|err| {
            tracing::error!("couldn't save the config: {err}");
            err.into()
        })
    }

    pub fn remember_window(&mut self, app: &str, title: &str) {
        let window = RecentWindow {
            app: app.to_owned(),
            title: title.to_owned(),
        };
        self.recent_windows.retain(|recent| recent != &window);
        self.recent_windows.insert(0, window);
        self.recent_windows.truncate(RECENT_WINDOWS);
    }

    pub fn record_usage(&mut self, account_id: &str, model: &str, usage: &Usage) -> Option<f64> {
        self.usage.record(account_id, model, usage);
        self.config.model_rate(account_id, model).and_then(|rate| {
            rate.estimate(
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.output_tokens,
            )
        })
    }
}

/// The handles of Cue's three surfaces. Each has its own state in Rune, so they talk to each
/// other through these.
struct Handles {
    settings: AppHandle<Settings>,
    overlay: OverlayHandle<Overlay>,
    editor: AppHandle<GameEditor>,
}

/// What every window holds: the shared [`AppState`] and a way to reach the other windows.
#[derive(Clone)]
pub struct Hub {
    state: Arc<Mutex<AppState>>,
    /// Set once in `main`, after every window has been declared and before the app runs.
    handles: Arc<OnceLock<Handles>>,
}

impl Hub {
    pub fn new(state: AppState) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
            handles: Arc::default(),
        }
    }

    pub fn connect(
        &self,
        settings: AppHandle<Settings>,
        overlay: OverlayHandle<Overlay>,
        editor: AppHandle<GameEditor>,
    ) {
        let connected = self.handles.set(Handles {
            settings,
            overlay,
            editor,
        });
        assert!(connected.is_ok(), "the windows are connected once");
    }

    /// The shared state. Hold the guard briefly, and never across a call that locks it again.
    pub fn state(&self) -> MutexGuard<'_, AppState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Only the first successful completion changes the setup milestone. Neither the
    /// question nor the captured window needs to survive a restart.
    pub fn mark_answered(&self) {
        {
            let mut state = self.state();
            if state.config.has_answered {
                return;
            }
            state.config.has_answered = true;
            if state.config_path.is_some() && state.load_error.is_none() {
                // save() logs write failures. Keep the milestone for this session either way.
                let _ = state.save();
            }
        }
        if let Some(handles) = self.handles.get() {
            handles.settings.update(|_, _| {});
        }
    }

    /// Whether the windows can be reached. They can't in a headless snapshot, which draws
    /// one window by itself.
    pub fn is_connected(&self) -> bool {
        self.handles.get().is_some()
    }

    fn handles(&self) -> &Handles {
        self.handles
            .get()
            .expect("the windows are connected before the app runs")
    }

    pub fn settings(&self) -> &AppHandle<Settings> {
        &self.handles().settings
    }

    pub fn overlay(&self) -> &OverlayHandle<Overlay> {
        &self.handles().overlay
    }

    pub fn editor(&self) -> &AppHandle<GameEditor> {
        &self.handles().editor
    }

    /// Redraws every window after a change to the shared state. A window only redraws by
    /// itself for changes to its own state.
    pub fn refresh(&self) {
        let Some(handles) = self.handles.get() else {
            return;
        };
        handles.settings.update(|_, _| {});
        handles.overlay.update(|_, _| {});
        handles.editor.update(|_, _| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_snapshots_simulate_a_successful_save_without_a_path() {
        let state = AppState::snapshot();
        assert!(state.config_path.is_none());
        assert!(state.save().is_ok());
        assert!(AppState::in_memory().save().is_err());
    }

    #[test]
    fn capture_alone_does_not_complete_setup() {
        let hub = Hub::new(AppState::in_memory());
        hub.state().remember_window("game", "menu");
        assert!(!hub.state().config.has_answered);
        hub.mark_answered();
        hub.mark_answered();
        assert!(hub.state().config.has_answered);
    }
}
