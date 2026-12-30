//! The settings window: provider accounts, models, game profiles, the overlay, shortcuts,
//! session usage and updates.

mod history;
mod usage;

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cue_core::providers;
use cue_core::search::SearxNg;
use cue_core::update::{self, Release};
use cue_core::{
    AnswerLanguage, Config, Effort, HintLevel, Hotkeys, Language, ModelInfo, OverlaySettings,
    ProviderAccount, ProviderKind, TextSize, Tier, UpdateSettings, WebSearchMode, recommend,
    secrets,
};
use rune::{
    Anim, AppSpec, Color, Cursor, Cx, El, Icon, ScrollSpec, Shortcut, ShortcutError, TextEdit,
    Transition, Tx, col, el, icon, row, text, tok,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, IconButton, Kit, SegmentedControl, Select,
    SelectAppearance, SelectOption, SelectState, ShortcutRecorder, ShortcutRecorderState, Slider,
    Spinner, Switch, TextInput, glyphs,
};

use crate::app_state::{AppState, Hub};
use crate::hotkeys::{self, HotkeyService, Press};
use crate::i18n::{
    account_label, hint_level_label, provider_label, set_language, text_size_label, tr,
};
use crate::themes::{self, OverlayTheme, THEMES};
use crate::ui::{self, BODY, HEADING, Notice, SMALL};
use crate::updates::{self, UpdateStatus};
use crate::{game_editor, model_picker, overlay};

const BUG_REPORT_URL: &str =
    "https://github.com/Admiralkheir/cue/issues/new?template=bug_report.yml";
const RELEASES_URL: &str = "https://github.com/Admiralkheir/cue/releases/latest";
/// How long a notice that only confirms something stays up.
const NOTICE_STAYS: Duration = Duration::from_secs(6);

/// The pages of the window, in the sidebar's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Start,
    Providers,
    Models,
    Games,
    History,
    Overlay,
    Shortcuts,
    Usage,
    About,
}

impl Page {
    const ALL: [Page; 9] = [
        Page::Start,
        Page::Providers,
        Page::Models,
        Page::Games,
        Page::History,
        Page::Overlay,
        Page::Shortcuts,
        Page::Usage,
        Page::About,
    ];

    /// Also the page's name in headless snapshots: `--scene providers`.
    fn key(self) -> &'static str {
        match self {
            Page::Start => "start",
            Page::Providers => "providers",
            Page::Models => "models",
            Page::Games => "games",
            Page::History => "history",
            Page::Overlay => "overlay",
            Page::Shortcuts => "shortcuts",
            Page::Usage => "usage",
            Page::About => "about",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Start => tr("Home", "Ana sayfa"),
            Page::Providers => tr("Providers", "Sağlayıcılar"),
            Page::Models => tr("Models & answers", "Modeller ve yanıtlar"),
            Page::Games => tr("Games", "Oyunlar"),
            Page::History => tr("Saved chats", "Kayıtlı sohbetler"),
            Page::Overlay => tr("Overlay", "Oyun paneli"),
            Page::Shortcuts => tr("Shortcuts", "Kısayollar"),
            Page::Usage => tr("Usage", "Kullanım"),
            Page::About => tr("About", "Hakkında"),
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Page::Start => &ui::HOME,
            Page::Providers => &ui::KEY,
            Page::Models => &glyphs::SPARKLE,
            Page::Games => &ui::GAMEPAD,
            Page::History => &history::HISTORY_ICON,
            Page::Overlay => &ui::PANEL,
            Page::Shortcuts => &glyphs::KEYBOARD,
            Page::Usage => &usage::USAGE_ICON,
            Page::About => &glyphs::INFO,
        }
    }
}

/// Where an account's model list stands. Loaded lists live in `AppState::models`.
enum ModelStatus {
    Loading,
    Loaded(usize),
    Failed(String),
}

/// Where the check of the SearXNG address stands.
enum SearxngCheck {
    Running,
    Passed(usize),
    Failed(String),
}

/// The three things a shortcut can do, in the order the window lists them.
const PRESSES: [Press; 3] = [Press::Ask(Tier::Fast), Press::Ask(Tier::Deep), Press::Show];

pub struct Settings {
    hub: Hub,
    logo: Option<rune::Pixels>,
    /// `None` until the app runs: shortcuts can't be registered before that.
    hotkeys: Option<HotkeyService>,
    started: bool,
    page: Page,
    new_kind: ProviderKind,
    provider_picker: SelectState,
    key_input: TextEdit,
    key_shown: bool,
    /// The key is on its way into the keychain.
    adding_key: bool,
    /// The account whose Remove button is waiting for a second, confirming click.
    removing: Option<String>,
    model_status: HashMap<String, ModelStatus>,
    fast_picker: SelectState,
    deep_picker: SelectState,
    fallback_picker: SelectState,
    /// One recorder per entry of [`PRESSES`].
    recorders: [ShortcutRecorderState; 3],
    /// Shortcuts that couldn't be registered, with why.
    hotkey_problems: Vec<(Press, String)>,
    searxng_input: TextEdit,
    searxng_check: Option<SearxngCheck>,
    usage_editor: usage::RateEditor,
    history_view: history::HistoryView,
    /// The banner over the page, and its number, so a timer only clears the one it was for.
    notice: Option<(u64, Notice)>,
    notices: u64,
}

/// Runs `work` off the UI thread. Keys, model lists and searches all block.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(work) {
        tracing::error!("couldn't start the {name} thread: {err}");
    }
}

fn recorders(hotkeys: &Hotkeys) -> [ShortcutRecorderState; 3] {
    hotkeys::presses(hotkeys).map(|(_, text)| ShortcutRecorderState::new(hotkeys::parse(text).ok()))
}

impl Settings {
    pub fn new(hub: Hub) -> Self {
        let (hotkeys, searxng_url, load_error) = {
            let state = hub.state();
            (
                state.config.hotkeys.clone(),
                state.config.answers.searxng_url.clone(),
                state.load_error.clone(),
            )
        };
        Self {
            hub,
            logo: image::load_from_memory(include_bytes!("../../../assets/cue.png"))
                .ok()
                .map(|image| {
                    let small = image.thumbnail(96, 96).into_rgba8();
                    rune::Pixels::from_rgba(small.width(), small.height(), small.into_raw())
                }),
            hotkeys: None,
            started: false,
            page: Page::Start,
            new_kind: ProviderKind::Anthropic,
            provider_picker: SelectState::new(),
            key_input: TextEdit::new(""),
            key_shown: false,
            adding_key: false,
            removing: None,
            model_status: HashMap::new(),
            fast_picker: SelectState::new(),
            deep_picker: SelectState::new(),
            fallback_picker: SelectState::new(),
            recorders: recorders(&hotkeys),
            hotkey_problems: Vec::new(),
            searxng_input: TextEdit::new(searxng_url),
            searxng_check: None,
            usage_editor: usage::RateEditor::default(),
            history_view: Default::default(),
            notice: load_error.map(|error| (0, Notice::Error(error))),
            notices: 0,
        }
    }

    /// Everything that needs the running app: the hotkeys, each key's model list, the
    /// overlay's first appearance and the update check. Headless runs never get here.
    pub fn start(&mut self) {
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        let (hotkeys, accounts) = {
            let state = self.hub.state();
            (state.config.hotkeys.clone(), state.config.accounts.clone())
        };

        // Kept even if some fail: shortcuts fixed in the settings then work right away.
        let mut service = HotkeyService::new(self.hub.clone());
        let failed = service.bind(&hotkeys);
        self.hotkeys = Some(service);
        self.hotkeys_bound(&hotkeys, failed);

        for account in accounts {
            self.load_models(account);
        }

        // The idle overlay shows which keys to press, and lets clicks through.
        overlay::keep_on_screen(&self.hub);
        self.hub.overlay().show();
        updates::on_startup(&self.hub);
    }

    /// Shows which of `hotkeys` couldn't be registered, where they can be changed.
    fn hotkeys_bound(&mut self, hotkeys: &Hotkeys, failed: Vec<(Press, String)>) {
        self.recorders = recorders(hotkeys);
        for (press, err) in &failed {
            tracing::warn!(?press, "shortcut not registered: {err}");
            if let Some(index) = PRESSES.iter().position(|candidate| candidate == press) {
                // Recording the same keys again then tries them again.
                self.recorders[index].mark_unregistered();
            }
        }
        if failed.is_empty() {
            tracing::info!(
                fast = %hotkeys.ask,
                deep = %hotkeys.ask_deep,
                show = %hotkeys.show,
                "hotkeys registered"
            );
        } else {
            self.tell(Notice::Error(
                tr(
                    "Some shortcuts couldn't be registered. Pick other keys under Shortcuts.",
                    "Bazı kısayollar atanamadı. Kısayollar sayfasında başka tuşlar seçin.",
                )
                .into(),
            ));
        }
        self.hotkey_problems = failed;
    }

    /// Puts `notice` over the page. One that only confirms something leaves by itself; an
    /// error stays until it's closed or replaced.
    fn tell(&mut self, notice: Notice) {
        self.notices += 1;
        let id = self.notices;
        let stays = matches!(notice, Notice::Error(_));
        self.notice = Some((id, notice));
        if stays {
            return;
        }
        let settings = self.hub.settings().clone();
        in_background("cue-notice", move || {
            std::thread::sleep(NOTICE_STAYS);
            settings.update_if(move |settings, tx| {
                if !matches!(&settings.notice, Some((current, _)) if *current == id) {
                    return false;
                }
                settings.notice = None;
                // Nobody clicked, but the banner should still fold away rather than vanish.
                tx.animated();
                true
            });
        });
    }

    /// Saves the config and shows what went wrong, if anything did.
    fn save_now(&mut self) {
        let saved = self.hub.state().save();
        if let Err(err) = saved {
            self.tell(Notice::Error(format!(
                "{} {err:#}",
                tr("Couldn't save settings.", "Ayarlar kaydedilemedi.")
            )));
        }
    }

    fn go(&mut self, page: Page) {
        self.history_view = Default::default();
        self.page = page;
        self.removing = None;
    }

    fn load_models(&mut self, account: ProviderAccount) {
        self.model_status
            .insert(account.id.clone(), ModelStatus::Loading);
        let settings = self.hub.settings().clone();
        in_background("cue-list-models", move || {
            let id = account.id.clone();
            let key = if account.kind.needs_api_key() {
                secrets::api_key(&account.id).map_err(|err| {
                    tracing::warn!(account = %id, kind = "keychain", "couldn't list models");
                    err.to_string()
                })
            } else {
                Ok(None)
            };
            let result: Result<Vec<ModelInfo>, String> = key.and_then(|key| {
                providers::connect(&account, key)
                    .and_then(|provider| provider.list_models())
                    .map_err(|err| {
                        tracing::warn!(
                            account = %id,
                            kind = err.kind(),
                            status = err.status(),
                            "couldn't list models"
                        );
                        if account.kind == ProviderKind::Evren {
                            crate::i18n::evren_error(&err)
                        } else {
                            err.to_string()
                        }
                    })
            });
            settings.update(move |settings, tx| {
                settings.models_listed(id, result);
                // The spinner gives way to the count, and the setup steps tick over.
                tx.animated();
            });
        });
    }

    fn models_listed(&mut self, id: String, result: Result<Vec<ModelInfo>, String>) {
        // The key may have been removed while its models were loading.
        if self.hub.state().config.account(&id).is_none() {
            return;
        }
        let status = match result {
            Ok(models) => {
                tracing::info!(account = %id, models = models.len(), "listed models");
                let status = ModelStatus::Loaded(models.len());
                self.hub.state().models.insert(id.clone(), models);
                status
            }
            Err(err) => ModelStatus::Failed(err),
        };
        self.model_status.insert(id, status);
        self.apply_recommendations();
        // The profile editor's pickers list the models too.
        self.hub.refresh();
    }

