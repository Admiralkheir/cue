//! The settings window: a sidebar of pages for provider keys, models, game profiles, the
//! overlay's look, shortcuts and updates.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cue_core::providers;
use cue_core::search::SearxNg;
use cue_core::update::{self, Release};
use cue_core::{
    Config, Effort, Hotkeys, ModelInfo, OverlaySettings, ProviderAccount, ProviderKind, TextSize,
    Tier, UpdateSettings, WebSearchMode, recommend, secrets,
};
use rune::{
    Anim, AppSpec, Color, Cursor, Cx, El, Icon, ScrollSpec, Shortcut, ShortcutError, TextEdit,
    Transition, Tx, col, el, icon, row, text, tok,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, IconButton, Kit, SegmentedControl, Select,
    SelectAppearance, SelectOption, SelectState, ShortcutRecorder, ShortcutRecorderState, Slider,
    Spinner, Switch, TextInput, glyphs, shortcut_error_message,
};

use crate::app_state::{AppState, Hub};
use crate::hotkeys::{self, HotkeyService, Press};
use crate::themes::{self, OverlayTheme, THEMES};
use crate::ui::{self, BODY, HEADING, Notice, SMALL};
use crate::updates::{self, UpdateStatus};
use crate::{game_editor, model_picker, overlay};

const BUG_REPORT_URL: &str =
    "https://github.com/Admiralkheir/cue/issues/new?template=bug_report.yml";
const RELEASES_URL: &str = "https://github.com/Admiralkheir/cue/releases/latest";
const MODEL_PLACEHOLDER: &str = "Pick a model";
/// How long a notice that only confirms something stays up.
const NOTICE_STAYS: Duration = Duration::from_secs(6);

/// The pages of the window, in the sidebar's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Start,
    Providers,
    Models,
    Games,
    Overlay,
    Shortcuts,
    About,
}

impl Page {
    const ALL: [Page; 7] = [
        Page::Start,
        Page::Providers,
        Page::Models,
        Page::Games,
        Page::Overlay,
        Page::Shortcuts,
        Page::About,
    ];

