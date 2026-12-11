//! App-wide state shared by every window, and the handles the windows reach each other by.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::{Context as _, Result};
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
    pub config: Config,
    /// `None` when the platform has no config directory; changes then live in memory only.
    config_path: Option<PathBuf>,
    /// A problem loading the config, shown in the settings window.
    pub load_error: Option<String>,
    /// The models each account listed, by account id, for every model picker.
    pub models: HashMap<String, Vec<ModelInfo>>,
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
            config,
            config_path,
            load_error,
            models: HashMap::new(),
            recent_windows: Vec::new(),
            update: UpdateStatus::Idle,
            overlay_click_through: true,
        }
    }

    /// Default settings that are never written to disk, for headless snapshots and tests.
    pub fn in_memory() -> Self {
        Self {
            config: Config::default(),
            config_path: None,
            load_error: None,
            models: HashMap::new(),
            recent_windows: Vec::new(),
            update: UpdateStatus::Idle,
            overlay_click_through: true,
        }
    }

    pub fn save(&self) -> Result<()> {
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
