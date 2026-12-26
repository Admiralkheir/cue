use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::games::{GameProfile, find_profile};
use crate::provider::{Effort, ModelRef, ProviderAccount};
use crate::recommend::Tier;
use crate::search::DEFAULT_SEARXNG_URL;
use crate::usage::ModelRate;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not determine a config directory for this platform")]
    NoConfigDir,
    #[error("could not read or write {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("invalid config file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("could not serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Global shortcuts, written in the `CmdOrCtrl+Shift+Space` style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    /// Capture the game and ask with the fast model.
    pub ask: String,
    /// Capture the game and ask with the deep model.
    pub ask_deep: String,
    /// Bring back the last conversation without a new capture. Empty turns it off.
    pub show: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            ask: "CmdOrCtrl+Shift+Space".into(),
            ask_deep: "CmdOrCtrl+Shift+Enter".into(),
            show: "CmdOrCtrl+Shift+Backspace".into(),
        }
    }
}

/// Where the overlay sits, in screen points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OverlayPosition {
    pub x: f32,
    pub y: f32,
}

/// How large the overlay and everything in it is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    Small,
    #[default]
    Normal,
    Large,
    ExtraLarge,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [
        TextSize::Small,
        TextSize::Normal,
        TextSize::Large,
        TextSize::ExtraLarge,
    ];

    /// What the overlay's own sizes are multiplied by.
    pub fn scale(self) -> f32 {
        match self {
            TextSize::Small => 0.9,
            TextSize::Normal => 1.0,
            TextSize::Large => 1.15,
            TextSize::ExtraLarge => 1.3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextSize::Small => "Small",
            TextSize::Normal => "Normal",
            TextSize::Large => "Large",
            TextSize::ExtraLarge => "Extra large",
        }
    }
}

/// How the overlay looks and where it sits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    /// Collapse the answer when keyboard focus goes back to the game.
    pub compact: bool,
    /// One of the app's built-in themes; unknown names fall back to the default.
    pub theme: String,
    /// The panel's background opacity, from [`Self::MIN_OPACITY`] to 1.
    pub opacity: f32,
    /// Scales the panel along with its text.
    pub text_size: TextSize,
    /// `None` puts it in the top-right corner of the primary display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<OverlayPosition>,
}

impl OverlaySettings {
    /// Below this the panel stops being readable over a busy game.
    pub const MIN_OPACITY: f32 = 0.3;

    pub fn opacity(&self) -> f32 {
        if self.opacity.is_finite() {
            self.opacity.clamp(Self::MIN_OPACITY, 1.0)
        } else {
            Self::default().opacity
        }
    }
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            compact: true,
            theme: "midnight".into(),
            opacity: 0.8,
            text_size: TextSize::Normal,
            position: None,
        }
    }
}

/// What Cue does about new releases when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Ask GitHub for a newer release and say so in the settings window.
    pub check_on_startup: bool,
    /// Install a newer release right away and restart into it. Implies checking.
    pub install_automatically: bool,
}

impl UpdateSettings {
    pub fn checks_on_startup(&self) -> bool {
        self.check_on_startup || self.install_automatically
    }
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            install_automatically: false,
        }
    }
}

/// Where the model's web searches go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchMode {
    /// The model answers from what it knows.
    #[default]
    Off,
    /// The provider's own search, which it bills per search.
    Provider,
    /// A SearXNG instance the user runs, free.
    Searxng,
}

/// The application's display language. Old installations keep the English interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    Turkish,
}

/// Independent of the interface language so game terminology can stay familiar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerLanguage {
    #[default]
    Auto,
    English,
    Turkish,
}

/// How much of a solution an answer gives away.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintLevel {
    /// A small clue to think about.
    Hint,
    /// The direction and the first step.
    Guide,
    #[default]
    Full,
}

impl HintLevel {
    pub const ALL: [Self; 3] = [Self::Hint, Self::Guide, Self::Full];

    /// The next level up, starting over after the full solution.
    pub fn next(self) -> Self {
        match self {
            Self::Hint => Self::Guide,
            Self::Guide => Self::Full,
            Self::Full => Self::Hint,
        }
    }
}