    /// Fills each unset tier with the recommended model. The user can change it anytime.
    fn apply_recommendations(&mut self) {
        let saved = {
            let mut state = self.hub.state();
            let (fast, deep) = {
                let available = model_picker::available(&state.config, &state.models);
                (
                    recommend(Tier::Fast, &available),
                    recommend(Tier::Deep, &available),
                )
            };
            // Without a stronger model that takes images, "deep" uses the fast pick.
            let deep_falls_back = deep.is_none() && fast.is_some();
            let deep = deep.or_else(|| fast.clone());

            let mut picked = false;
            let config = &mut state.config;
            for (slot, pick) in [
                (&mut config.fast_model, fast),
                (&mut config.deep_model, deep),
            ] {
                if slot.is_none() && pick.is_some() {
                    *slot = pick;
                    picked = true;
                }
            }
            if !picked {
                return;
            }
            state.save().map(|()| deep_falls_back)
        };

        self.tell(match saved {
            Ok(true) => Notice::Info(
                tr(
                    "Cue selected the recommended fast model for both shortcuts. You can change it under Models.",
                    "Cue iki kısayol için de önerilen hızlı modeli seçti. Modeller sayfasından değiştirebilirsiniz.",
                )
                .into(),
            ),
            Ok(false) => Notice::Info(
                tr(
                    "Cue selected the recommended models. You can change them under Models.",
                    "Cue önerilen modelleri seçti. Modeller sayfasından değiştirebilirsiniz.",
                )
                .into(),
            ),
            Err(err) => Notice::Error(format!(
                "{} {err:#}",
                tr("Couldn't save settings.", "Ayarlar kaydedilemedi.")
            )),
        });
    }

    fn pick_model(&mut self, tier: Tier, id: &str) {
        let Some(Some(model)) = model_picker::from_id(id) else {
            return;
        };
        {
            let mut state = self.hub.state();
            match tier {
                Tier::Fast => state.config.fast_model = Some(model),
                Tier::Deep => state.config.deep_model = Some(model),
            }
        }
        self.save_now();
        // A profile's "use the default" entry names the default.
        self.hub.refresh();
    }

    fn pick_fallback(&mut self, id: &str) {
        let Some(model) = model_picker::from_id(id) else {
            return;
        };
        self.hub.state().config.fallback_model = model;
        self.save_now();
    }

    fn add_account(&mut self) {
        if self.adding_key {
            return;
        }
        let kind = self.new_kind;
        if !kind.needs_api_key()
            && self
                .hub
                .state()
                .config
                .accounts
                .iter()
                .any(|account| account.kind == kind)
        {
            return;
        }
        let key = self.key_input.text.trim();
        if kind.needs_api_key() && key.is_empty() {
            self.tell(Notice::Error(
                tr(
                    "Paste your API key first.",
                    "Önce API anahtarınızı yapıştırın.",
                )
                .into(),
            ));
            return;
        }

        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis());
        let account = ProviderAccount {
            id: format!("{}-{millis}", kind.slug()),
            kind,
            label: None,
            base_url: None,
        };
        if !kind.needs_api_key() {
            self.account_added(account);
            return;
        }

        let key = key.to_owned();
        self.adding_key = true;
        let settings = self.hub.settings().clone();
        in_background("cue-store-key", move || {
            let stored = secrets::set_api_key(&account.id, &key).map_err(|err| err.to_string());
            settings.update(move |settings, tx| {
                settings.key_stored(account, stored);
                // The new key's row rises into the list.
                tx.animated();
            });
        });
    }

    fn key_stored(&mut self, account: ProviderAccount, stored: Result<(), String>) {
        self.adding_key = false;
        if let Err(err) = stored {
            tracing::error!("couldn't store the key: {err}");
            self.tell(Notice::Error(format!(
                "{} {err}",
                tr("Couldn't store the key.", "Anahtar kaydedilemedi.")
            )));
            return;
        }
        self.account_added(account);
    }

    fn account_added(&mut self, account: ProviderAccount) {
        // Wiped, not just dropped: this was the only copy of the key outside the keychain.
        self.key_input.replace_text("");
        self.key_shown = false;
        self.hub.state().config.accounts.push(account.clone());
        self.notice = None;
        self.save_now();
        self.load_models(account);
    }

    fn remove_account(&mut self, id: &str) {
        self.removing = None;
        let needs_key = {
            let mut state = self.hub.state();
            let needs_key = state
                .config
                .account(id)
                .is_some_and(|account| account.kind.needs_api_key());
            state.config.forget_account(id);
            state.models.remove(id);
            needs_key
        };
        self.save_now();
        self.model_status.remove(id);

        if needs_key {
            let id = id.to_owned();
            in_background("cue-delete-key", move || {
                if let Err(err) = secrets::delete_api_key(&id) {
                    tracing::error!(account = %id, "couldn't delete the key: {err}");
                }
            });
        }
        self.apply_recommendations();
        self.hub.refresh();
    }

    fn set_theme(&mut self, theme: &str, tx: &mut Tx) {
        self.hub.state().config.overlay.theme = theme.to_owned();
        self.save_now();
        // The preview here and the overlay itself cross over to the new colors.
        tx.color_motion(ui::COLOR_CHANGE);
        self.hub.overlay().update(|_, tx| {
            tx.animated();
            tx.color_motion(ui::COLOR_CHANGE);
        });
    }

    fn edit_panel(&mut self, edit: impl FnOnce(&mut cue_core::config::PanelOptions)) {
        edit(&mut self.hub.state().config.panel);
        if self.hub.is_connected() {
            self.save_now();
            self.hub.overlay().update(|overlay, _| overlay.fit_window());
        }
    }

    /// `done` is false while the slider is still being dragged, so a drag saves once.
    fn set_opacity(&mut self, opacity: f32, done: bool) {
        self.hub.state().config.overlay.opacity = opacity;
        if done {
            self.save_now();
        }
        self.hub.overlay().update(|_, _| {});
    }

    fn set_text_size(&mut self, size: TextSize) {
        self.hub.state().config.overlay.text_size = size;
        self.save_now();
        // The overlay's view zooms by itself; its window has to be told to make room.
        self.hub.overlay().update(|overlay, _| overlay.fit_window());
    }

    /// Answers a shortcut recorder: registers the new keys for `press` and saves them, or says
    /// why they can't be used.
    fn change_hotkey(
        &mut self,
        press: Press,
        shortcut: Option<&Shortcut>,
    ) -> Result<(), ShortcutError> {
        // Only bringing the last conversation back can go without a shortcut.
        if shortcut.is_none() && press != Press::Show {
            return Err(ShortcutError::Unsupported);
        }
        let service = self.hotkeys.as_mut().ok_or(ShortcutError::NotRunning)?;
        service.rebind(press, shortcut)?;

        let text = shortcut.map(ToString::to_string).unwrap_or_default();
        {
            let mut state = self.hub.state();
            let hotkeys = &mut state.config.hotkeys;
            match press {
                Press::Ask(Tier::Fast) => hotkeys.ask = text,
                Press::Ask(Tier::Deep) => hotkeys.ask_deep = text,
                Press::Show => hotkeys.show = text,
            }
        }
        self.hotkey_problems.retain(|(failed, _)| *failed != press);
        self.save_now();
        // The overlay's hint names the shortcuts.
        self.hub.refresh();
        Ok(())
    }

    fn reset_hotkeys(&mut self) {
        let defaults = Hotkeys::default();
        let Some(service) = &mut self.hotkeys else {
            return;
        };
        let failed = service.bind(&defaults);
        self.hub.state().config.hotkeys = defaults.clone();
        self.save_now();
        self.hotkeys_bound(&defaults, failed);
        if self.hotkey_problems.is_empty() {
            self.tell(Notice::Info(
                tr(
                    "The shortcuts are back to their defaults.",
                    "Varsayılan kısayollar geri yüklendi.",
                )
                .into(),
            ));
        }
        self.hub.refresh();
    }

    fn set_effort(&mut self, tier: Tier, effort: Effort) {
        {
            let mut state = self.hub.state();
            let answers = &mut state.config.answers;
            match tier {
                Tier::Fast => answers.fast_effort = effort,
                Tier::Deep => answers.deep_effort = effort,
            }
        }
        self.save_now();
    }

    fn set_web_search(&mut self, mode: WebSearchMode) {
        self.hub.state().config.answers.web_search = mode;
        self.save_now();
    }

    fn set_interface_language(&mut self, language: Language) {
        self.hub.state().config.language = language;
        set_language(language);
        self.save_now();
        self.hub.refresh();
    }

    fn set_answer_language(&mut self, language: AnswerLanguage) {
        self.hub.state().config.answers.language = language;
        self.save_now();
    }

    fn set_hint_level(&mut self, level: HintLevel) {
        self.hub.state().config.answers.hint_level = level;
        self.save_now();
        self.hub.refresh();
    }

    fn toggle_compact(&mut self) {
        {
            let mut state = self.hub.state();
            state.config.overlay.compact = !state.config.overlay.compact;
        }
        self.save_now();
        self.hub.overlay().update(|overlay, _| overlay.fit_window());
    }

    /// Saves the SearXNG address and runs a search against it.
    fn check_searxng(&mut self) {
        let url = self.searxng_input.text.trim().to_owned();
        self.hub.state().config.answers.searxng_url = url.clone();
        self.save_now();
        self.searxng_check = Some(SearxngCheck::Running);

        let settings = self.hub.settings().clone();
        in_background("cue-check-searxng", move || {
            let result = SearxNg::new(&url)
                .results("cue test search")
                .map(|results| results.len())
                .map_err(|err| err.to_string());
            settings.update(move |settings, tx| {
                settings.searxng_check = Some(match result {
                    Ok(count) => SearxngCheck::Passed(count),
                    Err(err) => {
                        tracing::warn!("SearXNG check failed: {err}");
                        SearxngCheck::Failed(err)
                    }
                });
                tx.animated();
            });
        });
    }

    fn set_update_settings(&mut self, change: impl FnOnce(&mut UpdateSettings)) {
        change(&mut self.hub.state().config.updates);
        self.save_now();
    }

    fn open_url(&mut self, url: &str, tx: &mut Tx) {
        if let Err(err) = tx.open_url(url) {
            tracing::warn!("couldn't open {url}: {err}");
            self.tell(Notice::Error(format!(
                "{} {err}",
                tr("Couldn't open the link.", "Bağlantı açılamadı.")
            )));
        }
    }

    fn show_overlay(&mut self) {
        self.hub.overlay().update(|overlay, tx| overlay.show(tx));
    }
}

/// How far along the player is in getting Cue to answer.
struct Setup {
    has_account: bool,
    has_models: bool,
}

impl Setup {
    fn of(state: &AppState) -> Self {
        let config = &state.config;
        Self {
            has_account: !config.accounts.is_empty(),
            has_models: config.fast_model.is_some() && config.deep_model.is_some(),
        }
    }

    fn ready(&self) -> bool {
        self.has_account && self.has_models
    }

    /// Whether `page` has something the player still has to do.
    fn needs(&self, page: Page) -> bool {
        match page {
            Page::Providers => !self.has_account,
            Page::Models => self.has_account && !self.has_models,
            _ => false,
        }
    }
}

fn dot(color: Color) -> El {
    el().size(8.0, 8.0).radius(4.0).fill(color)
}

