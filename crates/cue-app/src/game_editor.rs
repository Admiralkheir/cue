//! A small window for editing one game profile: its name, how it's matched to a window,
//! the player's notes and optional models. Changes are kept as a draft until Save.

use cue_core::{GameProfile, ModelRef, Tier};
use rune::{AppSpec, Cx, El, ScrollSpec, TextEdit, Tx, WindowOptions, WindowSpec, col, el, row};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Kit, Select, SelectAppearance, SelectState,
    TextArea, TextInput,
};

use crate::app_state::{AppState, Hub};
use crate::model_picker;
use crate::ui::{self, Notice};

/// The key Rune knows the window by, also for headless snapshots (`--window game-editor`).
pub const WINDOW_KEY: &str = "game-editor";

pub struct GameEditor {
    hub: Hub,
    draft: GameProfile,
    /// Not in the config yet; Save adds it.
    is_new: bool,
    name: TextEdit,
    app: TextEdit,
    title: TextEdit,
    notes: TextEdit,
    fast_picker: SelectState,
    deep_picker: SelectState,
    message: Option<Notice>,
}

impl GameEditor {
    pub fn new(hub: Hub) -> Self {
        let mut editor = Self {
            hub,
            draft: GameProfile::for_window("", ""),
            is_new: true,
            name: TextEdit::new(""),
            app: TextEdit::new(""),
            title: TextEdit::new(""),
            notes: TextEdit::new(""),
            fast_picker: SelectState::new(),
            deep_picker: SelectState::new(),
            message: None,
        };
        let draft = editor.draft.clone();
        editor.load(draft, true);
        editor
    }

    /// Shows `draft` in the form, replacing whatever was being edited.
    fn load(&mut self, draft: GameProfile, is_new: bool) {
        self.name = TextEdit::new(draft.name.clone());
        self.app = TextEdit::new(draft.app.clone());
        self.title = TextEdit::new(draft.title_contains.clone().unwrap_or_default());
        self.notes = TextEdit::new(draft.notes.clone());
        self.fast_picker = SelectState::new();
        self.deep_picker = SelectState::new();
        self.draft = draft;
        self.is_new = is_new;
        self.message = None;
    }

    fn pick_model(&mut self, tier: Tier, id: &str) {
        let Some(model) = model_picker::from_id(id) else {
            return;
        };
        let slot: &mut Option<ModelRef> = match tier {
            Tier::Fast => &mut self.draft.fast_model,
            Tier::Deep => &mut self.draft.deep_model,
        };
        *slot = model;
    }

    fn save(&mut self) {
        let name = self.name.text.trim().to_owned();
        let app = self.app.text.trim().to_owned();
        if name.is_empty() || app.is_empty() {
            self.message = Some(Notice::Error(
                "A profile needs a name and an app to match.".into(),
            ));
            return;
        }
        let title_contains = self.title.text.trim().to_owned();
        self.draft.name = name;
        self.draft.app = app;
        self.draft.title_contains = (!title_contains.is_empty()).then_some(title_contains);
        self.draft.notes = self.notes.text.trim().to_owned();

        let draft = self.draft.clone();
        let saved = {
            let mut state = self.hub.state();
            match state.config.game_mut(&draft.id) {
                Some(existing) => *existing = draft,
                None => state.config.games.push(draft),
            }
            state.save()
        };
        self.message = Some(match saved {
            Ok(()) => {
                self.is_new = false;
                Notice::Info("Saved. Cue uses it from your next question on.".into())
            }
            Err(err) => Notice::Error(format!("Couldn't save: {err:#}")),
        });
        // The settings window and the overlay show profiles too.
        self.hub.refresh();
    }

    fn delete(&mut self, tx: &mut Tx) {
        let id = self.draft.id.clone();
        let saved = {
            let mut state = self.hub.state();
            state.config.games.retain(|game| game.id != id);
            state.save()
        };
        if let Err(err) = saved {
            self.message = Some(Notice::Error(format!("Couldn't save: {err:#}")));
            return;
        }
        self.hub.refresh();
        tx.close_window();
    }
}

fn model_field(
    k: &Kit,
    layer: &mut Vec<El>,
    editor: &GameEditor,
    state: &AppState,
    tier: Tier,
) -> El {
    let available = model_picker::available(&state.config, &state.models);
    let default_label = state
        .config
        .model_for(tier)
        .map_or_else(|| "none picked yet".to_owned(), |model| model.model.clone());
    let mut choices = vec![model_picker::default_choice(&default_label)];
    choices.extend(model_picker::choices(&available, None));
    let current = model_picker::id_of(&editor.draft.model_for(tier).cloned());
    let (key, label, detail, picker) = match tier {
        Tier::Fast => (
            "fast-model",
            "Fast model",
            "For quick questions about this game.",
            &editor.fast_picker,
        ),
        Tier::Deep => (
            "deep-model",
            "Deep model",
            "For strategy questions about this game.",
            &editor.deep_picker,
        ),
    };
    let select = Select::options(key, choices.iter().map(model_picker::ModelChoice::option))
        .label(label)
        .current(Some(&current))
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .open_state(picker, move |editor: &mut GameEditor| match tier {
            Tier::Fast => &mut editor.fast_picker,
            Tier::Deep => &mut editor.deep_picker,
        })
        .on_choose(move |editor: &mut GameEditor, id, _| editor.pick_model(tier, id))
        .build(k, layer);
    ui::stacked(
        k,
        format!("{key}-field"),
        label,
        Some(detail.to_owned()),
        select,
    )
}