    /// Also the page's name in headless snapshots: `--scene providers`.
    fn key(self) -> &'static str {
        match self {
            Page::Start => "start",
            Page::Providers => "providers",
            Page::Models => "models",
            Page::Games => "games",
            Page::Overlay => "overlay",
            Page::Shortcuts => "shortcuts",
            Page::About => "about",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Start => "Get started",
            Page::Providers => "Providers",
            Page::Models => "Models & answers",
            Page::Games => "Games",
            Page::Overlay => "Overlay",
            Page::Shortcuts => "Shortcuts",
            Page::About => "About",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Page::Start => &ui::HOME,
            Page::Providers => &ui::KEY,
            Page::Models => &glyphs::SPARKLE,
            Page::Games => &ui::GAMEPAD,
            Page::Overlay => &ui::PANEL,
            Page::Shortcuts => &glyphs::KEYBOARD,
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
    /// One recorder per entry of [`PRESSES`].
    recorders: [ShortcutRecorderState; 3],
    /// Shortcuts that couldn't be registered, with why.
    hotkey_problems: Vec<(Press, String)>,
    searxng_input: TextEdit,
    searxng_check: Option<SearxngCheck>,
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
            recorders: recorders(&hotkeys),
            hotkey_problems: Vec::new(),
            searxng_input: TextEdit::new(searxng_url),
            searxng_check: None,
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
                "Some shortcuts couldn't be registered. Pick other keys under Shortcuts.".into(),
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
            self.tell(Notice::Error(format!("Couldn't save settings: {err:#}")));
        }
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.removing = None;
    }

    fn load_models(&mut self, account: ProviderAccount) {
        self.model_status
            .insert(account.id.clone(), ModelStatus::Loading);
        let settings = self.hub.settings().clone();
        in_background("cue-list-models", move || {
            let id = account.id.clone();
            let result: Result<Vec<ModelInfo>, String> = secrets::api_key(&account.id)
                .map_err(|err| err.to_string())
                .and_then(|key| providers::connect(&account, key).map_err(|err| err.to_string()))
                .and_then(|provider| provider.list_models().map_err(|err| err.to_string()));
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
            Err(err) => {
                tracing::warn!(account = %id, "couldn't list models: {err}");
                ModelStatus::Failed(err)
            }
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
                "Cue picked the recommended fast model. None of your keys has a stronger model \
                 that takes images, so deep answers use it too. Change either under Models."
                    .into(),
            ),
            Ok(false) => Notice::Info(
                "Cue picked the recommended models. Change them anytime under Models.".into(),
            ),
            Err(err) => Notice::Error(format!("Couldn't save settings: {err:#}")),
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

    fn add_account(&mut self) {
        if self.adding_key {
            return;
        }
        let kind = self.new_kind;
        let key = self.key_input.text.trim().to_owned();
        if kind.needs_api_key() && key.is_empty() {
            self.tell(Notice::Error(format!(
                "Paste your {} API key first.",
                kind.display_name()
            )));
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
        self.adding_key = true;
        let settings = self.hub.settings().clone();
        in_background("cue-store-key", move || {
            let stored = if key.is_empty() {
                Ok(())
            } else {
                secrets::set_api_key(&account.id, &key).map_err(|err| err.to_string())
            };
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
            self.tell(Notice::Error(format!("Couldn't store the key: {err}")));
            return;
        }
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
        {
            let mut state = self.hub.state();
            state.config.forget_account(id);
            state.models.remove(id);
        }
        self.save_now();
        self.model_status.remove(id);

        let id = id.to_owned();
        in_background("cue-delete-key", move || {
            if let Err(err) = secrets::delete_api_key(&id) {
                tracing::error!(account = %id, "couldn't delete the key: {err}");
            }
        });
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
                "The shortcuts are back to their defaults.".into(),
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
            self.tell(Notice::Error(format!("Couldn't open {url}: {err}")));
        }
    }

    fn show_overlay(&mut self) {
        self.hub.overlay().update(|overlay, tx| overlay.show(tx));
    }
}

/// How far along the player is in getting Cue to answer.
struct Setup {
    has_key: bool,
    has_models: bool,
    has_asked: bool,
}

impl Setup {
    fn of(state: &AppState) -> Self {
        let config = &state.config;
        Self {
            has_key: !config.accounts.is_empty(),
            has_models: config.fast_model.is_some() && config.deep_model.is_some(),
            has_asked: !state.recent_windows.is_empty(),
        }
    }

    fn ready(&self) -> bool {
        self.has_key && self.has_models
    }

    /// Whether `page` has something the player still has to do.
    fn needs(&self, page: Page) -> bool {
        match page {
            Page::Providers => !self.has_key,
            Page::Models => self.has_key && !self.has_models,
            _ => false,
        }
    }
}

fn dot(color: Color) -> El {
    el().size(8.0, 8.0).radius(4.0).fill(color)
}

fn nav_row(k: &Kit, page: Page, selected: bool, attention: bool) -> El {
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
            .fill(k.c.layer_03)
    });
    row()
        .key(format!("nav-{}", page.key()))
        .role("button")
        .label(page.title())
        .focusable(true)
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .hover(k.c.hover)
        .on_press(move |settings: &mut Settings| settings.go(page))
        .children(highlight)
        .child(icon(page.icon(), 16.0).key("icon").color(ink))
        .child(
            text(page.title())
                .key("title")
                .font(BODY)
                .color(ink)
                .grow(1.0),
        )
        .children(attention.then(|| dot(k.c.warning.icon).key("attention")))
}