fn nav_row(k: &Kit, page: Page, selected: bool, attention: bool) -> El {
    let accent = themes::find("midnight").accent();
    let ink = if selected {
        k.c.text_base
    } else {
        k.c.text_muted
    };
    // The highlight belongs to whichever row is selected, so it slides from the old row to
    // the new one instead of blinking between them.
    let highlight = selected.then(|| {
        el().key("highlight")
            .matched("nav-highlight")
            .matched_in_place()
            .matched_motion(tok::motion::SNAP)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .radius(7.0)
            .fill(accent.alpha(0.13))
    });
    row()
        .key(format!("nav-{}", page.key()))
        .role("button")
        .label(page.title())
        .focusable(true)
        .w_full()
        .h(29.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .hover(k.c.hover)
        .on_press(move |settings: &mut Settings| settings.go(page))
        .children(highlight)
        .child(
            icon(page.icon(), 16.0)
                .key("icon")
                .color(if selected { accent } else { ink }),
        )
        .child(
            text(page.title())
                .key("title")
                .font(BODY)
                .color(ink)
                .truncate()
                .grow(1.0),
        )
        .children(attention.then(|| dot(k.c.warning.icon).key("attention")))
}

fn sidebar(
    k: &Kit,
    settings: &Settings,
    state: &AppState,
    setup: &Setup,
    titlebar_space: f32,
) -> El {
    let rows = Page::ALL
        .into_iter()
        .map(|page| nav_row(k, page, page == settings.page, setup.needs(page)));
    let (status_color, status) = if !settings.hotkey_problems.is_empty() {
        (
            k.c.warning.icon,
            tr("Check shortcuts", "Kısayolları kontrol edin"),
        )
    } else if setup.ready() {
        (
            k.c.success.icon,
            tr("Ready to answer", "Yanıt vermeye hazır"),
        )
    } else {
        (k.c.warning.icon, tr("Setup needed", "Kurulum gerekli"))
    };
    let update_waiting = matches!(state.update, UpdateStatus::Available(_));
    col()
        .key("sidebar")
        .w(196.0)
        .h_full()
        .padding(12.0)
        .pt(12.0 + titlebar_space)
        .gap(2.0)
        .fill(k.c.layer_01)
        .child(
            row()
                .key("brand")
                .px(6.0)
                .pt(6.0)
                .pb(14.0)
                .gap(8.0)
                .items_center()
                .children(
                    settings
                        .logo
                        .as_ref()
                        .map(|logo| el().key("logo").size(38.0, 38.0).pixels(logo)),
                )
                .child(
                    col()
                        .key("name")
                        .gap(2.0)
                        .child(
                            text("Cue")
                                .font(rune::TextStyle::new(17.0, 650.0))
                                .color(k.c.text_base),
                        )
                        .child(
                            text(tr("Game assistant", "Oyun asistanı"))
                                .font(SMALL)
                                .color(k.c.text_muted),
                        ),
                ),
        )
        .child(
            col()
                .key("navigation")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .gap(2.0)
                .children(rows),
        )
        .child(
            col()
                .key("language")
                .px(6.0)
                .pb(8.0)
                .gap(4.0)
                .child(
                    text(tr("Interface language", "Arayüz dili"))
                        .font(SMALL)
                        .color(k.c.text_muted),
                )
                .child(
                    SegmentedControl::new(
                        &["English", "Türkçe"],
                        Some(usize::from(state.config.language == Language::Turkish)),
                    )
                    .label(tr("Interface language", "Arayüz dili"))
                    .fit()
                    .on_pick(|settings: &mut Settings, index, _| {
                        let language = if index == 0 {
                            Language::English
                        } else {
                            Language::Turkish
                        };
                        settings.set_interface_language(language);
                    })
                    .build(k),
                ),
        )
        .child(
            col()
                .key("status")
                .px(10.0)
                .py(6.0)
                .gap(6.0)
                .child(
                    row()
                        .key("setup")
                        .gap(8.0)
                        .items_center()
                        .child(dot(status_color))
                        .child(text(status).font(SMALL).color(k.c.text_muted)),
                )
                .child(
                    text(if update_waiting {
                        format!(
                            "{} {} · {}",
                            tr("Version", "Sürüm"),
                            update::CURRENT_VERSION,
                            tr("update available", "güncelleme var")
                        )
                    } else {
                        format!("{} {}", tr("Version", "Sürüm"), update::CURRENT_VERSION)
                    })
                    .font(SMALL)
                    .color(k.c.text_faint)
                    .wrap(),
                ),
        )
}

/// A numbered step of the setup, ticked once it's done.
fn step(
    k: &Kit,
    key: &str,
    number: u8,
    done: bool,
    title: &str,
    detail: String,
    action: Option<El>,
) -> El {
    let marker = if done {
        el().key("done")
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(k.c.success.bg)
            .border(1.0, k.c.success.border)
            .transition(
                Transition::scale(0.9)
                    .combined(Transition::opacity())
                    .springs(tok::motion::pair::POP),
            )
            .child(icon(k.glyph.check, 12.0).color(k.c.success.icon))
    } else {
        el().key("todo")
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .border(1.0, k.c.border_strong)
            .child(text(number.to_string()).font(SMALL).color(k.c.text_muted))
    };
    row()
        .key(key)
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .child(el().key("marker").size(24.0, 24.0).child(marker))
        .child(ui::labels(k, title, Some(detail)))
        .children(action.map(|action| el().key("action").child(action)))
}

/// A row that says what a key does: its keycaps, then the explanation.
fn key_help(k: &Kit, key: &str, keys: &[String], title: &str, detail: &str) -> El {
    row()
        .key(key)
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .items_center()
        .child(row().key("keys").min_w(136.0).child(if keys.is_empty() {
            text(tr("Not set", "Atanmamış"))
                .font(SMALL)
                .color(k.c.text_faint)
        } else {
            ui::keycaps(k, keys)
        }))
        .child(ui::labels(k, title, Some(detail.to_owned())))
}

fn go_button(k: &Kit, label: &str, variant: ButtonVariant, page: Page) -> El {
    Button::new(label)
        .variant(variant)
        .on_press(move |settings: &mut Settings| settings.go(page))
        .build(k)
}

fn start_page(k: &Kit, state: &AppState, setup: &Setup) -> Vec<El> {
    if setup.ready() {
        return home_page(k, state);
    }

    let config = &state.config;
    let accounts = match config.accounts.as_slice() {
        [] => tr(
            "Add an API key or connect to Ollama on this computer.",
            "Bir API anahtarı ekleyin veya bu bilgisayardaki Ollama'ya bağlanın.",
        )
        .to_owned(),
        [account] => format!(
            "{} {}",
            account_label(account),
            tr("is connected.", "bağlı.")
        ),
        accounts => format!(
            "{} {}",
            accounts.len(),
            tr("providers are connected.", "sağlayıcı bağlı.")
        ),
    };
    let models = if setup.has_account {
        tr(
            "Choose models for quick and detailed answers.",
            "Hızlı ve ayrıntılı yanıtlar için model seçin.",
        )
    } else {
        tr(
            "Cue suggests models after you connect a provider.",
            "Bir sağlayıcı bağladıktan sonra Cue model önerir.",
        )
    };
    let steps = ui::card(
        k,
        "steps",
        [
            step(
                k,
                "step-key",
                1,
                setup.has_account,
                tr("Connect a provider", "Bir sağlayıcı bağlayın"),
                accounts,
                Some(if setup.has_account {
                    go_button(
                        k,
                        tr("Manage", "Yönet"),
                        ButtonVariant::Ghost,
                        Page::Providers,
                    )
                } else {
                    go_button(
                        k,
                        tr("Add provider", "Sağlayıcı ekle"),
                        ButtonVariant::Contrast,
                        Page::Providers,
                    )
                }),
            ),
            step(
                k,
                "step-models",
                2,
                setup.has_models,
                tr("Choose your models", "Modellerinizi seçin"),
                models.to_owned(),
                setup.has_account.then(|| {
                    go_button(
                        k,
                        tr("Choose", "Seç"),
                        ButtonVariant::Contrast,
                        Page::Models,
                    )
                }),
            ),
            step(
                k,
                "step-ask",
                3,
                config.has_answered,
                tr("Ask in your game", "Oyun içinde soru sorun"),
                format!(
                    "{} {} {}",
                    tr("Press", "Oynarken"),
                    hotkeys::pretty(&config.hotkeys.ask),
                    tr(
                        "while you play to open Cue.",
                        "tuşlarına basarak Cue'yu açın."
                    ),
                ),
                None,
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            tr("Welcome to Cue", "Cue'ya hoş geldiniz"),
            tr(
                "Ask about what's on your screen while you play.",
                "Oynarken ekranınızdakiler hakkında soru sorun.",
            ),
        ),
        ui::group(k, "setup", tr("Set up", "Kurulum"), steps),
        ui::hint(k, tr(
            "Use Select area to preview or crop your capture. Cue sends the image to your selected provider only when you send a question.",
            "Alan seç ile görüntüyü önizleyebilir veya kırpabilirsiniz. Cue görüntüyü yalnızca soruyu gönderdiğinizde seçtiğiniz sağlayıcıya iletir.",
        )).key("capture-privacy"),
    ]
}

fn selected_model_name(state: &AppState, tier: Tier) -> &str {
    let Some(model) = state.config.model_for(tier) else {
        return tr("No model selected", "Model seçilmedi");
    };
    state
        .models
        .get(&model.account_id)
        .and_then(|models| models.iter().find(|entry| entry.id == model.model))
        .and_then(|entry| entry.display_name.as_deref())
        .unwrap_or(&model.model)
}

fn home_page(k: &Kit, state: &AppState) -> Vec<El> {
    let hotkeys = &state.config.hotkeys;
    let shortcuts = ui::card(
        k,
        "keys",
        [
            key_help(
                k,
                "key-ask",
                &hotkeys::keycaps(&hotkeys.ask),
                tr("Quick answer", "Hızlı yanıt"),
                selected_model_name(state, Tier::Fast),
            ),
            key_help(
                k,
                "key-deep",
                &hotkeys::keycaps(&hotkeys.ask_deep),
                tr("Detailed answer", "Ayrıntılı yanıt"),
                selected_model_name(state, Tier::Deep),
            ),
            key_help(
                k,
                "key-show",
                &hotkeys::keycaps(&hotkeys.show),
                tr("Reopen the last answer", "Son yanıtı yeniden aç"),
                tr(
                    "Uses the previous capture.",
                    "Önceki ekran görüntüsünü kullanır.",
                ),
            ),
            key_help(
                k,
                "key-hide",
                &["Esc".to_owned()],
                tr("Hide the overlay", "Oyun panelini gizle"),
                tr("Returns focus to the game.", "Odağı oyuna geri verir."),
            ),
        ],
    );

    let mut page = vec![
        ui::page_header(
            k,
            Page::Start.title(),
            tr(
                "Open Cue with a shortcut while your game has focus.",
                "Oyun ön plandayken bir kısayolla Cue'yu açın.",
            ),
        ),
        row()
            .key("start-actions")
            .gap(8.0)
            .flex_wrap()
            .child(
                Button::new(tr("Show overlay", "Paneli göster"))
                    .variant(ButtonVariant::Contrast)
                    .on_press(Settings::show_overlay)
                    .build(k),
            )
            .child(go_button(
                k,
                tr("Change shortcuts", "Kısayolları değiştir"),
                ButtonVariant::Ghost,
                Page::Shortcuts,
            ))
            .child(go_button(
                k,
                tr("Change models", "Modelleri değiştir"),
                ButtonVariant::Ghost,
                Page::Models,
            )),
    ];

    if !state.config.has_answered {
        page.push(
            Callout::info()
                .title(tr("Ask your first question", "İlk sorunuzu sorun"))
                .description(tr(
                    "Switch to your game and use the quick answer shortcut below. Type your question in the overlay and press Enter.",
                    "Oyuna geçip aşağıdaki hızlı yanıt kısayolunu kullanın. Sorunuzu panele yazıp Enter'a basın.",
                ))
                .build(k)
                .key("first-answer"),
        );
    }

    page.push(ui::group(
        k,
        "in-game",
        tr("In-game shortcuts", "Oyun içi kısayollar"),
        shortcuts,
    ));
    if let Some(recent) = state.recent_windows.first() {
        let profile = state.config.game_for(&recent.app, &recent.title);
        let action = match profile {
            Some(profile) => {
                let id = profile.id.clone();
                Button::new(tr("Edit profile", "Profili düzenle"))
                    .variant(ButtonVariant::Outline)
                    .on_press(move |settings: &mut Settings| {
                        game_editor::edit_profile(&settings.hub, &id)
                    })
                    .build(k)
            }
            None => {
                let (app, title) = (recent.app.clone(), recent.title.clone());
                Button::new(tr("Add profile", "Profil ekle"))
                    .variant(ButtonVariant::Outline)
                    .on_press(move |settings: &mut Settings| {
                        game_editor::edit_window(&settings.hub, &app, &title)
                    })
                    .build(k)
            }
        };
        page.push(ui::group(
            k,
            "recent-game",
            tr("Last captured game", "Son oyun"),
            ui::card(
                k,
                "recent-game-card",
                [ui::setting(
                    k,
                    "recent-game-details",
                    profile.map_or(recent.app.as_str(), |game| game.name.as_str()),
                    Some(match profile {
                        Some(_) => recent.app.clone(),
                        None => tr("No profile yet", "Henüz profil yok").to_owned(),
                    }),
                    action,
                )],
            ),
        ));
    }
    page
}

fn account_row(k: &Kit, settings: &Settings, account: &ProviderAccount) -> El {
    let local = !account.kind.needs_api_key();
    let evren = account.kind == ProviderKind::Evren;
    let retry = (local || evren)
        && matches!(
            settings.model_status.get(&account.id),
            Some(ModelStatus::Loaded(_) | ModelStatus::Failed(_))
        );
    let status = match settings.model_status.get(&account.id) {
        Some(ModelStatus::Loaded(0)) if evren => ui::hint(
            k,
            tr("This EVREN key has no available vision chat models. Check model access and refresh.",
               "Bu EVREN anahtarıyla kullanılabilen görsel sohbet modeli bulunamadı. Model erişimini kontrol edip yenileyin."),
        ).key("empty-evren"),
        Some(ModelStatus::Loaded(0)) if local => ui::hint(
            k,
            tr(
                "No local vision models found. Install one in Ollama, then refresh.",
                "Yerel görsel model bulunamadı. Ollama'da bir model yükleyip yenileyin.",
            ),
        )
        .key("empty-local"),
        Some(ModelStatus::Loaded(count)) => row().key("loaded").child(
            Badge::new(format!("{count} {}", tr("models", "model")))
                .variant(BadgeVariant::Success)
                .build(k),
        ),
        Some(ModelStatus::Failed(err)) => ui::paragraph(
            format!(
                "{} {err}",
                tr("Couldn't list models.", "Modeller listelenemedi.")
            ),
            SMALL,
            k.c.danger.fg,
        )
        .key("failed"),
        Some(ModelStatus::Loading) | None => row()
            .key("loading")
            .gap(6.0)
            .items_center()
            .child(Spinner::new().size(12.0).build(k))
            .child(
                text(tr("Loading models…", "Modeller yükleniyor…"))
                    .font(SMALL)
                    .color(k.c.text_muted),
            ),
    };
    let id = account.id.clone();
    let confirming = settings.removing.as_deref() == Some(&account.id);
    // Removing takes two clicks in two places. The button that was clicked turns into the
    // way back, so a double click can't delete a key.
    let confirm_remove = confirming.then(|| {
        let id = id.clone();
        el().key("confirm").transition(ui::rise()).child(
            Button::new(if local {
                tr("Remove Ollama", "Ollama'yı kaldır")
            } else {
                tr("Remove key", "Anahtarı kaldır")
            })
            .variant(ButtonVariant::Danger)
            .on_press(move |settings: &mut Settings| settings.remove_account(&id))
            .build(k),
        )
    });
    let refresh = (retry && !confirming).then(|| {
        let account = account.clone();
        el().key("refresh").child(
            Button::new(tr("Refresh", "Yenile"))
                .variant(ButtonVariant::Outline)
                .on_press(move |settings: &mut Settings| settings.load_models(account.clone()))
                .build(k),
        )
    });
    let actions = row()
        .key("actions")
        .gap(6.0)
        .children(
            (evren
                && !confirming
                && matches!(
                    settings.model_status.get(&account.id),
                    Some(ModelStatus::Loaded(1..))
                ))
            .then(|| {
                Button::new(tr("Pick models", "Model seç"))
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut Settings| s.go(Page::Models))
                    .build(k)
                    .key("evren-models")
            }),
        )
        .children(refresh)
        .children(confirm_remove)
        .child(
            el().key("remove").child(
                Button::new(if confirming {
                    tr("Keep", "Vazgeç")
                } else {
                    tr("Remove", "Kaldır")
                })
                .variant(ButtonVariant::Ghost)
                .on_press(move |settings: &mut Settings| {
                    settings.removing = if settings.removing.as_deref() == Some(&id) {
                        None
                    } else {
                        Some(id.clone())
                    }
                })
                .build(k),
            ),
        );
    row()
        .key(format!("account-{}", account.id))
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .transition(ui::rise())
        .child(
            col()
                .key("about")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(account_label(account).to_owned())
                        .font(BODY)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(status),
        )
        .child(actions)
}

fn providers_page(k: &Kit, layer: &mut Vec<El>, settings: &Settings, config: &Config) -> Vec<El> {
    let accounts = if config.accounts.is_empty() {
        ui::card(
            k,
            "accounts",
            [ui::empty(
                k,
                "no-accounts",
                &ui::KEY,
                tr("No providers yet", "Henüz sağlayıcı yok"),
                tr(
                    "Connect a provider below to get answers.",
                    "Yanıt almak için aşağıdan bir sağlayıcı bağlayın.",
                ),
            )],
        )
    } else {
        ui::card(
            k,
            "accounts",
            config
                .accounts
                .iter()
                .map(|account| account_row(k, settings, account)),
        )
    };

    let kinds = ProviderKind::ALL
        .into_iter()
        .filter(|kind| providers::is_supported(*kind))
        .map(|kind| SelectOption::new(kind.slug(), provider_label(kind)));
    let provider = Select::options("provider", kinds)
        .label(tr("Provider", "Sağlayıcı"))
        .current(Some(settings.new_kind.slug()))
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .open_state(&settings.provider_picker, |settings: &mut Settings| {
            &mut settings.provider_picker
        })
        .on_choose(|settings: &mut Settings, slug, _| {
            if let Some(kind) = ProviderKind::ALL
                .into_iter()
                .find(|kind| kind.slug() == slug)
            {
                // A partially typed key must not follow a switch to a different host.
                if settings.new_kind != kind {
                    settings.key_input.replace_text("");
                    settings.key_shown = false;
                }
                settings.new_kind = kind;
            }
        })
        .build(k, layer);

    let reveal = if settings.key_shown {
        IconButton::new(k.glyph.eye_off).label(tr("Hide the key", "Anahtarı gizle"))
    } else {
        IconButton::new(k.glyph.eye).label(tr("Show the key", "Anahtarı göster"))
    }
    .on_press(|settings: &mut Settings| settings.key_shown = !settings.key_shown)
    .build(k);
    let key = row()
        .key("new-key")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            el().key("key-input").grow(1.0).shrink().min_w(0.0).child(
                TextInput::new(&settings.key_input)
                    .width(None)
                    .label(tr("API key", "API anahtarı"))
                    .placeholder(tr("Paste your key", "Anahtarınızı yapıştırın"))
                    .secure()
                    .revealed(settings.key_shown)
                    .trailing(reveal)
                    .on_edit(|settings: &mut Settings| &mut settings.key_input)
                    .on_submit(|settings: &mut Settings, _| settings.add_account())
                    .build(k),
            ),
        )
        .child(
            Button::new(if settings.adding_key {
                tr("Adding…", "Ekleniyor…")
            } else {
                tr("Add key", "Anahtar ekle")
            })
            .variant(ButtonVariant::Contrast)
            .disabled(settings.adding_key)
            .on_press(Settings::add_account)
            .build(k),
        );

    let connection = if settings.new_kind.needs_api_key() {
        ui::stacked(
            k,
            "key-row",
            tr("API key", "API anahtarı"),
            Some(
                tr(
                    "Stored in your system keychain.",
                    "Sisteminizin anahtar kasasında saklanır.",
                )
                .to_owned(),
            ),
            key,
        )
    } else {
        let connected = config
            .accounts
            .iter()
            .any(|account| account.kind == settings.new_kind);
        ui::setting(
            k,
            "local-row",
            tr("Ollama on this computer", "Bu bilgisayardaki Ollama"),
            Some(tr(
                "Start Ollama and install a local vision model. Cue connects on port 11434.",
                "Ollama'yı başlatıp yerel bir görsel model yükleyin. Cue 11434 numaralı bağlantı noktasını kullanır.",
            ).into()),
            Button::new(if connected {
                tr("Connected", "Bağlı")
            } else {
                tr("Connect Ollama", "Ollama'yı bağla")
            })
                .variant(ButtonVariant::Contrast)
                .disabled(settings.adding_key || connected)
                .on_press(Settings::add_account)
                .build(k),
        )
    };
    let mut add = vec![
        ui::stacked(
            k,
            "provider-row",
            tr("Provider", "Sağlayıcı"),
            None,
            provider,
        ),
        connection,
    ];
    if settings.new_kind == ProviderKind::Evren {
        add.insert(1, ui::padded("evren-help", ui::labels(
            k,
            tr("EVREN LLM inference key", "EVREN LLM Çıkarım anahtarı"),
            Some(tr(
                "Review the LLM terms in EVREN. Cue lists only chat models that can read screenshots. After adding the key, choose your Fast and Detailed models.",
                "EVREN’de LLM kullanım koşullarını kontrol edin. Cue yalnızca ekran görüntülerini okuyabilen sohbet modellerini listeler. Anahtarı ekledikten sonra Hızlı ve Ayrıntılı modelleri seçin.",
            ).to_owned()),
        )));
    }
    if settings.new_kind == ProviderKind::OpenCodeGo {
        add.insert(
            1,
            ui::padded(
                "opencode-go",
                Callout::warning()
                    .title(tr("OpenCode Go is meant for coding agents", "OpenCode Go kodlama ajanları içindir"))
                    .description(tr(
                        "OpenCode may limit or flag game questions (see opencode.ai/docs/go). You can use OpenCode Zen or a direct provider key.",
                        "OpenCode, oyun sorularını sınırlayabilir veya işaretleyebilir (bkz. opencode.ai/docs/go). OpenCode Zen ya da doğrudan sağlayıcı anahtarı kullanabilirsiniz.",
                    ))
                    .build(k),
            )
            .transition(ui::rise()),
        );
    }

    vec![
        ui::page_header(
            k,
            Page::Providers.title(),
            tr(
                "Connect a cloud provider with your API key or run vision models locally with Ollama.",
                "API anahtarınızla bir bulut sağlayıcısı bağlayın veya Ollama ile yerel görsel model çalıştırın.",
            ),
        ),
        ui::group(
            k,
            "your-keys",
            tr("Connected providers", "Bağlı sağlayıcılar"),
            accounts,
        ),
        ui::group(
            k,
            "add-key",
            tr("Add a provider", "Sağlayıcı ekle"),
            ui::card(k, "add", add),
        ),
    ]
}