fn view(editor: &GameEditor, _: &mut Cx<GameEditor>) -> El {
    let k = crate::themes::window_kit();
    let k = &*k;
    let mut layer = Vec::new();
    let (fast, deep) = {
        let state = editor.hub.state();
        (
            model_field(k, &mut layer, editor, &state, Tier::Fast),
            model_field(k, &mut layer, editor, &state, Tier::Deep),
        )
    };

    let heading = row()
        .key("heading")
        .w_full()
        .gap(10.0)
        .items_center()
        .child(
            el().key("title")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(ui::page_header(
                    k,
                    if editor.draft.name.is_empty() {
                        "New game profile"
                    } else {
                        &editor.draft.name
                    },
                    "What Cue should know whenever you ask about this game.",
                )),
        )
        .children(editor.is_new.then(|| {
            el().key("unsaved").child(
                Badge::new("Not saved yet")
                    .variant(BadgeVariant::Warning)
                    .build(k),
            )
        }));
    let message = editor.message.as_ref().map(|message| {
        message
            .callout()
            .on_close(|editor: &mut GameEditor| editor.message = None)
            .build(k)
            .key("message")
            .transition(ui::rise())
    });

    let game = ui::card(
        k,
        "game",
        [
            ui::stacked(
                k,
                "name",
                "Name",
                None,
                TextInput::new(&editor.name)
                    .width(None)
                    .label("Name")
                    .placeholder("Elden Ring")
                    .on_edit(|editor: &mut GameEditor| &mut editor.name)
                    .build(k),
            ),
            ui::stacked(
                k,
                "app",
                "App",
                Some("The app Cue captured. The profile applies whenever it's in front.".into()),
                TextInput::new(&editor.app)
                    .width(None)
                    .label("App")
                    .placeholder("eldenring")
                    .on_edit(|editor: &mut GameEditor| &mut editor.app)
                    .build(k),
            ),
            ui::stacked(
                k,
                "title",
                "Window title contains",
                Some(
                    "Only for games that share an app, like Java or an emulator. Leave it \
                     empty otherwise."
                        .into(),
                ),
                TextInput::new(&editor.title)
                    .width(None)
                    .label("Window title contains")
                    .placeholder("Optional")
                    .on_edit(|editor: &mut GameEditor| &mut editor.title)
                    .build(k),
            ),
        ],
    );
    let notes = ui::card(
        k,
        "notes-card",
        [ui::stacked(
            k,
            "notes",
            "Notes for Cue",
            Some("Sent with every question about this game.".into()),
            TextArea::new(&editor.notes)
                .width(None)
                .label("Notes for Cue")
                .auto_grow(5, 14)
                .placeholder(
                    "Difficulty, your build or class, where you are, how much you want spoiled…",
                )
                .on_edit(|editor: &mut GameEditor| &mut editor.notes)
                .build(k),
        )],
    );
    let models = ui::card(k, "models", [fast, deep]);

    let actions = row()
        .key("actions")
        .w_full()
        .gap(8.0)
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .on_press(|editor: &mut GameEditor| editor.save())
                .build(k),
        )
        .child(el().key("spacer").grow(1.0))
        .children((!editor.is_new).then(|| {
            el().key("delete").child(
                Button::new("Delete profile")
                    .variant(ButtonVariant::Ghost)
                    .on_press_tx(|editor: &mut GameEditor, tx| editor.delete(tx))
                    .build(k),
            )
        }));

    let page = col()
        .key("page")
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(20.0)
        .scroll(ScrollSpec::default())
        .child(heading)
        .children(message)
        .child(ui::group(k, "game-group", "The game", game))
        .child(ui::group(k, "notes-group", "Your notes", notes))
        .child(ui::group(k, "models-group", "Models", models))
        .child(actions);
    let window = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(k.scroll_bar(page));
    rune_kit::root(window, layer)
}

/// The editor window, made hidden at startup and reused for every profile, so there's only
/// ever one.
pub fn window(hub: &Hub) -> WindowSpec<GameEditor> {
    let spec = AppSpec {
        min_size: Some((420.0, 480.0)),
        ..AppSpec::new("Game profile", (520.0, 720.0), detached, view)
    };
    WindowSpec::new(WINDOW_KEY, spec)
        .state(GameEditor::new(hub.clone()))
        .options(WindowOptions {
            visible: false,
            ..WindowOptions::default()
        })
}

/// An editor that isn't connected to the other windows. `window` always supplies the real
/// state, so this only stands in where Rune wants a way to make one.
fn detached() -> GameEditor {
    GameEditor::new(Hub::new(AppState::in_memory()))
}

/// Opens the profile for a captured window, or a new draft for it.
pub fn edit_window(hub: &Hub, app: &str, title: &str) {
    let (profile, is_new) = match hub.state().config.game_for(app, title) {
        Some(game) => (game.clone(), false),
        None => (GameProfile::for_window(app, title), true),
    };
    open(hub, profile, is_new);
}

pub fn edit_profile(hub: &Hub, id: &str) {
    let profile = hub.state().config.game(id).cloned();
    if let Some(profile) = profile {
        open(hub, profile, false);
    }
}

fn open(hub: &Hub, profile: GameProfile, is_new: bool) {
    let editor = hub.editor();
    editor.update(move |editor, _| editor.load(profile, is_new));
    editor.open();
}