fn sidebar(k: &Kit, settings: &Settings, state: &AppState, setup: &Setup) -> El {
    let rows = Page::ALL
        .into_iter()
        .map(|page| nav_row(k, page, page == settings.page, setup.needs(page)));
    let (status_color, status) = if setup.ready() {
        (k.c.success.icon, "Ready to answer")
    } else {
        (k.c.warning.icon, "Setup needed")
    };
    let update_waiting = matches!(state.update, UpdateStatus::Available(_));
    col()
        .key("sidebar")
        .w(196.0)
        .h_full()
        .padding(12.0)
        .gap(2.0)
        .fill(k.c.layer_01)
        .child(
            col()
                .key("brand")
                .px(10.0)
                .pt(6.0)
                .pb(14.0)
                .gap(2.0)
                .child(
                    text("Cue")
                        .font(rune::TextStyle::new(17.0, 650.0))
                        .color(k.c.text_base),
                )
                .child(text("Game assistant").font(SMALL).color(k.c.text_muted)),
        )
        .children(rows)
        .child(el().key("spacer").grow(1.0))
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
                        format!("Version {} · update available", update::CURRENT_VERSION)
                    } else {
                        format!("Version {}", update::CURRENT_VERSION)
                    })
                    .font(SMALL)
                    .color(k.c.text_faint),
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
        .child(row().key("keys").w(118.0).child(if keys.is_empty() {
            text("Not set").font(SMALL).color(k.c.text_faint)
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
    let config = &state.config;
    let keys = match config.accounts.as_slice() {
        [] => "Paste an API key from Anthropic, OpenAI, Google or OpenCode.".to_owned(),
        [account] => format!("{} is connected.", account.display_name()),
        accounts => format!("{} keys are connected.", accounts.len()),
    };
    let model_name = |tier| {
        config
            .model_for(tier)
            .map_or("none", |model| model.model.as_str())
    };
    let models = if setup.has_models {
        format!(
            "Fast: {} · Deep: {}",
            model_name(Tier::Fast),
            model_name(Tier::Deep)
        )
    } else if setup.has_key {
        "Pick the models that answer quick and deep questions.".to_owned()
    } else {
        "Cue suggests models as soon as a key is connected.".to_owned()
    };
    let ask = hotkeys::keycaps(&config.hotkeys.ask);
    let steps = ui::card(
        k,
        "steps",
        [
            step(
                k,
                "step-key",
                1,
                setup.has_key,
                "Connect a provider",
                keys,
                Some(if setup.has_key {
                    go_button(k, "Manage", ButtonVariant::Ghost, Page::Providers)
                } else {
                    go_button(k, "Add a key", ButtonVariant::Contrast, Page::Providers)
                }),
            ),
            step(
                k,
                "step-models",
                2,
                setup.has_models,
                "Choose your models",
                models,
                setup.has_key.then(|| {
                    let variant = if setup.has_models {
                        ButtonVariant::Ghost
                    } else {
                        ButtonVariant::Contrast
                    };
                    go_button(k, "Choose", variant, Page::Models)
                }),
            ),
            step(
                k,
                "step-ask",
                3,
                setup.has_asked,
                "Ask in your game",
                format!(
                    "Press {} while you play. Cue looks at the game and answers on top of it.",
                    hotkeys::pretty(&config.hotkeys.ask)
                ),
                None,
            ),
        ],
    );

    let how = ui::card(
        k,
        "keys",
        [
            key_help(
                k,
                "key-ask",
                &ask,
                "Quick answer",
                "Captures the game and asks the fast model.",
            ),
            key_help(
                k,
                "key-deep",
                &hotkeys::keycaps(&config.hotkeys.ask_deep),
                "Deeper answer",
                "For strategy and build questions. Slower, more thorough.",
            ),
            key_help(
                k,
                "key-show",
                &hotkeys::keycaps(&config.hotkeys.show),
                "Bring back the last answer",
                "Shows the overlay again, without a new capture.",
            ),
            key_help(
                k,
                "key-hide",
                &["Esc".to_owned()],
                "Hide the overlay",
                "Hands the keyboard back to the game.",
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            "Welcome to Cue",
            "Ask about what's on your screen without leaving the game.",
        ),
        ui::group(k, "setup", "Set up", steps),
        ui::group(k, "how", "While you play", how),
        row()
            .key("start-actions")
            .gap(8.0)
            .child(
                Button::new("Show the overlay")
                    .variant(ButtonVariant::Outline)
                    .on_press(Settings::show_overlay)
                    .build(k),
            )
            .child(go_button(
                k,
                "Change shortcuts",
                ButtonVariant::Ghost,
                Page::Shortcuts,
            )),
    ]
}

fn account_row(k: &Kit, settings: &Settings, account: &ProviderAccount) -> El {
    let status = match settings.model_status.get(&account.id) {
        Some(ModelStatus::Loaded(count)) => row().key("loaded").child(
            Badge::new(format!("{count} models"))
                .variant(BadgeVariant::Success)
                .build(k),
        ),
        Some(ModelStatus::Failed(err)) => {
            ui::paragraph(err.clone(), SMALL, k.c.danger.fg).key("failed")
        }
        Some(ModelStatus::Loading) | None => row()
            .key("loading")
            .gap(6.0)
            .items_center()
            .child(Spinner::new().size(12.0).build(k))
            .child(
                text("Listing its models…")
                    .font(SMALL)
                    .color(k.c.text_muted),
            ),
    };
    let id = account.id.clone();
    let confirming = settings.removing.as_deref() == Some(&account.id);
    // Removing takes two clicks in two places. The button that was clicked turns into the
    // way back, so a double click can't delete a key.
    let remove_key = confirming.then(|| {
        let id = id.clone();
        el().key("confirm").transition(ui::rise()).child(
            Button::new("Remove key")
                .variant(ButtonVariant::Danger)
                .on_press(move |settings: &mut Settings| settings.remove_account(&id))
                .build(k),
        )
    });
    let actions = row().key("actions").gap(6.0).children(remove_key).child(
        el().key("remove").child(
            Button::new(if confirming { "Keep" } else { "Remove" })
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
                    text(account.display_name().to_owned())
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
                "No keys yet",
                "Add one below and Cue can start answering.",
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
        .filter(|kind| kind.needs_api_key() && providers::is_supported(*kind))
        .map(|kind| SelectOption::new(kind.slug(), kind.display_name()));
    let provider = Select::options("provider", kinds)
        .label("Provider")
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
                settings.new_kind = kind;
            }
        })
        .build(k, layer);

    let reveal = if settings.key_shown {
        IconButton::new(k.glyph.eye_off).label("Hide the key")
    } else {
        IconButton::new(k.glyph.eye).label("Show the key")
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
                    .label("API key")
                    .placeholder(format!(
                        "Paste your {} key",
                        settings.new_kind.display_name()
                    ))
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
                "Adding…"
            } else {
                "Add key"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(settings.adding_key)
            .on_press(Settings::add_account)
            .build(k),
        );

    let mut add = vec![
        ui::stacked(k, "provider-row", "Provider", None, provider),
        ui::stacked(
            k,
            "key-row",
            "API key",
            Some("Kept in your system keychain, never in Cue's config file.".to_owned()),
            key,
        ),
    ];
    if settings.new_kind == ProviderKind::OpenCodeGo {
        add.insert(
            1,
            ui::padded(
                "opencode-go",
                Callout::warning()
                    .title("OpenCode Go is meant for coding agents")
                    .description(
                        "Cue identifies itself honestly, but OpenCode may limit or flag game \
                         questions sent through it (see opencode.ai/docs/go). OpenCode Zen or a \
                         direct provider key avoids this.",
                    )
                    .build(k),
            )
            .transition(ui::rise()),
        );
    }

    vec![
        ui::page_header(
            k,
            "Providers",
            "The AI services that answer your questions. Bring your own key; you pay the \
             provider directly.",
        ),
        ui::group(k, "your-keys", "Your keys", accounts),
        ui::group(k, "add-key", "Add a key", ui::card(k, "add", add)),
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
        Tier::Fast => ("fast-model", "Fast model", &settings.fast_picker),
        Tier::Deep => ("deep-model", "Deep model", &settings.deep_picker),
    };
    Select::options(key, choices.iter().map(model_picker::ModelChoice::option))
        .label(label)
        .current(current.as_deref())
        .current_label(unlisted)
        .placeholder(MODEL_PLACEHOLDER)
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

fn effort_control(k: &Kit, key: &str, current: Effort, tier: Tier) -> El {
    let labels = Effort::ALL.map(|effort| match effort {
        Effort::Default => "Auto",
        effort => effort.label(),
    });
    let selected = Effort::ALL.iter().position(|effort| *effort == current);
    el().key(key).child(
        SegmentedControl::new(&labels, selected)
            .label("Thinking effort")
            .fit()
            .on_pick(move |settings: &mut Settings, index, _| {
                if let Some(effort) = Effort::ALL.get(index) {
                    settings.set_effort(tier, *effort);
                }
            })
            .build(k),
    )
}

const SEARCH_MODES: [(WebSearchMode, &str); 3] = [
    (WebSearchMode::Off, "Off"),
    (WebSearchMode::Provider, "Provider"),
    (WebSearchMode::Searxng, "SearXNG"),
];

fn search_details(k: &Kit, settings: &Settings, mode: WebSearchMode) -> El {
    match mode {
        WebSearchMode::Off => ui::padded(
            "search-off",
            ui::hint(
                k,
                "Models answer from what they already know, which can be out of date for new \
                 games and patches.",
            ),
        ),
        WebSearchMode::Provider => ui::padded(
            "search-provider",
            Callout::warning()
                .title("The provider bills every search")
                .description(
                    "Claude, GPT and Gemini models search with their provider's own tool, on \
                     top of tokens; check its pricing. Claude models through OpenCode can't use \
                     it, and other models answer without searching: use SearXNG for those. Cue \
                     allows up to 4 searches per answer and shows how many were made.",
                )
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
                    .child(text("Searching…").font(SMALL).color(k.c.text_muted)),
                SearxngCheck::Passed(count) => ui::paragraph(
                    format!("It works: {count} results for a test search."),
                    SMALL,
                    k.c.success.fg,
                )
                .key("check-passed")
                .transition(ui::rise()),
                SearxngCheck::Failed(err) => ui::paragraph(err.clone(), SMALL, k.c.danger.fg)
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
                                .label("SearXNG address")
                                .placeholder(cue_core::search::DEFAULT_SEARXNG_URL)
                                .on_edit(|settings: &mut Settings| &mut settings.searxng_input)
                                .on_submit(|settings: &mut Settings, _| settings.check_searxng())
                                .build(k),
                        ),
                )
                .child(
                    Button::new("Save and test")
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
                    "Your SearXNG address",
                    Some(
                        "Free, and searches stay between you and the engines SearXNG uses. The \
                         model has to support tool calls, and SearXNG must serve JSON: add json \
                         under search: formats: in its settings.yml. Up to 4 searches per answer."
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
    let models = if setup.has_key {
        ui::card(
            k,
            "models",
            [
                ui::stacked(
                    k,
                    "fast",
                    format!("Fast · {}", hotkeys::pretty(&config.hotkeys.ask)),
                    Some("For quick questions: what is this, where do I go.".to_owned()),
                    model_select(k, layer, settings, state, Tier::Fast),
                ),
                ui::stacked(
                    k,
                    "deep",
                    format!("Deep · {}", hotkeys::pretty(&config.hotkeys.ask_deep)),
                    Some("For strategy: builds, bosses, what to do next.".to_owned()),
                    model_select(k, layer, settings, state, Tier::Deep),
                ),
            ],
        )
    } else {
        Callout::warning()
            .title("Connect a provider first")
            .description("Models show up here once Cue has a key to list them with.")
            .action(go_button(
                k,
                "Add a key",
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
                "Fast answers",
                None,
                effort_control(k, "fast-effort", answers.fast_effort, Tier::Fast),
            ),
            ui::setting(
                k,
                "deep-effort-row",
                "Deep answers",
                None,
                effort_control(k, "deep-effort", answers.deep_effort, Tier::Deep),
            ),
        ],
    );

    let labels = SEARCH_MODES.map(|(_, label)| label);
    let selected = SEARCH_MODES
        .iter()
        .position(|(mode, _)| *mode == answers.web_search);
    let search = ui::card(
        k,
        "search",
        [
            ui::setting(
                k,
                "search-mode",
                "Look things up on the web",
                Some("For new games, patches and exact numbers.".to_owned()),
                el().key("web-search").child(
                    SegmentedControl::new(&labels, selected)
                        .label("Web search")
                        .fit()
                        .on_pick(|settings: &mut Settings, index, _| {
                            if let Some((mode, _)) = SEARCH_MODES.get(index) {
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
            "Models & answers",
            "Which model answers each shortcut, and how hard it thinks.",
        ),
        col()
            .key("models-group")
            .w_full()
            .gap(8.0)
            .child(text("Models").font(HEADING).color(k.c.text_muted))
            .child(models)
            .child(ui::hint(
                k,
                "Cue only suggests models. Any model your keys reach that accepts images works.",
            )),
        col()
            .key("effort-group")
            .w_full()
            .gap(8.0)
            .child(text("Thinking effort").font(HEADING).color(k.c.text_muted))
            .child(effort)
            .child(ui::hint(
                k,
                "More effort gives more thorough answers, but takes longer and uses more \
                 tokens. It applies to Claude, GPT and Gemini models; others use their own \
                 default.",
            )),
        ui::group(k, "search-group", "Web search", search),
    ]
}

fn games_page(k: &Kit, state: &AppState) -> Vec<El> {
    let config = &state.config;
    let profiles = config.games.iter().map(|game| {
        let mut details = vec![game.app.clone()];
        if let Some(title) = &game.title_contains {
            details.push(format!("title contains “{title}”"));
        }
        if game.fast_model.is_some() || game.deep_model.is_some() {
            details.push("own models".into());
        }
        if !game.notes.is_empty() {
            details.push("notes".into());
        }
        let id = game.id.clone();
        ui::setting(
            k,
            format!("game-{}", game.id),
            game.name.clone(),
            Some(details.join(" · ")),
            Button::new("Edit")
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
                Button::new("Add profile")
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
        "Games",
        "A profile adds your notes to every question about a game, and can use its own models.",
    )];
    if config.games.is_empty() {
        page.push(ui::card(
            k,
            "profiles",
            [ui::empty(
                k,
                "no-games",
                &ui::GAMEPAD,
                "No profiles yet",
                format!(
                    "Press {} in a game and it shows up here.",
                    hotkeys::pretty(&config.hotkeys.ask)
                ),
            )],
        ));
    } else {
        page.push(ui::group(
            k,
            "profiles-group",
            "Your profiles",
            ui::card(k, "profiles", profiles),
        ));
    }
    if !recent.is_empty() {
        page.push(ui::group(
            k,
            "recent-group",
            "Recently captured",
            ui::card(k, "recent", recent),
        ));
    }
    page
}

/// A small copy of the overlay over a stand-in for a game, so a theme and its opacity can
/// be judged without leaving the window.
/// `scale` is the text size setting's, so the mock panel grows and shrinks as the real one does.
fn overlay_preview(k: &Kit, theme: &'static OverlayTheme, opacity: f32, scale: f32) -> El {
    let s = |points: f32| points * scale;
    let bar = |key: &str, width: f32, color: Color| {
        el().key(key)
            .w(s(width))
            .h(s(6.0))
            .radius(s(3.0))
            .fill(color)
    };
    let panel = col()
        .key("mock-panel")
        .w(s(210.0))
        .padding(s(10.0))
        .gap(s(8.0))
        .radius(s(9.0))
        .fill(theme.background(opacity))
        .border(1.0, theme.border())
        .shadow(6.0, 16.0, Color::BLACK.alpha(0.3))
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
                    text("fast")
                        .font(rune::TextStyle::new(s(9.5), 400.0))
                        .color(theme.muted()),
                ),
        )
        .child(
            row().key("mock-question").w_full().justify_end().child(
                el().px(s(8.0))
                    .py(s(4.0))
                    .radius(s(8.0))
                    .fill(theme.accent().alpha(0.2))
                    .child(
                        text("How do I beat this boss?")
                            .font(rune::TextStyle::new(s(10.0), 400.0))
                            .color(theme.text()),
                    ),
            ),
        )
        .child(
            col()
                .key("mock-answer")
                .gap(s(5.0))
                .child(bar("line-1", 176.0, theme.text().alpha(0.85)))
                .child(bar("line-2", 150.0, theme.text().alpha(0.85)))
                .child(bar("line-3", 96.0, theme.accent())),
        )
        .child(
            el().key("mock-input")
                .w_full()
                .h(s(22.0))
                .radius(s(6.0))
                .fill(theme.text().alpha(0.07))
                .border(1.0, theme.border()),
        );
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
    let labels = TextSize::ALL.map(TextSize::label);
    let selected = TextSize::ALL.iter().position(|size| *size == current);
    SegmentedControl::new(&labels, selected)
        .label("Overlay text size")
        .fit()
        .on_pick(|settings: &mut Settings, index, _| {
            if let Some(size) = TextSize::ALL.get(index) {
                settings.set_text_size(*size);
            }
        })
        .build(k)
}

fn overlay_page(k: &Kit, state: &AppState) -> Vec<El> {
    let config = &state.config;
    let overlay = &config.overlay;
    let current = themes::find(&overlay.theme);
    let percent = (overlay.opacity() * 100.0).round();
    let swatches = THEMES.iter().map(|theme| {
        let selected = theme.id == current.id;
        row()
            .key(format!("theme-{}", theme.id))
            .role("button")
            .label(theme.name)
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
            .on_press_tx(move |settings: &mut Settings, tx| settings.set_theme(theme.id, tx))
            .child(el().size(12.0, 12.0).radius(6.0).fill(theme.accent()))
            .child(text(theme.name).font(BODY).color(theme.text()))
    });
    let look = ui::card(
        k,
        "look",
        [
            ui::stacked(
                k,
                "theme-row",
                "Theme",
                None,
                row()
                    .key("themes")
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .children(swatches),
            ),
            ui::stacked(
                k,
                "opacity-row",
                format!("Background opacity · {percent}%"),
                Some("Lower lets more of the game show through.".to_owned()),
                Slider::new("opacity", overlay.opacity())
                    .range(OverlaySettings::MIN_OPACITY..=1.0)
                    .step(0.05)
                    .label("Overlay background opacity")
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
                "Text size",
                Some(
                    "Scales the whole panel along with its text, on top of your system's \
                     text size."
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
            ui::setting(
                k,
                "click-through",
                "Let clicks pass through",
                Some(
                    "On while you play, so the overlay never eats a click meant for the game. \
                     Asking a question turns it off until you go back to the game."
                        .to_owned(),
                ),
                Switch::new(state.overlay_click_through)
                    .label("Let clicks pass through the overlay")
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
                "Show the overlay",
                Some("If you hid it with Esc and want to see where it sits.".to_owned()),
                Button::new("Show")
                    .variant(ButtonVariant::Outline)
                    .on_press(Settings::show_overlay)
                    .build(k),
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            "Overlay",
            "The panel that floats over your game. Drag it by its header to move it; Cue \
             remembers where you leave it.",
        ),
        overlay_preview(k, current, overlay.opacity(), overlay.text_size.scale()),
        ui::group(k, "look-group", "Look", look),
        ui::group(k, "behaviour-group", "Behaviour", behaviour),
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
    .error_message(move |err, shortcut| match (err, shortcut) {
        (ShortcutError::NotRunning, _) => "Cue isn't listening for shortcuts yet.".to_owned(),
        (_, None) => "Cue needs this one. Record other keys to change it.".to_owned(),
        _ => shortcut_error_message(err, shortcut),
    })
    .build(k)
}

fn shortcuts_page(k: &Kit, settings: &Settings) -> Vec<El> {
    let rows = [
        (
            "ask-hotkey",
            "Quick answer",
            "Captures the game and asks the fast model.",
        ),
        (
            "ask-deep-hotkey",
            "Deeper answer",
            "Captures the game and asks the deep model.",
        ),
        (
            "show-hotkey",
            "Bring back the last answer",
            "Shows the overlay again, without a new capture. Optional.",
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
            .title("Not every shortcut is working")
            .description(format!("{list}\nRecord other keys for it below."))
            .build(k)
            .key("hotkey-problems")
            .transition(ui::rise())
    });

    let mut page = vec![ui::page_header(
        k,
        "Shortcuts",
        "They work while the game has focus. Click one, then press the keys you want.",
    )];
    page.extend(problems);
    page.push(ui::card(k, "recorders", recorders));
    page.push(ui::hint(
        k,
        "A shortcut needs Ctrl, Alt or Cmd, unless it's an F key. Esc cancels recording, and \
         Backspace clears an optional shortcut.",
    ));
    page.push(
        row().key("hotkey-actions").child(
            Button::new("Reset to defaults")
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
        return Button::new(format!("Download Cue {}", release.version))
            .variant(ButtonVariant::Contrast)
            .on_press_tx(|settings: &mut Settings, tx| settings.open_url(RELEASES_URL, tx))
            .build(k);
    }
    let label = format!("Update to {}", release.version);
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
                    "You have {}. {reason} Download the new version from GitHub instead.",
                    update::CURRENT_VERSION
                ),
                None => format!("You have {}.", update::CURRENT_VERSION),
            };
            Callout::info()
                .title(format!("Cue {} is available", release.version))
                .description(description)
                .action(update_button(k, release, blocker.is_some()))
                .action(
                    Button::new("What's new")
                        .variant(ButtonVariant::Ghost)
                        .on_press_tx(move |settings: &mut Settings, tx| {
                            settings.open_url(&notes_url, tx)
                        })
                        .build(k),
                )
        }
        UpdateStatus::Installing(release) => Callout::info()
            .leading(Spinner::new().size(14.0).build(k))
            .title(format!("Installing Cue {}…", release.version)),
        UpdateStatus::Restarting(release) => {
            Callout::success().title(format!("Cue {} is installed. Restarting…", release.version))
        }
        UpdateStatus::Failed {
            release: Some(release),
            error,
        } => Callout::danger()
            .title("The update didn't install")
            .description(error.clone())
            .action(update_button(k, release, blocker.is_some())),
        _ => return None,
    };
    Some(callout.build(k).key("update-banner").transition(ui::rise()))
}

fn about_page(k: &Kit, state: &AppState) -> Vec<El> {
    let settings = state.config.updates;
    let (status, status_color) = match &state.update {
        UpdateStatus::Checking => ("Checking for updates…".to_owned(), k.c.text_muted),
        UpdateStatus::UpToDate => ("You have the latest version.".to_owned(), k.c.success.fg),
        UpdateStatus::Failed {
            release: None,
            error,
        } => (error.clone(), k.c.danger.fg),
        UpdateStatus::Available(release) => (
            format!("Cue {} is available.", release.version),
            k.c.info.fg,
        ),
        _ => (
            "Cue asks GitHub for new releases; nothing about you is sent.".to_owned(),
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
            Button::new("Check now")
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
                "Check when Cue starts",
                None,
                Switch::new(settings.checks_on_startup())
                    .label("Check for updates when Cue starts")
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
                "Install updates automatically",
                Some(match blocker {
                    Some(reason) => {
                        format!("{reason} New versions can be downloaded from GitHub.")
                    }
                    None => "Downloads the new version when Cue starts, checks it against the \
                             release's checksums and restarts into it."
                        .to_owned(),
                }),
                Switch::new(settings.install_automatically)
                    .label("Install updates automatically when Cue starts")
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
        || "This system has no log directory.".to_owned(),
        |dir| format!("Kept for a week in {}", dir.display()),
    );
    let logs = ui::setting(
        k,
        "logs",
        "Logs",
        Some(location),
        match dir {
            Some(dir) => Button::new("Open folder")
                .variant(ButtonVariant::Outline)
                .on_press_tx(move |settings: &mut Settings, tx| {
                    // The folder only exists once something has been logged.
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(err) = tx.open_path(&dir) {
                        settings.tell(Notice::Error(format!(
                            "Couldn't open the log folder: {err}"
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
                "Something not working?",
                Some(
                    "Attach the latest log to your report. Logs never contain API keys, \
                     screenshots, questions, answers or window titles."
                        .to_owned(),
                ),
                Button::new("Report a bug")
                    .variant(ButtonVariant::Outline)
                    .on_press_tx(|settings: &mut Settings, tx| {
                        settings.open_url(BUG_REPORT_URL, tx)
                    })
                    .build(k),
            ),
        ],
    );

    vec![
        ui::page_header(
            k,
            "About",
            "Cue is open source. Your keys and your questions stay between you and your \
             provider.",
        ),
        ui::group(k, "updates-group", "Updates", updates),
        ui::group(k, "help-group", "Troubleshooting", help),
    ]
}

pub fn view(settings: &Settings, _: &mut Cx<Settings>) -> El {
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
        Page::Overlay => overlay_page(k, &state),
        Page::Shortcuts => shortcuts_page(k, settings),
        Page::About => about_page(k, &state),
    };
    let scroll = col()
        .key("scroll")
        .w_full()
        .h_full()
        .px(28.0)
        .pt(8.0)
        .pb(28.0)
        .gap(20.0)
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
        .child(sidebar(k, settings, &state, &setup))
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
            ("about", |settings: &mut Settings| {
                settings.page = Page::About
            }),
        ],
        ..AppSpec::new("Cue", (800.0, 640.0), detached, view)
    }
}

/// Settings that aren't connected to the other windows. `main` always supplies the real
/// state, so this only stands in where Rune wants a way to make one.
fn detached() -> Settings {
    Settings::new(Hub::new(AppState::in_memory()))
}