fn model_select(
    k: &Kit,
    layer: &mut Vec<El>,
    settings: &Settings,
    state: &AppState,
    tier: Tier,
) -> El {
    let available = model_picker::available(&state.config, &state.models);
    let recommended = recommend(tier, &available);
    let choices = model_picker::choices(&available, recommended.as_ref());
    let picked = state.config.model_for(tier);
    let current = picked.map(|model| model_picker::id_of(&Some(model.clone())));
    // While its key's models are still loading, or once they stopped listing it, the pick
    // isn't among the choices: show its id rather than an empty box.
    let unlisted = picked
        .filter(|model| !choices.iter().any(|choice| choice.is(model)))
        .map(|model| model.model.clone());
    let (key, label, picker) = match tier {
        Tier::Fast => (
            "fast-model",
            tr("Fast model", "Hızlı model"),
            &settings.fast_picker,
        ),
        Tier::Deep => (
            "deep-model",
            tr("Deep model", "Ayrıntılı model"),
            &settings.deep_picker,
        ),
    };
    Select::options(key, choices.iter().map(model_picker::ModelChoice::option))
        .label(label)
        .current(current.as_deref())
        .current_label(unlisted)
        .placeholder(tr("Pick a model", "Model seçin"))
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .open_state(picker, move |settings: &mut Settings| match tier {
            Tier::Fast => &mut settings.fast_picker,
            Tier::Deep => &mut settings.deep_picker,
        })
        .on_choose(move |settings: &mut Settings, id, _| settings.pick_model(tier, id))
        .build(k, layer)
}