/// How the models answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnswerSettings {
    pub language: AnswerLanguage,
    pub hint_level: HintLevel,
    pub fast_effort: Effort,
    pub deep_effort: Effort,
    pub web_search: WebSearchMode,
    /// Used when `web_search` is `searxng`.
    pub searxng_url: String,
}

impl AnswerSettings {
    pub fn effort(&self, tier: Tier) -> Effort {
        match tier {
            Tier::Fast => self.fast_effort,
            Tier::Deep => self.deep_effort,
        }
    }
}

impl Default for AnswerSettings {
    fn default() -> Self {
        Self {
            language: AnswerLanguage::Auto,
            hint_level: HintLevel::default(),
            // Quick in-game questions don't need much thinking, and less thinking is faster.
            fast_effort: Effort::Low,
            deep_effort: Effort::Default,
            web_search: WebSearchMode::Off,
            searxng_url: DEFAULT_SEARXNG_URL.into(),
        }
    }
}

/// Panel preferences shared by all game profiles.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelOptions {
    /// Empty uses the accent of the active theme.
    pub accent: String,
    pub wide: bool,
    pub square_corners: bool,
    pub performance: bool,
}

/// Settings and preferences. Keys and explicitly saved chats are stored separately.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: Language,
    /// A successful first answer completes setup. No conversation data is stored.
    pub has_answered: bool,
    pub accounts: Vec<ProviderAccount>,
    pub fast_model: Option<ModelRef>,
    pub deep_model: Option<ModelRef>,
    /// Asked when the picked model fails before it says anything. Off until the user picks
    /// one, because the screenshot then goes to this model's provider as well.
    pub fallback_model: Option<ModelRef>,
    pub hotkeys: Hotkeys,
    pub answers: AnswerSettings,
    pub overlay: OverlaySettings,
    pub panel: PanelOptions,
    pub games: Vec<GameProfile>,
    pub updates: UpdateSettings,
    /// Rates the user entered, in USD per million tokens. Usage itself stays in memory.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub model_rates: Vec<ModelRate>,
}