fn fallback_select(k: &Kit, layer: &mut Vec<El>, settings: &Settings, state: &AppState) -> El {
    let available = model_picker::available(&state.config, &state.models);
    let mut choices = vec![model_picker::none_choice()];
    choices.extend(model_picker::choices(&available, None));
    let picked = &state.config.fallback_model;
    let current = model_picker::id_of(picked);
    let unlisted = picked
        .as_ref()
        .filter(|model| !choices.iter().any(|choice| choice.is(model)))
        .map(|model| model.model.clone());
    Select::options(
        "fallback-model",
        choices.iter().map(model_picker::ModelChoice::option),
    )
    .label(tr("Fallback model", "Yedek model"))
    .current(Some(&current))
    .current_label(unlisted)
    .appearance(SelectAppearance::Field)
    .fill()
    .match_trigger_width()
    .open_state(&settings.fallback_picker, |settings: &mut Settings| {
        &mut settings.fallback_picker
    })
    .on_choose(|settings: &mut Settings, id, _| settings.pick_fallback(id))
    .build(k, layer)
}

fn effort_control(k: &Kit, key: &str, current: Effort, tier: Tier) -> El {
    let labels = Effort::ALL.map(|effort| match effort {
        Effort::Default => tr("Auto", "Otomatik"),
        Effort::Low => tr("Low", "Düşük"),
        Effort::Medium => tr("Medium", "Orta"),
        Effort::High => tr("High", "Yüksek"),
    });
    let selected = Effort::ALL.iter().position(|effort| *effort == current);
    el().key(key).child(
        SegmentedControl::new(&labels, selected)
            .label(tr("Thinking effort", "Düşünme düzeyi"))
            .fit()
            .on_pick(move |settings: &mut Settings, index, _| {
                if let Some(effort) = Effort::ALL.get(index) {
                    settings.set_effort(tier, *effort);
                }
            })
            .build(k),
    )
}

fn search_details(k: &Kit, settings: &Settings, mode: WebSearchMode) -> El {
    match mode {
        WebSearchMode::Off => ui::padded(
            "search-off",
            ui::hint(
                k,
                tr(
                    "Models answer from what they already know, which can be out of date for new games and patches.",
                    "Modeller mevcut bilgilerine dayanarak yanıt verir. Bu bilgiler yeni oyun ve yamalar için güncel olmayabilir.",
                ),
            ),
        ),
        WebSearchMode::Provider => ui::padded(
            "search-provider",
            Callout::warning()
                .title(tr("The provider bills every search", "Sağlayıcı her arama için ücret alır"))
                .description(tr(
                    "Claude, GPT and Gemini use their provider's search tool. Search fees are separate from token fees. Use SearXNG for other models or for Claude through OpenCode. Cue shows how many searches it used, up to 4 per answer.",
                    "Claude, GPT ve Gemini sağlayıcılarının arama aracını kullanır. Arama ve belirteç ücretleri ayrıdır. Diğer modeller veya OpenCode üzerinden Claude için SearXNG kullanın. Cue yanıt başına en fazla 4 arama yapar ve sayısını gösterir.",
                ))
                .build(k),
        ),
        WebSearchMode::Searxng => {
            let running = matches!(settings.searxng_check, Some(SearxngCheck::Running));
            let check = settings.searxng_check.as_ref().map(|check| match check {
                SearxngCheck::Running => row()
                    .key("check-running")
                    .gap(6.0)
                    .items_center()
                    .child(Spinner::new().size(12.0).build(k))
                    .child(text(tr("Searching…", "Aranıyor…")).font(SMALL).color(k.c.text_muted)),
                SearxngCheck::Passed(count) => ui::paragraph(
                    format!("{count} {}", tr("results from the test search.", "test sonucu bulundu.")),
                    SMALL,
                    k.c.success.fg,
                )
                .key("check-passed")
                .transition(ui::rise()),
                SearxngCheck::Failed(err) => ui::paragraph(
                    format!("{} {err}", tr("Test search failed.", "Test araması başarısız oldu.")),
                    SMALL,
                    k.c.danger.fg,
                )
                .key("check-failed")
                .transition(ui::rise()),
            });
            let address = row()
                .key("searxng-row")
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    el().key("searxng-input")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(
                            TextInput::new(&settings.searxng_input)
                                .width(None)
                                .label(tr("SearXNG address", "SearXNG adresi"))
                                .placeholder(cue_core::search::DEFAULT_SEARXNG_URL)
                                .on_edit(|settings: &mut Settings| &mut settings.searxng_input)
                                .on_submit(|settings: &mut Settings, _| settings.check_searxng())
                                .build(k),
                        ),
                )
                .child(
                    Button::new(tr("Save and test", "Kaydet ve dene"))
                        .variant(ButtonVariant::Outline)
                        .disabled(running)
                        .on_press(Settings::check_searxng)
                        .build(k),
                );
            col()
                .key("search-searxng")
                .w_full()
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .child(ui::labels(
                    k,
                    tr("Your SearXNG address", "SearXNG adresiniz"),
                    Some(
                        tr(
                            "Searches go to the engines your SearXNG instance uses. Choose a model that supports tool calls and enable JSON in search.formats in SearXNG's settings.yml. Cue can search up to 4 times per answer.",
                            "Aramalar SearXNG sunucunuzun kullandığı arama motorlarına gider. Araç çağrılarını destekleyen bir model seçin ve SearXNG settings.yml dosyasında search.formats alanına json ekleyin. Cue yanıt başına en fazla 4 arama yapar.",
                        )
                        .to_owned(),
                    ),
                ))
                .child(address)
                .children(check)
        }
    }
    .transition(ui::rise())
}

fn models_page(
    k: &Kit,
    layer: &mut Vec<El>,
    settings: &Settings,
    state: &AppState,
    setup: &Setup,
) -> Vec<El> {
    let config = &state.config;
    let answers = &config.answers;
    let answer_languages = [
        (AnswerLanguage::Auto, tr("Auto", "Otomatik")),
        (AnswerLanguage::English, "English"),
        (AnswerLanguage::Turkish, "Türkçe"),
    ];
    let answer_language_labels = answer_languages.map(|(_, label)| label);
    let answer_language = ui::setting(
        k,
        "answer-language-row",
        tr("Answer language", "Yanıt dili"),
        Some(
            tr(
                "Auto follows the language of your question.",
                "Otomatik ayarda yanıtlar sorunuzun dilinde gelir.",
            )
            .to_owned(),
        ),
        SegmentedControl::new(
            &answer_language_labels,
            answer_languages
                .iter()
                .position(|(language, _)| *language == answers.language),
        )
        .label(tr("Answer language", "Yanıt dili"))
        .fit()
        .on_pick(move |settings: &mut Settings, index, _| {
            if let Some((language, _)) = answer_languages.get(index) {
                settings.set_answer_language(*language);
            }
        })
        .build(k),
    );
    let hint_level = ui::setting(
        k,
        "hint-level-row",
        tr("Help level", "Yardım düzeyi"),
        Some(
            tr(
                "How much answers give away. You can change it for a game or in the overlay.",
                "Yanıtların çözümün ne kadarını vereceği. Oyuna göre veya oyun panelinde değiştirebilirsiniz.",
            )
            .to_owned(),
        ),
        SegmentedControl::new(
            &HintLevel::ALL.map(hint_level_label),
            HintLevel::ALL
                .iter()
                .position(|level| *level == answers.hint_level),
        )
        .label(tr("Help level", "Yardım düzeyi"))
        .fit()
        .on_pick(|settings: &mut Settings, index, _| {
            if let Some(level) = HintLevel::ALL.get(index) {
                settings.set_hint_level(*level);
            }
        })
        .build(k),
    );
    let models = if setup.has_account {
        ui::card(
            k,
            "models",
            [
                ui::stacked(
                    k,
                    "fast",
                    format!(
                        "{} · {}",
                        tr("Fast", "Hızlı"),
                        hotkeys::pretty(&config.hotkeys.ask)
                    ),
                    Some(
                        tr(
                            "For quick questions about items or where to go.",
                            "Eşyalar veya nereye gideceğiniz hakkında hızlı sorular için.",
                        )
                        .to_owned(),
                    ),
                    model_select(k, layer, settings, state, Tier::Fast),
                ),
                ui::stacked(
                    k,
                    "deep",
                    format!(
                        "{} · {}",
                        tr("Detailed", "Ayrıntılı"),
                        hotkeys::pretty(&config.hotkeys.ask_deep)
                    ),
                    Some(
                        tr(
                            "For strategy, builds and boss fights.",
                            "Strateji, karakter dizilimleri ve boss savaşları için.",
                        )
                        .to_owned(),
                    ),
                    model_select(k, layer, settings, state, Tier::Deep),
                ),
                ui::stacked(
                    k,
                    "fallback",
                    tr("Fallback", "Yedek"),
                    Some(
                        tr(
                            "Cue asks this model if the first one fails before answering. The screenshot and conversation then go to its provider too.",
                            "İlk model yanıt vermeden hata verirse Cue bu modele sorar. Görüntü ve sohbet o zaman bu modelin sağlayıcısına da gönderilir.",
                        )
                        .to_owned(),
                    ),
                    fallback_select(k, layer, settings, state),
                ),
            ],
        )
    } else {
        Callout::warning()
            .title(tr(
                "Connect a provider first",
                "Önce bir sağlayıcı bağlayın",
            ))
            .description(tr(
                "Connect a provider to see its models here.",
                "Modelleri burada görmek için bir sağlayıcı bağlayın.",
            ))
            .action(go_button(
                k,
                tr("Add provider", "Sağlayıcı ekle"),
                ButtonVariant::Contrast,
                Page::Providers,
            ))
            .build(k)
            .key("models")
    };

    let effort = ui::card(
        k,
        "effort",
        [
            ui::setting(
                k,
                "fast-effort-row",
                tr("Quick answers", "Hızlı yanıtlar"),
                None,
                effort_control(k, "fast-effort", answers.fast_effort, Tier::Fast),
            ),
            ui::setting(
                k,
                "deep-effort-row",
                tr("Detailed answers", "Ayrıntılı yanıtlar"),
                None,
                effort_control(k, "deep-effort", answers.deep_effort, Tier::Deep),
            ),
        ],
    );

    let search_modes = [
        (WebSearchMode::Off, tr("Off", "Kapalı")),
        (WebSearchMode::Provider, tr("Provider", "Sağlayıcı")),
        (WebSearchMode::Searxng, "SearXNG"),
    ];
    let labels = search_modes.map(|(_, label)| label);
    let selected = search_modes
        .iter()
        .position(|(mode, _)| *mode == answers.web_search);
    let search = ui::card(
        k,
        "search",
        [
            ui::setting(
                k,
                "search-mode",
                tr("Search the web", "Web'de ara"),
                Some(
                    tr(
                        "For new games, patches and exact numbers.",
                        "Yeni oyunlar, yamalar ve kesin sayılar için.",
                    )
                    .to_owned(),
                ),
                el().key("web-search").child(
                    SegmentedControl::new(&labels, selected)
                        .label(tr("Web search", "Web araması"))
                        .fit()
                        .on_pick(move |settings: &mut Settings, index, _| {
                            if let Some((mode, _)) = search_modes.get(index) {
                                settings.set_web_search(*mode);
                            }
                        })
                        .build(k),
                ),
            ),
            search_details(k, settings, answers.web_search),
        ],
    );

    vec![
        ui::page_header(
            k,
            Page::Models.title(),
            tr("Choose how Cue answers each shortcut.", "Cue'nun her kısayola nasıl yanıt vereceğini seçin."),
        ),
        col()
            .key("models-group")
            .w_full()
            .gap(8.0)
            .child(text(tr("Models", "Modeller")).font(HEADING).color(k.c.text_muted))
            .child(models)
            .child(ui::hint(
                k,
                tr(
                    "You can select any model available through your keys that accepts images.",
                    "Anahtarlarınızla erişebildiğiniz, görsel kabul eden herhangi bir modeli seçebilirsiniz.",
                ),
            )),
        ui::group(
            k,
            "answers-group",
            tr("Answers", "Yanıtlar"),
            ui::card(k, "answers", [hint_level, answer_language]),
        ),
        col()
            .key("effort-group")
            .w_full()
            .gap(8.0)
            .child(text(tr("Thinking effort", "Düşünme düzeyi")).font(HEADING).color(k.c.text_muted))
            .child(effort)
            .child(ui::hint(
                k,
                tr(
                    "Higher effort gives more thorough answers, takes longer and uses more tokens. This setting applies to Claude, GPT and Gemini.",
                    "Daha yüksek düzey daha ayrıntılı yanıtlar verir, daha uzun sürer ve daha fazla belirteç kullanır. Bu ayar Claude, GPT ve Gemini için geçerlidir.",
                ),
            )),
        ui::group(k, "search-group", tr("Web search", "Web araması"), search),
    ]
}

fn games_page(k: &Kit, state: &AppState) -> Vec<El> {
    let config = &state.config;
    let profiles = config.games.iter().map(|game| {
        let mut details = vec![game.app.clone()];
        if let Some(title) = &game.title_contains {
            details.push(format!(
                "{} “{title}”",
                tr("title contains", "başlıkta geçen metin")
            ));
        }
        if game.fast_model.is_some() || game.deep_model.is_some() {
            details.push(tr("custom models", "özel modeller").into());
        }
        if !game.notes.is_empty() {
            details.push(tr("notes", "notlar").into());
        }
        let id = game.id.clone();
        ui::setting(
            k,
            format!("game-{}", game.id),
            game.name.clone(),
            Some(details.join(" · ")),
            Button::new(tr("Edit", "Düzenle"))
                .variant(ButtonVariant::Outline)
                .on_press(move |settings: &mut Settings| {
                    game_editor::edit_profile(&settings.hub, &id)
                })
                .build(k),
        )
        .transition(ui::rise())
    });
    let recent = state
        .recent_windows
        .iter()
        .filter(|recent| config.game_for(&recent.app, &recent.title).is_none())
        .enumerate()
        .map(|(index, recent)| {
            let (app, title) = (recent.app.clone(), recent.title.clone());
            ui::setting(
                k,
                format!("recent-{index}"),
                recent.app.clone(),
                (!recent.title.is_empty()).then(|| recent.title.clone()),
                Button::new(tr("Add profile", "Profil ekle"))
                    .variant(ButtonVariant::Contrast)
                    .on_press(move |settings: &mut Settings| {
                        game_editor::edit_window(&settings.hub, &app, &title)
                    })
                    .build(k),
            )
            .transition(ui::rise())
        })
        .collect::<Vec<_>>();

    let mut page = vec![ui::page_header(
        k,
        Page::Games.title(),
        tr(
            "Use profiles to include your notes and choose models for specific games.",
            "Oyunlara özel notlar ve modeller kullanmak için profil oluşturun.",
        ),
    )];
    if config.games.is_empty() {
        page.push(ui::card(
            k,
            "profiles",
            [ui::empty(
                k,
                "no-games",
                &ui::GAMEPAD,
                tr("No profiles yet", "Henüz profil yok"),
                format!(
                    "{} {} {}",
                    tr("Press", "Oyundayken"),
                    hotkeys::pretty(&config.hotkeys.ask),
                    tr(
                        "in a game to see it here.",
                        "tuşlarına basınca oyun burada görünür."
                    )
                ),
            )],
        ));
    } else {
        page.push(ui::group(
            k,
            "profiles-group",
            tr("Your profiles", "Profilleriniz"),
            ui::card(k, "profiles", profiles),
        ));
    }
    if !recent.is_empty() {
        page.push(ui::group(
            k,
            "recent-group",
            tr("Recent captures", "Son ekran görüntüleri"),
            ui::card(k, "recent", recent),
        ));
    }
    page
}

/// A small copy of the overlay over a stand-in for a game, so a theme and its opacity can
/// be judged without leaving the window.
/// `scale` is the text size setting's, so the mock panel grows and shrinks as the real one does.
fn overlay_preview(
    k: &Kit,
    theme: &OverlayTheme,
    opacity: f32,
    scale: f32,
    style: &cue_core::config::PanelOptions,
) -> El {
    let s = |points: f32| points * scale;
    let panel = col()
        .key("mock-panel")
        .w(s(if style.wide { 260.0 } else { 210.0 }))
        .padding(s(10.0))
        .gap(s(8.0))
        .radius(s(if style.square_corners { 2.0 } else { 9.0 }))
        .fill(theme.background(opacity))
        .border(1.0, theme.border())
        .child(
            row()
                .key("mock-header")
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text("Cue")
                        .font(rune::TextStyle::new(s(11.0), 600.0))
                        .color(theme.text()),
                )
                .child(
                    text(tr("Fast", "Hızlı"))
                        .font(rune::TextStyle::new(s(9.5), 400.0))
                        .color(theme.accent()),
                ),
        )
        .child(
            row().key("mock-question").w_full().justify_end().child(
                el().px(s(8.0))
                    .py(s(4.0))
                    .radius(s(8.0))
                    .fill(theme.accent().alpha(0.2))
                    .child(
                        text(tr("Which way now?", "Şimdi nereye gideyim?"))
                            .font(rune::TextStyle::new(s(10.0), 400.0))
                            .color(theme.text()),
                    ),
            ),
        )
        .child(
            text(tr(
                "Go north. Cross the bridge and take the path on the left.",
                "Kuzeye ilerle. Köprüyü geçince soldaki patikayı takip et.",
            ))
            .key("mock-answer")
            .w_full()
            .wrap()
            .font(rune::TextStyle::new(s(10.0), 400.0))
            .color(theme.text()),
        )
        .child(
            el().key("mock-input")
                .w_full()
                .h(s(22.0))
                .radius(s(6.0))
                .fill(theme.text().alpha(0.07))
                .border(1.0, theme.accent().alpha(0.7))
                .px(s(6.0))
                .center()
                .child(
                    text(tr("Ask a follow-up…", "Devamını sor…"))
                        .font(rune::TextStyle::new(s(9.5), 400.0))
                        .color(theme.muted()),
                ),
        );
    let panel = if style.performance {
        panel
    } else {
        panel.shadow(6.0, 16.0, Color::BLACK.alpha(0.3))
    };
    // A sky, a sun and two hills: enough going on behind the panel to show how much of the
    // game a given opacity lets through.
    el().key("preview")
        .w_full()
        // Tall enough for the panel at the largest text size.
        .h(200.0)
        .radius(10.0)
        .clip_rounded(10.0)
        .border(1.0, k.c.border_muted)
        .gradient(themes::rgb(0x2b4a6f), themes::rgb(0x9a6a4f))
        .child(
            el().key("sun")
                .absolute(286.0, 20.0)
                .size(64.0, 64.0)
                .radius(32.0)
                .fill(themes::rgb(0xffd98a)),
        )
        .child(
            el().key("hill-back")
                .absolute(-40.0, 104.0)
                .size(420.0, 200.0)
                .radius(100.0)
                .fill(themes::rgb(0x3d6b52)),
        )
        .child(
            el().key("hill-front")
                .absolute(230.0, 124.0)
                .size(460.0, 200.0)
                .radius(100.0)
                .fill(themes::rgb(0x24483a)),
        )
        .child(
            row()
                .key("mock-overlay")
                .w_full()
                .h_full()
                .padding(14.0)
                .justify_end()
                .items_start()
                .child(panel),
        )
}

fn text_size_control(k: &Kit, current: TextSize) -> El {
    let labels = TextSize::ALL.map(text_size_label);
    let selected = TextSize::ALL.iter().position(|size| *size == current);
    SegmentedControl::new(&labels, selected)
        .label(tr("Overlay text size", "Oyun panelinin yazı boyutu"))
        .fit()
        .on_pick(|settings: &mut Settings, index, _| {
            if let Some(size) = TextSize::ALL.get(index) {
                settings.set_text_size(*size);
            }
        })
        .build(k)
}

fn accent_picker(k: &Kit, config: &Config) -> El {
    let base = themes::find(&config.overlay.theme);
    let options = [
        ("", tr("Theme default", "Temaya göre")),
        ("sky", tr("Sky", "Gök mavisi")),
        ("mint", tr("Mint", "Nane")),
        ("gold", tr("Gold", "Altın")),
        ("rose", tr("Rose", "Gül")),
        ("lilac", tr("Lilac", "Leylak")),
    ];
    let current = options
        .iter()
        .find(|(id, _)| *id == config.panel.accent)
        .copied()
        .unwrap_or(options[0]);
    let dots = options.into_iter().map(|(id, name)| {
        let selected = current.0 == id;
        let accent = base.with_accent(id).accent();
        el().key(format!("accent-{id}"))
            .role("button")
            .label(name)
            .size(26.0, 26.0)
            .radius(13.0)
            .center()
            .focusable(true)
            .focus_ring(2.0, 2.0, accent)
            .cursor(Cursor::Pointer)
            .border(1.5, if selected { accent } else { k.c.border_muted })
            .on_press(move |settings: &mut Settings| {
                settings.edit_panel(|panel| panel.accent = id.into())
            })
            .child(el().size(16.0, 16.0).radius(8.0).fill(accent))
    });
    ui::setting(
        k,
        "accent",
        tr("Accent color", "Vurgu rengi"),
        Some(current.1.into()),
        row().gap(6.0).items_center().children(dots),
    )
}