impl Config {
    /// Default location, e.g. `~/Library/Application Support/io.github.Admiralkheir.Cue/config.toml`.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        ProjectDirs::from("io.github", "Admiralkheir", "Cue")
            .map(|dirs| dirs.config_dir().join("config.toml"))
            .ok_or(ConfigError::NoConfigDir)
    }

    /// Where Cue writes its logs: `~/Library/Logs/Cue` on macOS, `%LOCALAPPDATA%\Cue\logs`
    /// on Windows and `~/.local/state/cue` (`$XDG_STATE_HOME/cue`) on Linux.
    pub fn log_dir() -> Option<PathBuf> {
        let base = directories::BaseDirs::new()?;
        Some(if cfg!(target_os = "macos") {
            base.home_dir().join("Library").join("Logs").join("Cue")
        } else if cfg!(windows) {
            base.data_local_dir().join("Cue").join("logs")
        } else {
            base.state_dir()
                .unwrap_or(base.data_local_dir())
                .join("cue")
        })
    }

    /// Loads the config, or returns the default when the file doesn't exist yet.
    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.into(),
                    source,
                });
            }
        };
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.into(),
            source,
        })
    }

    /// Writes through a temporary file so a crash never leaves a half-written config.
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let io_err = |source| ConfigError::Io {
            path: path.into(),
            source,
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(self)?).map_err(io_err)?;
        fs::rename(&tmp, path).map_err(io_err)
    }

    pub fn model_for(&self, tier: Tier) -> Option<&ModelRef> {
        match tier {
            Tier::Fast => self.fast_model.as_ref(),
            Tier::Deep => self.deep_model.as_ref(),
        }
    }

    pub fn account(&self, id: &str) -> Option<&ProviderAccount> {
        self.accounts.iter().find(|account| account.id == id)
    }

    pub fn model_rate(&self, account_id: &str, model: &str) -> Option<&ModelRate> {
        self.model_rates
            .iter()
            .find(|rate| rate.matches(account_id, model))
    }

    /// The profile for a captured window, if the player made one.
    pub fn game_for(&self, app_name: &str, title: &str) -> Option<&GameProfile> {
        find_profile(&self.games, app_name, title)
    }

    pub fn game(&self, id: &str) -> Option<&GameProfile> {
        self.games.iter().find(|game| game.id == id)
    }

    pub fn game_mut(&mut self, id: &str) -> Option<&mut GameProfile> {
        self.games.iter_mut().find(|game| game.id == id)
    }

    /// The model to ask: the game's own pick if it has one, the global one otherwise.
    pub fn model_for_game<'a>(
        &'a self,
        tier: Tier,
        game: Option<&'a GameProfile>,
    ) -> Option<&'a ModelRef> {
        game.and_then(|game| game.model_for(tier))
            .or_else(|| self.model_for(tier))
    }

    /// The model to try after `failed`, unless that's the same one.
    pub fn fallback_for(&self, failed: &ModelRef) -> Option<&ModelRef> {
        self.fallback_model
            .as_ref()
            .filter(|model| *model != failed)
    }

    /// Drops every reference to an account that's being removed.
    pub fn forget_account(&mut self, account_id: &str) {
        self.accounts.retain(|account| account.id != account_id);
        self.model_rates
            .retain(|rate| rate.model.account_id != account_id);
        let slots = [
            &mut self.fast_model,
            &mut self.deep_model,
            &mut self.fallback_model,
        ]
        .into_iter()
        .chain(
            self.games
                .iter_mut()
                .flat_map(|game| [&mut game.fast_model, &mut game.deep_model]),
        );
        for slot in slots {
            if slot
                .as_ref()
                .is_some_and(|model| model.account_id == account_id)
            {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::GameProfile;
    use crate::provider::ProviderKind;

    #[test]
    fn missing_file_gives_default() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(&dir.path().join("config.toml")).unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let config = Config {
            language: Language::Turkish,
            has_answered: true,
            accounts: vec![
                ProviderAccount {
                    id: "a".into(),
                    kind: ProviderKind::Anthropic,
                    label: None,
                    base_url: None,
                },
                ProviderAccount {
                    id: "o".into(),
                    kind: ProviderKind::OpenAi,
                    label: Some("Work".into()),
                    base_url: None,
                },
            ],
            fast_model: Some(ModelRef {
                account_id: "a".into(),
                model: "claude-haiku-5-5".into(),
            }),
            deep_model: Some(ModelRef {
                account_id: "a".into(),
                model: "claude-sonnet-5-5".into(),
            }),
            fallback_model: Some(ModelRef {
                account_id: "o".into(),
                model: "gpt-6-sol".into(),
            }),
            hotkeys: Hotkeys::default(),
            answers: AnswerSettings {
                language: AnswerLanguage::English,
                hint_level: HintLevel::Guide,
                fast_effort: Effort::Medium,
                deep_effort: Effort::High,
                web_search: WebSearchMode::Searxng,
                searxng_url: "http://127.0.0.1:8888".into(),
            },
            overlay: OverlaySettings {
                compact: false,
                theme: "ocean".into(),
                opacity: 0.65,
                text_size: TextSize::Large,
                position: Some(OverlayPosition { x: 40.0, y: 60.5 }),
            },
            games: vec![GameProfile {
                notes: "Playing a ranged build.\nNo spoilers.".into(),
                deep_model: Some(ModelRef {
                    account_id: "o".into(),
                    model: "gpt-6-sol".into(),
                }),
                ..GameProfile::for_window("Hades II", "Hades II")
            }],
            updates: UpdateSettings {
                check_on_startup: false,
                install_automatically: true,
            },
            model_rates: vec![ModelRate {
                model: ModelRef {
                    account_id: "a".into(),
                    model: "claude-haiku-5-5".into(),
                },
                input_usd_per_million: 0.5,
                cached_input_usd_per_million: Some(0.05),
                output_usd_per_million: 2.0,
            }],
            panel: PanelOptions {
                accent: "mint".into(),
                wide: true,
                performance: true,
                square_corners: true,
            },
        };

        config.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path).unwrap(), config);
        assert_eq!(
            config.model_for(Tier::Deep).unwrap().model,
            "claude-sonnet-5-5"
        );
        assert_eq!(config.account("o").unwrap().display_name(), "Work");

        let game = config.game_for("Hades II", "Hades II");
        assert_eq!(
            config.model_for_game(Tier::Deep, game).unwrap().model,
            "gpt-6-sol"
        );
        assert_eq!(
            config.model_for_game(Tier::Fast, game).unwrap().model,
            "claude-haiku-5-5"
        );
    }

    #[test]
    fn forgetting_an_account_clears_every_pick_that_used_it() {
        let pick = |account: &str| {
            Some(ModelRef {
                account_id: account.into(),
                model: "m".into(),
            })
        };
        let mut config = Config {
            fast_model: pick("gone"),
            deep_model: pick("kept"),
            fallback_model: pick("gone"),
            games: vec![GameProfile {
                fast_model: pick("gone"),
                deep_model: pick("kept"),
                ..GameProfile::for_window("Game", "")
            }],
            ..Config::default()
        };

        config.forget_account("gone");
        assert_eq!(config.fast_model, None);
        assert_eq!(config.deep_model, pick("kept"));
        assert_eq!(config.fallback_model, None);
        assert_eq!(config.games[0].fast_model, None);
        assert_eq!(config.games[0].deep_model, pick("kept"));
    }

    #[test]
    fn old_settings_preserve_language_and_overlay_preferences() {
        let config: Config = toml::from_str(
            "[answers]\nfast_effort = \"low\"\n[overlay]\nopacity = 0.65\ntheme = \"forest\"",
        )
        .unwrap();
        assert_eq!(config.language, Language::English);
        assert_eq!(config.answers.language, AnswerLanguage::Auto);
        assert_eq!(config.answers.hint_level, HintLevel::Full);
        assert!(!config.has_answered);
        assert!(config.model_rates.is_empty());
        assert_eq!(config.fallback_model, None);
        assert!(config.overlay.compact);
        assert_eq!(config.overlay.theme, "forest");
        assert_eq!(config.overlay.opacity(), 0.65);
    }

    #[test]
    fn older_configs_keep_low_effort_for_fast_answers() {
        let config: Config = toml::from_str("[hotkeys]\nask = \"F9\"\n").unwrap();
        assert_eq!(config.answers, AnswerSettings::default());
        assert_eq!(config.answers.effort(Tier::Fast), Effort::Low);
        assert_eq!(config.answers.effort(Tier::Deep), Effort::Default);
        assert_eq!(config.answers.web_search, WebSearchMode::Off);
    }

    #[test]
    fn clamps_overlay_opacity() {
        let overlay = |opacity| OverlaySettings {
            opacity,
            ..OverlaySettings::default()
        };
        assert_eq!(overlay(0.05).opacity(), OverlaySettings::MIN_OPACITY);
        assert_eq!(overlay(3.0).opacity(), 1.0);
        assert_eq!(overlay(f32::NAN).opacity(), 0.8);
        assert_eq!(overlay(0.5).opacity(), 0.5);
    }

    #[test]
    fn older_configs_get_the_normal_text_size() {
        let config: Config = toml::from_str("[overlay]\ntheme = \"ocean\"\n").unwrap();
        assert_eq!(config.overlay.text_size, TextSize::Normal);
        assert_eq!(config.overlay.text_size.scale(), 1.0);

        let config: Config = toml::from_str("[overlay]\ntext_size = \"extra_large\"\n").unwrap();
        assert_eq!(config.overlay.text_size, TextSize::ExtraLarge);
    }

    #[test]
    fn text_sizes_grow_in_order() {
        let scales = TextSize::ALL.map(TextSize::scale);
        assert!(scales.is_sorted_by(|a, b| a < b), "{scales:?}");
    }

    #[test]
    fn rejects_unknown_provider() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[[accounts]]\nid = \"x\"\nkind = \"nope\"\n").unwrap();
        assert!(matches!(
            Config::load_from(&path),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn older_configs_get_the_show_shortcut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[hotkeys]\nask = \"Alt+Q\"\nask_deep = \"Alt+W\"\n").unwrap();
        let hotkeys = Config::load_from(&path).unwrap().hotkeys;
        assert_eq!(hotkeys.ask, "Alt+Q");
        assert_eq!(hotkeys.show, Hotkeys::default().show);
    }
}