fn overlay_page(k: &Kit, state: &AppState) -> Vec<El> {
    let config = &state.config;
    let overlay = &config.overlay;
    let current = themes::find(&overlay.theme).with_accent(&config.panel.accent);
    let percent = (overlay.opacity() * 100.0).round();
    let swatches = THEMES.iter().map(|theme| {
        let selected = theme.id == current.id;
        row()
            .key(format!("theme-{}", theme.id))
            .role("button")
            .label(theme.label())
            .focusable(true)
            .items_center()
            .gap(8.0)
            .px(12.0)
            .py(8.0)
            .radius(8.0)
            .border(
                2.0,
                if selected {
                    theme.accent()
                } else {
                    Color::WHITE.alpha(0.12)
                },
            )
            .fill(theme.swatch())
            .cursor(Cursor::Pointer)
            .press_scale(0.97)
            .on_press(move |settings: &mut Settings, tx: &mut Tx| settings.set_theme(theme.id, tx))
            .child(el().size(12.0, 12.0).radius(6.0).fill(theme.accent()))
            .child(text(theme.label()).font(BODY).color(theme.text()))
    });
    let look = ui::card(
        k,
        "look",
        [
            ui::stacked(
                k,
                "theme-row",
                tr("Theme", "Tema"),
                None,
                row()
                    .key("themes")
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .children(swatches),
            ),
            accent_picker(k, config),
            ui::setting(k, "panel-width", tr("Panel width", "Panel genişliği"), None,
                SegmentedControl::new(&[tr("Standard", "Standart"),tr("Wide", "Geniş")], Some(usize::from(config.panel.wide)))
                    .label(tr("Panel width", "Panel genişliği")).fit()
                    .on_pick(|settings: &mut Settings, index, _| settings.edit_panel(|panel| panel.wide = index == 1)).build(k)),
            ui::setting(k, "panel-radius", tr("Corners","Köşeler"), None,
                SegmentedControl::new(&[tr("Rounded","Yuvarlak"),tr("Square","Köşeli")], Some(usize::from(config.panel.square_corners)))
                    .label(tr("Corners","Köşeler")).fit()
                    .on_pick(|settings: &mut Settings, index, _| settings.edit_panel(|panel| panel.square_corners = index == 1)).build(k)),
            ui::stacked(
                k,
                "opacity-row",
                format!("{} · {percent}%", tr("Background opacity", "Arka plan opaklığı")),
                Some(tr("Lower opacity makes more of the game visible.", "Opaklığı düşürünce oyun panelin arkasından daha çok görünür.").to_owned()),
                Slider::new("opacity", overlay.opacity())
                    .range(OverlaySettings::MIN_OPACITY..=1.0)
                    .step(0.05)
                    .label(tr("Overlay background opacity", "Oyun paneli arka plan opaklığı"))
                    .hide_label()
                    .fill()
                    .on_change(|settings: &mut Settings, opacity, done| {
                        settings.set_opacity(opacity, done)
                    })
                    .build(k),
            ),
            ui::stacked(
                k,
                "text-size-row",
                tr("Text size", "Yazı boyutu"),
                Some(
                    tr(
                        "Changes the size of the panel and its text relative to your system settings.",
                        "Paneli ve yazıyı sistem ayarlarınıza göre ölçekler.",
                    )
                        .to_owned(),
                ),
                text_size_control(k, overlay.text_size),
            ),
        ],
    );
    let behaviour = ui::card(
        k,
        "behaviour",
        [
            ui::setting(k, "performance", tr("Performance mode","Performans modu"),
                Some(tr("Limit new captures to 1280 px, group streamed text and turn off panel shadows. Small text may be harder to read.",
                "Yeni görüntülerin uzun kenarını 1280 pikselle sınırlar, yanıtı gruplar halinde gösterir ve gölgeyi kapatır. Küçük yazıları okumak zorlaşabilir.").into()),
                Switch::new(config.panel.performance).label(tr("Performance mode","Performans modu")).hide_label()
                    .on_toggle(|settings: &mut Settings| settings.edit_panel(|panel| panel.performance = !panel.performance)).build(k)),
            ui::setting(
                k,
                "compact",
                tr("Shrink the panel when returning to the game", "Oyuna dönünce paneli küçült"),
                Some(
                    tr(
                        "Leaves a small panel over the game. Use your shortcut to reopen the answer.",
                        "Oyunun üzerinde küçük bir panel kalır. Yanıtı yeniden açmak için kısayolu kullanın.",
                    )
                    .to_owned(),
                ),
                Switch::new(overlay.compact)
                    .label(tr("Shrink the panel when returning to the game", "Oyuna dönünce paneli küçült"))
                    .hide_label()
                    .on_toggle(Settings::toggle_compact)
                    .build(k),
            ),
            ui::setting(
                k,
                "click-through",
                tr("Let clicks pass through", "Tıklamaları oyuna ilet"),
                Some(
                    tr(
                        "Sends clicks to the game while you play. The panel takes clicks while you ask a question.",
                        "Oynarken tıklamalar oyuna iletilir. Soru sorarken panel tıklamaları alır.",
                    )
                        .to_owned(),
                ),
                Switch::new(state.overlay_click_through)
                    .label(tr("Let clicks pass through the overlay", "Tıklamaları panelden oyuna ilet"))
                    .hide_label()
                    .on_toggle(|settings: &mut Settings| {
                        settings.hub.overlay().update(|overlay, _| {
                            let enabled = !overlay.click_through();
                            overlay.set_click_through(enabled);
                        })
                    })
                    .build(k),
            ),
            ui::setting(
                k,
                "show-overlay",
                tr("Show overlay", "Paneli göster"),
                Some(tr("See where the panel sits on your screen.", "Panelin ekrandaki konumunu görün.").to_owned()),
                Button::new(tr("Show", "Göster"))
                    .variant(ButtonVariant::Outline)
                    .on_press(Settings::show_overlay)
                    .build(k),
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            Page::Overlay.title(),
            tr(
                "Drag the top of the panel to move it. Cue remembers its position.",
                "Paneli üst kısmından tutup sürükleyin. Cue konumunu kaydeder.",
            ),
        ),
        overlay_preview(
            k,
            &current,
            overlay.opacity(),
            overlay.text_size.scale(),
            &config.panel,
        ),
        ui::group(k, "look-group", tr("Appearance", "Görünüm"), look),
        ui::group(k, "behaviour-group", tr("Behaviour", "Davranış"), behaviour),
    ]
}

fn recorder(k: &Kit, settings: &Settings, index: usize, key: &str, label: &str) -> El {
    let press = PRESSES[index];
    ShortcutRecorder::new(
        key,
        &settings.recorders[index],
        move |settings: &mut Settings| &mut settings.recorders[index],
    )
    .label(label)
    .width(220.0)
    .on_change(move |settings: &mut Settings, shortcut, _| settings.change_hotkey(press, shortcut))
    .error_message(shortcut_recording_error)
    .build(k)
}

fn shortcut_recording_error(err: &ShortcutError, shortcut: Option<&Shortcut>) -> String {
    let message = match (err, shortcut) {
        (ShortcutError::NotRunning, _) => tr(
            "Cue isn't listening for shortcuts yet.",
            "Cue henüz kısayolları dinlemiyor.",
        ),
        (ShortcutError::InvalidAccelerator(_), Some(shortcut))
            if shortcut.require_modifier().is_err() =>
        {
            tr(
                "Add a modifier or choose an F key.",
                "Ctrl, Alt veya Cmd ekleyin ya da bir F tuşu seçin.",
            )
        }
        (ShortcutError::InvalidAccelerator(_), _) => tr(
            "That key can't be part of a shortcut.",
            "Bu tuş kısayolda kullanılamaz.",
        ),
        (_, None) => tr(
            "This shortcut is required. Record different keys to change it.",
            "Bu kısayol zorunlu. Değiştirmek için farklı tuşlar kaydedin.",
        ),
        (ShortcutError::Conflict, _) => tr(
            "This shortcut is already in use.",
            "Bu kısayol zaten kullanımda.",
        ),
        (ShortcutError::Unsupported, _) => tr(
            "This desktop doesn't support global shortcuts.",
            "Bu masaüstü genel kısayolları desteklemiyor.",
        ),
        (ShortcutError::PermissionDenied, _) => tr(
            "Permission to use this shortcut was denied.",
            "Bu kısayolu kullanma izni reddedildi.",
        ),
        _ => tr("Couldn't register this shortcut.", "Kısayol atanamadı."),
    };
    message.to_owned()
}

fn shortcuts_page(k: &Kit, settings: &Settings) -> Vec<El> {
    let rows = [
        (
            "ask-hotkey",
            tr("Quick answer", "Hızlı yanıt"),
            tr(
                "Captures the game and uses the fast model.",
                "Oyunun ekran görüntüsünü alır ve hızlı modeli kullanır.",
            ),
        ),
        (
            "ask-deep-hotkey",
            tr("Detailed answer", "Ayrıntılı yanıt"),
            tr(
                "Captures the game and uses the detailed model.",
                "Oyunun ekran görüntüsünü alır ve ayrıntılı modeli kullanır.",
            ),
        ),
        (
            "show-hotkey",
            tr("Reopen the last answer", "Son yanıtı yeniden aç"),
            tr(
                "Reuses the previous capture. Optional.",
                "Önceki ekran görüntüsünü kullanır. İsteğe bağlıdır.",
            ),
        ),
    ];
    let recorders = rows
        .into_iter()
        .enumerate()
        .map(|(index, (key, title, detail))| {
            ui::setting(
                k,
                format!("{key}-row"),
                title,
                Some(detail.to_owned()),
                recorder(k, settings, index, key, title),
            )
        });
    let problems = (!settings.hotkey_problems.is_empty()).then(|| {
        let list = settings
            .hotkey_problems
            .iter()
            .map(|(_, problem)| problem.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Callout::danger()
            .title(tr(
                "Some shortcuts are unavailable",
                "Bazı kısayollar kullanılamıyor",
            ))
            .description(format!(
                "{list}\n{}",
                tr(
                    "Record different keys below.",
                    "Aşağıdan farklı tuşlar kaydedin."
                )
            ))
            .build(k)
            .key("hotkey-problems")
            .transition(ui::rise())
    });

    let mut page = vec![ui::page_header(
        k,
        Page::Shortcuts.title(),
        tr(
            "Shortcuts work while the game has focus. To change one, click it and press the new keys.",
            "Kısayollar oyun odaktayken çalışır. Değiştirmek istediğiniz kısayola tıklayıp yeni tuşlara basın.",
        ),
    )];
    page.extend(problems);
    page.push(ui::card(k, "recorders", recorders));
    page.push(ui::hint(
        k,
        tr(
            "Use Ctrl, Alt or Cmd, or an F key. Esc cancels recording. Backspace clears an optional shortcut.",
            "Ctrl, Alt veya Cmd ile bir tuş kullanın ya da bir F tuşu seçin. Esc kaydı iptal eder. Geri silme tuşu isteğe bağlı kısayolu temizler.",
        ),
    ));
    page.push(
        row().key("hotkey-actions").child(
            Button::new(tr("Reset to defaults", "Varsayılanlara dön"))
                .variant(ButtonVariant::Outline)
                .on_press(Settings::reset_hotkeys)
                .build(k),
        ),
    );
    page
}

/// Installs the release, or opens its download page when this copy can't update itself.
fn update_button(k: &Kit, release: &Release, blocked: bool) -> El {
    if blocked {
        return Button::new(
            tr("Download Cue {version}", "Cue {version} sürümünü indir")
                .replace("{version}", &release.version),
        )
        .variant(ButtonVariant::Contrast)
        .on_press(|settings: &mut Settings, tx: &mut Tx| settings.open_url(RELEASES_URL, tx))
        .build(k);
    }
    let label = tr("Update to {version}", "{version} sürümüne güncelle")
        .replace("{version}", &release.version);
    let release = release.clone();
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .on_press(move |settings: &mut Settings| updates::install(release.clone(), &settings.hub))
        .build(k)
}

/// The notice over every page while a newer version is waiting or installing.
fn update_banner(k: &Kit, status: &UpdateStatus) -> Option<El> {
    let blocker = update::install_blocker();
    let callout = match status {
        UpdateStatus::Available(release) => {
            let notes_url = release.notes_url.clone();
            let description = match blocker {
                Some(reason) => format!(
                    "{reason} {}",
                    tr(
                        "You can download the new version from GitHub.",
                        "Yeni sürümü GitHub'dan indirebilirsiniz.",
                    ),
                ),
                None => format!(
                    "{} {}.",
                    tr("Your version is", "Mevcut sürüm:"),
                    update::CURRENT_VERSION
                ),
            };
            Callout::info()
                .title(format!(
                    "Cue {} {}",
                    release.version,
                    tr("is available", "yayınlandı")
                ))
                .description(description)
                .action(update_button(k, release, blocker.is_some()))
                .action(
                    Button::new(tr("What's new", "Yenilikler"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |settings: &mut Settings, tx: &mut Tx| {
                            settings.open_url(&notes_url, tx)
                        })
                        .build(k),
                )
        }
        UpdateStatus::Installing(release) => Callout::info()
            .leading(Spinner::new().size(14.0).build(k))
            .title(
                tr("Installing Cue {version}…", "Cue {version} yükleniyor…")
                    .replace("{version}", &release.version),
            ),
        UpdateStatus::Restarting(release) => Callout::success().title(format!(
            "Cue {} {}",
            release.version,
            tr(
                "is installed. Restarting…",
                "yüklendi. Yeniden başlatılıyor…"
            )
        )),
        UpdateStatus::Failed {
            release: Some(release),
            error,
        } => Callout::danger()
            .title(tr("The update didn't install", "Güncelleme yüklenemedi"))
            .description(error.clone())
            .action(update_button(k, release, blocker.is_some())),
        _ => return None,
    };
    Some(callout.build(k).key("update-banner").transition(ui::rise()))
}

fn about_page(k: &Kit, state: &AppState) -> Vec<El> {
    let settings = state.config.updates;
    let (status, status_color) = match &state.update {
        UpdateStatus::Checking => (
            tr("Checking for updates…", "Güncellemeler denetleniyor…").to_owned(),
            k.c.text_muted,
        ),
        UpdateStatus::UpToDate => (
            tr(
                "You have the latest version.",
                "En yeni sürümü kullanıyorsunuz.",
            )
            .to_owned(),
            k.c.success.fg,
        ),
        UpdateStatus::Failed {
            release: None,
            error,
        } => (
            format!(
                "{} {error}",
                tr(
                    "Couldn't check for updates.",
                    "Güncellemeler denetlenemedi."
                )
            ),
            k.c.danger.fg,
        ),
        UpdateStatus::Available(release) => (
            format!(
                "Cue {} {}.",
                release.version,
                tr("is available", "yayınlandı")
            ),
            k.c.info.fg,
        ),
        _ => (
            tr(
                "Cue checks GitHub for new releases.",
                "Cue yeni sürümleri GitHub üzerinden denetler.",
            )
            .to_owned(),
            k.c.text_muted,
        ),
    };
    let busy = state.update.busy();
    let blocker = update::install_blocker();
    let check = if busy {
        row()
            .key("checking")
            .h(28.0)
            .px(8.0)
            .items_center()
            .child(Spinner::new().size(14.0).build(k))
    } else {
        row().key("check").child(
            Button::new(tr("Check now", "Şimdi denetle"))
                .variant(ButtonVariant::Outline)
                .on_press(|settings: &mut Settings| updates::check(false, &settings.hub))
                .build(k),
        )
    };

    let version = row()
        .key("version")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(16.0)
        .items_center()
        .child(
            col()
                .key("about")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(format!("Cue {}", update::CURRENT_VERSION))
                        .font(BODY)
                        .color(k.c.text_base),
                )
                .child(ui::paragraph(status, SMALL, status_color).key("status")),
        )
        .child(check);
    let updates = ui::card(
        k,
        "updates",
        [
            version,
            ui::setting(
                k,
                "check-on-startup",
                tr("Check when Cue starts", "Cue açıldığında denetle"),
                None,
                Switch::new(settings.checks_on_startup())
                    .label(tr(
                        "Check for updates when Cue starts",
                        "Cue açıldığında güncellemeleri denetle",
                    ))
                    .hide_label()
                    .disabled(settings.install_automatically)
                    .on_toggle(|settings: &mut Settings| {
                        settings.set_update_settings(|updates| {
                            updates.check_on_startup = !updates.checks_on_startup()
                        })
                    })
                    .build(k),
            ),
            ui::setting(
                k,
                "install-automatically",
                tr(
                    "Install updates automatically",
                    "Güncellemeleri otomatik yükle",
                ),
                Some(match blocker {
                    Some(reason) => {
                        format!(
                            "{reason} {}",
                            tr(
                                "You can download new versions from GitHub.",
                                "Yeni sürümleri GitHub'dan indirebilirsiniz."
                            )
                        )
                    }
                    None => tr(
                        "When Cue starts, it downloads the new version, verifies it and restarts.",
                        "Cue açıldığında yeni sürümü indirir, doğrular ve yeniden başlar.",
                    )
                    .to_owned(),
                }),
                Switch::new(settings.install_automatically)
                    .label(tr(
                        "Install updates automatically when Cue starts",
                        "Cue açıldığında güncellemeleri otomatik yükle",
                    ))
                    .hide_label()
                    // Still lets it be turned off, which also frees "check when Cue starts".
                    .disabled(blocker.is_some() && !settings.install_automatically)
                    .on_toggle(|settings: &mut Settings| {
                        settings.set_update_settings(|updates| {
                            updates.install_automatically = !updates.install_automatically
                        })
                    })
                    .build(k),
            ),
        ],
    );

    let dir = Config::log_dir();
    let location = dir.as_ref().map_or_else(
        || {
            tr(
                "This system has no log directory.",
                "Bu sistemde günlük klasörü yok.",
            )
            .to_owned()
        },
        |dir| {
            format!(
                "{} {}",
                tr(
                    "Kept for one week in",
                    "Bir hafta süreyle saklandığı klasör"
                ),
                dir.display()
            )
        },
    );
    let logs = ui::setting(
        k,
        "logs",
        tr("Logs", "Günlükler"),
        Some(location),
        match dir {
            Some(dir) => Button::new(tr("Open folder", "Klasörü aç"))
                .variant(ButtonVariant::Outline)
                .on_press(move |settings: &mut Settings, tx: &mut Tx| {
                    // The folder only exists once something has been logged.
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(err) = tx.open_path(&dir) {
                        settings.tell(Notice::Error(format!(
                            "{} {err}",
                            tr("Couldn't open the log folder.", "Günlük klasörü açılamadı.")
                        )));
                    }
                })
                .build(k),
            None => el(),
        },
    );
    let help = ui::card(
        k,
        "help",
        [
            logs,
            ui::setting(
                k,
                "report",
                tr("Report an issue", "Sorun bildir"),
                Some(
                    tr(
                        "Attach the latest log to your report. Logs omit API keys, screenshots, questions, answers and window titles.",
                        "Son günlüğü bildiriminize ekleyin. Günlükler API anahtarlarını, ekran görüntülerini, soruları, yanıtları ve pencere başlıklarını içermez.",
                    )
                        .to_owned(),
                ),
                Button::new(tr("Report a bug", "Hata bildir"))
                    .variant(ButtonVariant::Outline)
                    .on_press(|settings: &mut Settings, tx: &mut Tx| {
                        settings.open_url(BUG_REPORT_URL, tx)
                    })
                    .build(k),
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            Page::About.title(),
            tr(
                "Cue is open source. Your questions go directly to your chosen provider.",
                "Cue açık kaynaklıdır. Sorularınız doğrudan seçtiğiniz sağlayıcıya gider.",
            ),
        ),
        ui::group(k, "updates-group", tr("Updates", "Güncellemeler"), updates),
        ui::group(
            k,
            "help-group",
            tr("Troubleshooting", "Sorun giderme"),
            help,
        ),
    ]
}

pub fn view(settings: &Settings, cx: &mut Cx<Settings>) -> El {
    let titlebar_space = ui::titlebar_space(cx.titlebar_inset());
    let k = themes::window_kit();
    let k = &*k;
    let mut layer = Vec::new();
    let state = settings.hub.state();
    let config = &state.config;
    let setup = Setup::of(&state);

    let sections = match settings.page {
        Page::Start => start_page(k, &state, &setup),
        Page::Providers => providers_page(k, &mut layer, settings, config),
        Page::Models => models_page(k, &mut layer, settings, &state, &setup),
        Page::Games => games_page(k, &state),
        Page::History => history::page(k, settings, &state),
        Page::Overlay => overlay_page(k, &state),
        Page::Shortcuts => shortcuts_page(k, settings),
        Page::Usage => usage::page(k, &mut layer, settings, &state),
        Page::About => about_page(k, &state),
    };
    let scroll = col()
        .key(
            if settings.page == Page::History && settings.history_view.reading() {
                "reader-scroll"
            } else {
                "scroll"
            },
        )
        .w_full()
        .h_full()
        .px(28.0)
        .pt(8.0)
        .pb(28.0)
        .gap(if matches!(settings.page, Page::Usage) {
            14.0
        } else {
            20.0
        })
        .scroll(ScrollSpec::default())
        .children(sections);
    // Keyed by its page, so going to another one mounts a new page, which rises in.
    let page = el()
        .key(format!("page-{}", settings.page.key()))
        .w_full()
        .h_full()
        .transition(ui::rise())
        // The old page goes at once: two pages of text fading through each other is a smear.
        .transition_motion(tok::motion::SNAP, Anim::INSTANT)
        .child(k.scroll_bar(scroll));

    let notice = settings.notice.as_ref().map(|(id, notice)| {
        notice
            .callout()
            .on_close(|settings: &mut Settings| settings.notice = None)
            .build(k)
            .key(format!("notice-{id}"))
            .transition(ui::rise())
    });
    let banners = col()
        .key("banners")
        .w_full()
        .px(28.0)
        .pt(20.0)
        .gap(8.0)
        .children(update_banner(k, &state.update))
        .children(notice);

    let content = col()
        .key("content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .pt(titlebar_space)
        .child(banners)
        .child(
            el().key("pages")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(page),
        );
    let window = row()
        .key("window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(sidebar(k, settings, &state, &setup, titlebar_space))
        .child(content);
    rune_kit::root(window, layer)
}

/// The settings window's own description: its title, size and view.
pub fn spec() -> AppSpec<Settings> {
    AppSpec {
        min_size: Some((680.0, 480.0)),
        // One per page, for headless snapshots: `cue --snap out.png --scene shortcuts`.
        scenes: &[
            ("start", |settings: &mut Settings| {
                settings.page = Page::Start
            }),
            ("home", home_scene),
            ("providers", |settings: &mut Settings| {
                settings.page = Page::Providers
            }),
            ("models", |settings: &mut Settings| {
                settings.page = Page::Models
            }),
            ("games", |settings: &mut Settings| {
                settings.page = Page::Games
            }),
            ("overlay", |settings: &mut Settings| {
                settings.page = Page::Overlay
            }),
            ("shortcuts", |settings: &mut Settings| {
                settings.page = Page::Shortcuts
            }),
            ("usage", usage::scene),
            ("history", history::scene),
            ("history-search", history::search_scene),
            ("history-empty", |settings: &mut Settings| {
                settings.page = Page::History
            }),
            ("history-reader", history::reader_scene),
            ("custom", |settings: &mut Settings| {
                settings.page = Page::Overlay;
                let mut state = settings.hub.state();
                state.config.panel.accent = "mint".into();
                state.config.panel.wide = true;
                state.config.panel.performance = true;
                state.config.overlay.theme = "ocean".into();
            }),
            ("usage-empty", |settings: &mut Settings| {
                settings.page = Page::Usage
            }),
            ("evren", |settings: &mut Settings| {
                settings.page = Page::Providers;
                settings.new_kind = ProviderKind::Evren;
            }),
            ("evren-ready", |settings: &mut Settings| {
                settings.page = Page::Providers;
                settings.new_kind = ProviderKind::Evren;
                let id = "evren-preview".to_owned();
                let mut state = settings.hub.state();
                state.config.accounts.push(ProviderAccount {
                    id: id.clone(),
                    kind: ProviderKind::Evren,
                    label: None,
                    base_url: None,
                });
                state.models.insert(
                    id.clone(),
                    vec![ModelInfo {
                        id: "qwen3-vl-30b".into(),
                        display_name: None,
                        vision: Some(true),
                    }],
                );
                settings.model_status.insert(id, ModelStatus::Loaded(1));
            }),
            ("ollama", |settings: &mut Settings| {
                settings.page = Page::Providers;
                settings.new_kind = ProviderKind::Ollama;
            }),
            ("about", |settings: &mut Settings| {
                settings.page = Page::About
            }),
        ],
        ..AppSpec::new("Cue", (800.0, 640.0), detached, view)
    }
}

/// A configured Home preview that never loads models or writes settings.
fn home_scene(settings: &mut Settings) {
    use cue_core::{GameProfile, ModelRef};

    settings.page = Page::Start;
    let mut state = settings.hub.state();
    let account = ProviderAccount {
        id: "preview-account".into(),
        kind: ProviderKind::Anthropic,
        label: None,
        base_url: None,
    };
    let model = |id: &str| ModelRef {
        account_id: account.id.clone(),
        model: id.into(),
    };
    let config = &mut state.config;
    config.fast_model = Some(model("claude-haiku"));
    config.deep_model = Some(model("claude-sonnet"));
    config.games.push(GameProfile {
        name: "Dota 2".into(),
        ..GameProfile::for_window("dota2.exe", "Dota 2")
    });
    config.has_answered = true;
    state.models.insert(
        account.id.clone(),
        [
            ("claude-haiku", "Claude Haiku"),
            ("claude-sonnet", "Claude Sonnet"),
        ]
        .into_iter()
        .map(|(id, name)| ModelInfo {
            id: id.into(),
            display_name: Some(name.into()),
            vision: Some(true),
        })
        .collect(),
    );
    state.config.accounts.push(account);
    state.remember_window("dota2.exe", "Dota 2");
}

/// Settings that aren't connected to the other windows. `main` always supplies the real
/// state, so this only stands in where Rune wants a way to make one.
fn detached() -> Settings {
    Settings::new(Hub::new(AppState::in_memory()))
}
