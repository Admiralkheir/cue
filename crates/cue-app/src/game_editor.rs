//! Edits a game profile as a draft.

use cue_core::games::{DotaPlayStyle, DotaProfile, DotaRole, dota_questions, is_dota_app};
use cue_core::{
    Config, GameProfile, HintLevel, Language, ModelRef, OverlaySettings, TextSize, Tier,
};
use rune::{AppSpec, Cx, El, ScrollSpec, TextEdit, Tx, WindowOptions, WindowSpec, col, el, row};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Divider, Kit, SegmentedControl, Select,
    SelectAppearance, SelectOption, SelectState, Slider, Switch, TextArea, TextInput,
};

use crate::app_state::{AppState, Hub};
use crate::i18n::{hint_level_label, text_size_label, tr};
use crate::model_picker;
use crate::themes::{self, THEMES};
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
    dota_role: Option<DotaRole>,
    dota_hero: TextEdit,
    dota_style: Option<DotaPlayStyle>,
    questions: [TextEdit; GameProfile::MAX_QUESTIONS],
    dota_role_picker: SelectState,
    fast_picker: SelectState,
    deep_picker: SelectState,
    theme_picker: SelectState,
    message: Option<Notice>,
}

impl GameEditor {
    pub fn new(hub: Hub) -> Self {
        Self {
            hub,
            draft: GameProfile::for_window("", ""),
            is_new: true,
            name: TextEdit::new(""),
            app: TextEdit::new(""),
            title: TextEdit::new(""),
            notes: TextEdit::new(""),
            dota_role: None,
            dota_hero: TextEdit::new(""),
            dota_style: None,
            questions: std::array::from_fn(|_| TextEdit::new("")),
            dota_role_picker: SelectState::new(),
            fast_picker: SelectState::new(),
            deep_picker: SelectState::new(),
            theme_picker: SelectState::new(),
            message: None,
        }
    }

    /// Shows `draft` in the form, replacing whatever was being edited.
    fn load(&mut self, draft: GameProfile, is_new: bool) {
        self.name = TextEdit::new(draft.name.clone());
        self.app = TextEdit::new(draft.app.clone());
        self.title = TextEdit::new(draft.title_contains.clone().unwrap_or_default());
        self.notes = TextEdit::new(draft.notes.clone());
        let dota = draft.dota_profile();
        self.dota_role = dota.and_then(|profile| profile.role);
        self.dota_hero = TextEdit::new(dota.map_or("", |profile| profile.hero.as_str()));
        self.dota_style = dota.and_then(|profile| profile.play_style);
        self.questions = std::array::from_fn(|index| {
            TextEdit::new(draft.questions.get(index).cloned().unwrap_or_default())
        });
        self.fast_picker = SelectState::new();
        self.deep_picker = SelectState::new();
        self.dota_role_picker = SelectState::new();
        self.theme_picker = SelectState::new();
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

    fn toggle_appearance(&mut self) {
        self.draft.overlay = self
            .draft
            .overlay
            .is_none()
            .then(|| profile_appearance(&self.hub.state().config.overlay));
        self.theme_picker = SelectState::new();
    }

    fn dota_preferences(&self) -> DotaProfile {
        DotaProfile {
            role: self.dota_role,
            hero: self.dota_hero.text.trim().to_owned(),
            play_style: self.dota_style,
        }
    }

    fn fill_dota_questions(&mut self) {
        let language = self.hub.state().config.language;
        self.questions =
            dota_questions(Some(&self.dota_preferences()), language).map(TextEdit::new);
    }

    fn save_changes(&self, change: impl FnOnce(&mut Config)) -> anyhow::Result<()> {
        {
            let mut state = self.hub.state();
            let previous = state.config.clone();
            change(&mut state.config);
            if let Err(err) = state.save() {
                state.config = previous;
                return Err(err);
            }
        }
        self.hub.refresh();
        Ok(())
    }

    fn save(&mut self) {
        let name = self.name.text.trim().to_owned();
        let app = self.app.text.trim().to_owned();
        if name.is_empty() || app.is_empty() {
            self.message = Some(Notice::Error(
                tr(
                    "Enter a profile name and the app it should match.",
                    "Profilin adını ve eşleşeceği uygulamayı girin.",
                )
                .into(),
            ));
            return;
        }
        let questions = self
            .questions
            .iter()
            .map(|question| question.text.trim())
            .filter(|question| !question.is_empty());
        if questions.clone().any(question_is_too_long) {
            let limit = GameProfile::MAX_QUESTION_LENGTH;
            let message = tr(
                "Keep each quick question to {limit} characters or fewer.",
                "Her hızlı soru en fazla {limit} karakter olabilir.",
            );
            self.message = Some(Notice::Error(
                message.replace("{limit}", &limit.to_string()),
            ));
            return;
        }
        let title_contains = self.title.text.trim().to_owned();
        let dota = self.dota_preferences();
        self.draft.dota = (is_dota_app(&app) && !dota.is_empty()).then_some(dota);
        self.draft.name = name;
        self.draft.app = app;
        self.draft.title_contains = (!title_contains.is_empty()).then_some(title_contains);
        self.draft.notes = self.notes.text.trim().to_owned();
        self.draft.questions = questions.map(str::to_owned).collect();
        self.draft.overlay = self.draft.overlay.as_ref().map(profile_appearance);

        let draft = self.draft.clone();
        let saved = self.save_changes(move |config| match config.game_mut(&draft.id) {
            Some(existing) => *existing = draft,
            None => config.games.push(draft),
        });
        self.message = Some(match saved {
            Ok(()) => {
                self.is_new = false;
                Notice::Info(tr("Game profile saved.", "Oyun profili kaydedildi.").into())
            }
            Err(err) => save_error(&err),
        });
    }

    fn delete(&mut self, tx: &mut Tx) {
        let saved =
            self.save_changes(|config| config.games.retain(|game| game.id != self.draft.id));
        if let Err(err) = saved {
            self.message = Some(save_error(&err));
            return;
        }
        tx.close_window();
    }
}

fn profile_appearance(overlay: &OverlaySettings) -> OverlaySettings {
    OverlaySettings {
        theme: overlay.theme.clone(),
        opacity: overlay.opacity(),
        text_size: overlay.text_size,
        ..OverlaySettings::default()
    }
}

fn save_error(err: &anyhow::Error) -> Notice {
    let message = tr("Couldn't save the profile.", "Profil kaydedilemedi.");
    Notice::Error(format!("{message} {err:#}"))
}

fn question_is_too_long(question: &str) -> bool {
    question
        .trim()
        .chars()
        .nth(GameProfile::MAX_QUESTION_LENGTH)
        .is_some()
}

fn model_field(
    k: &Kit,
    layer: &mut Vec<El>,
    editor: &GameEditor,
    state: &AppState,
    tier: Tier,
) -> El {
    let available = model_picker::available(&state.config, &state.models);
    let default_label = state.config.model_for(tier).map_or_else(
        || tr("no model selected", "model seçilmedi").to_owned(),
        |model| model.model.clone(),
    );
    let mut choices = vec![model_picker::default_choice(&default_label)];
    choices.extend(model_picker::choices(&available, None));
    let model = editor.draft.model_for(tier);
    let current = model_picker::id_of(&model.cloned());
    let mut options: Vec<_> = choices
        .iter()
        .map(model_picker::ModelChoice::option)
        .collect();
    if let Some(model) = model.filter(|model| !choices.iter().any(|choice| choice.is(model))) {
        options.insert(1, SelectOption::new(current.clone(), model.model.clone()));
    }
    let (key, label, detail, picker) = match tier {
        Tier::Fast => (
            "fast-model",
            tr("Fast model", "Hızlı model"),
            tr(
                "For quick questions about this game.",
                "Bu oyunla ilgili hızlı sorular için.",
            ),
            &editor.fast_picker,
        ),
        Tier::Deep => (
            "deep-model",
            tr("Deep model", "Ayrıntılı model"),
            tr(
                "For strategy questions about this game.",
                "Bu oyunla ilgili strateji soruları için.",
            ),
            &editor.deep_picker,
        ),
    };
    let select = Select::options(key, options)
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

fn dota_fields(k: &Kit, layer: &mut Vec<El>, editor: &GameEditor, language: Language) -> El {
    let optional = tr("No preference", "Tercih yok");
    let mut options = vec![SelectOption::new("none", optional)];
    options.extend(
        DotaRole::ALL
            .iter()
            .enumerate()
            .map(|(i, role)| SelectOption::new(i.to_string(), role.label(language))),
    );
    let selected = DotaRole::ALL
        .iter()
        .position(|role| Some(*role) == editor.dota_role)
        .map(|index| index.to_string());
    let role = Select::options("dota-role", options)
        .current(Some(selected.as_deref().unwrap_or("none")))
        .label(tr("Role", "Rol"))
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .open_state(&editor.dota_role_picker, |editor: &mut GameEditor| {
            &mut editor.dota_role_picker
        })
        .on_choose(|editor: &mut GameEditor, id, _| {
            editor.dota_role = id
                .parse::<usize>()
                .ok()
                .and_then(|i| DotaRole::ALL.get(i).copied());
        })
        .build(k, layer);
    let hero = TextInput::new(&editor.dota_hero)
        .width(None)
        .label(tr("Preferred hero", "Tercih edilen kahraman"))
        .placeholder(tr("Optional", "İsteğe bağlı"))
        .on_edit(|editor: &mut GameEditor| &mut editor.dota_hero)
        .build(k);
    let styles = DotaPlayStyle::ALL.map(|s| s.label(language));
    let labels = [tr("Any", "Serbest"), styles[0], styles[1], styles[2]];
    let active = DotaPlayStyle::ALL
        .iter()
        .position(|s| Some(*s) == editor.dota_style)
        .map_or(0, |i| i + 1);
    let style = SegmentedControl::new(&labels, Some(active))
        .label(tr("Play style", "Oyun tarzı"))
        .fit()
        .on_pick(|editor: &mut GameEditor, i, _| {
            editor.dota_style = i
                .checked_sub(1)
                .and_then(|idx| DotaPlayStyle::ALL.get(idx).copied());
        })
        .build(k);
    ui::group(k,"dota-profile",tr("Dota 2 preferences","Dota 2 tercihleri"),ui::card(k,"dota-fields",[
        ui::stacked(k,"role",tr("Role","Rol"), Some(tr(
            "Cue sends these preferences with Dota 2 questions. Your role also changes the suggested questions.",
            "Cue bu tercihleri Dota 2 sorularınızla birlikte gönderir. Rolünüz önerilen soruları da değiştirir."
        ).into()),role),
        ui::stacked(k,"hero",tr("Preferred hero","Tercih edilen kahraman"),None,hero),
        ui::stacked(k,"style",tr("Play style","Oyun tarzı"),None,style),
    ]))
}

fn quick_questions(k: &Kit, editor: &GameEditor) -> El {
    let labels = [
        tr("First quick question", "Birinci hızlı soru"),
        tr("Second quick question", "İkinci hızlı soru"),
        tr("Third quick question", "Üçüncü hızlı soru"),
    ];
    let examples = [
        tr(
            "What should I focus on here?",
            "Burada neye odaklanmalıyım?",
        ),
        tr("What should I try next?", "Sırada neyi denemeliyim?"),
        tr(
            "Which mistake should I avoid?",
            "Hangi hatadan kaçınmalıyım?",
        ),
    ];
    let app = editor.app.text.trim();
    let offer_dota_questions = is_dota_app(app)
        && editor
            .questions
            .iter()
            .all(|edit| edit.text.trim().is_empty());
    let fields = editor.questions.iter().enumerate().map(|(index, edit)| {
        el().key(format!("question-{index}")).w_full().child(
            TextInput::new(edit)
                .width(None)
                .label(labels[index])
                .placeholder(examples[index])
                .invalid(question_is_too_long(&edit.text))
                .on_edit(move |editor: &mut GameEditor| &mut editor.questions[index])
                .build(k),
        )
    });
    let form = col()
        .w_full()
        .gap(8.0)
        .child(ui::hint(k, tr(
            "Add questions you can pick from the overlay. Leave all three fields empty to use Cue's suggestions.",
            "Oyun panelinden seçebileceğiniz sorular ekleyin. Cue'nun önerilerini kullanmak için üç alanı da boş bırakın.",
        )))
        .children(fields)
        .children(offer_dota_questions.then(|| {
            row().key("dota-questions").child(
                Button::new(tr("Fill with Dota 2 questions", "Dota 2 sorularını doldur"))
                    .variant(ButtonVariant::Outline)
                    .on_press(GameEditor::fill_dota_questions)
                    .build(k),
            )
        }));
    ui::card(k, "questions", [ui::padded("question-fields", form)])
}

fn appearance_fields(k: &Kit, layer: &mut Vec<El>, editor: &GameEditor) -> El {
    let label = tr("Customize for this game", "Bu oyun için özelleştir");
    let appearance = editor.draft.overlay.as_ref();
    let mut fields = vec![ui::setting(
        k,
        "use-profile-appearance",
        label,
        Some(
            tr(
                "Turn on to set this game's theme, opacity and text size.",
                "Bu oyunun temasını, opaklığını ve yazı boyutunu ayarlamak için etkinleştirin.",
            )
            .into(),
        ),
        Switch::new(appearance.is_some())
            .label(label)
            .hide_label()
            .on_toggle(GameEditor::toggle_appearance)
            .build(k),
    )];
    if let Some(appearance) = appearance {
        let label = tr("Theme", "Tema");
        let options = THEMES
            .iter()
            .map(|theme| SelectOption::new(theme.id, theme.label()));
        let theme = Select::options("profile-theme", options)
            .label(label)
            .current(Some(themes::find(&appearance.theme).id))
            .appearance(SelectAppearance::Field)
            .fill()
            .match_trigger_width()
            .open_state(&editor.theme_picker, |editor: &mut GameEditor| {
                &mut editor.theme_picker
            })
            .on_choose(|editor: &mut GameEditor, id, _| {
                if let Some(appearance) = &mut editor.draft.overlay {
                    appearance.theme = id.to_owned();
                }
            })
            .build(k, layer);
        fields.push(ui::stacked(k, "theme-field", label, None, theme));

        let label = tr("Background opacity", "Arka plan opaklığı");
        let percent = (appearance.opacity() * 100.0).round();
        let displayed = tr("{percent}%", "%{percent}").replace("{percent}", &percent.to_string());
        let opacity = Slider::new("profile-opacity", appearance.opacity())
            .range(OverlaySettings::MIN_OPACITY..=1.0)
            .step(0.05)
            .label(label)
            .hide_label()
            .fill()
            .on_change(|editor: &mut GameEditor, opacity, _| {
                if let Some(appearance) = &mut editor.draft.overlay {
                    appearance.opacity = opacity;
                }
            })
            .build(k);
        fields.push(ui::stacked(
            k,
            "opacity-field",
            format!("{label} · {displayed}"),
            None,
            opacity,
        ));

        let label = tr("Text size", "Yazı boyutu");
        let labels = TextSize::ALL.map(text_size_label);
        let selected = TextSize::ALL
            .iter()
            .position(|size| *size == appearance.text_size);
        let size = SegmentedControl::new(&labels, selected)
            .label(label)
            .fit()
            .on_pick(|editor: &mut GameEditor, index, _| {
                if let (Some(appearance), Some(size)) =
                    (&mut editor.draft.overlay, TextSize::ALL.get(index))
                {
                    appearance.text_size = *size;
                }
            })
            .build(k);
        fields.push(ui::stacked(k, "size-field", label, None, size));
    }
    ui::card(k, "appearance", fields)
}

fn view(editor: &GameEditor, cx: &mut Cx<GameEditor>) -> El {
    let k = themes::window_kit();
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
                        tr("New game profile", "Yeni oyun profili")
                    } else {
                        &editor.draft.name
                    },
                    tr(
                        "Choose how Cue helps when you ask about this game.",
                        "Bu oyunla ilgili soru sorduğunuzda Cue'nun nasıl yardımcı olacağını seçin.",
                    ),
                )),
        )
        .children(editor.is_new.then(|| {
            el().key("unsaved").child(
                Badge::new(tr("Unsaved", "Kaydedilmedi"))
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
                tr("Name", "Ad"),
                None,
                TextInput::new(&editor.name)
                    .width(None)
                    .label(tr("Name", "Ad"))
                    .placeholder("Elden Ring")
                    .on_edit(|editor: &mut GameEditor| &mut editor.name)
                    .build(k),
            ),
            ui::stacked(
                k,
                "app",
                tr("App", "Uygulama"),
                Some(tr(
                    "The captured app. Cue uses this profile when the app is in front.",
                    "Yakalanan uygulama. Cue bu profili uygulama ön plandayken kullanır.",
                ).into()),
                TextInput::new(&editor.app)
                    .width(None)
                    .label(tr("App", "Uygulama"))
                    .placeholder("eldenring")
                    .on_edit(|editor: &mut GameEditor| &mut editor.app)
                    .build(k),
            ),
            ui::stacked(
                k,
                "title",
                tr("Window title contains", "Pencere başlığında geçen metin"),
                Some(tr(
                    "Use this to distinguish games that share an app, like Java or an emulator.",
                    "Java veya emülatör gibi aynı uygulamayı paylaşan oyunları ayırt etmek için kullanın.",
                ).into()),
                TextInput::new(&editor.title)
                    .width(None)
                    .label(tr("Window title contains", "Pencere başlığında geçen metin"))
                    .placeholder(tr("Optional", "İsteğe bağlı"))
                    .on_edit(|editor: &mut GameEditor| &mut editor.title)
                    .build(k),
            ),
        ],
    );
    let levels = HintLevel::ALL.map(hint_level_label);
    let levels = [tr("Default", "Varsayılan"), levels[0], levels[1], levels[2]];
    let level = editor.draft.hint_level.map_or(Some(0), |current| {
        let index = HintLevel::ALL.iter().position(|level| *level == current)?;
        Some(index + 1)
    });
    let hint_level = ui::stacked(
        k,
        "hint-level",
        tr("Help level", "Yardım düzeyi"),
        Some(
            tr(
                "How much answers about this game give away. Default follows Settings.",
                "Bu oyunla ilgili yanıtların çözümün ne kadarını vereceği. Varsayılan, Ayarlar'daki düzeyi kullanır.",
            )
            .into(),
        ),
        SegmentedControl::new(&levels, level)
            .label(tr("Help level", "Yardım düzeyi"))
            .fit()
            .on_pick(|editor: &mut GameEditor, index, _| {
                editor.draft.hint_level = index
                    .checked_sub(1)
                    .and_then(|index| HintLevel::ALL.get(index).copied());
            })
            .build(k),
    );
    let notes = ui::card(
        k,
        "notes-card",
        [hint_level, ui::stacked(
            k,
            "notes",
            tr("Notes for Cue", "Cue için notlar"),
            Some(tr(
                "Cue sends these notes with each question about this game.",
                "Cue bu notları oyunla ilgili her soruyla birlikte gönderir.",
            ).into()),
            TextArea::new(&editor.notes)
                .width(None)
                .label(tr("Notes for Cue", "Cue için notlar"))
                .auto_grow(5, 14)
                .placeholder(tr(
                    "Difficulty, your build or class, where you are, how much you want spoiled…",
                    "Zorluk, karakter yapınız veya sınıfınız, oyun ilerlemeniz, ne kadar ipucu istediğiniz…",
                ))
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
            Button::new(tr("Save", "Kaydet"))
                .variant(ButtonVariant::Contrast)
                .on_press(|editor: &mut GameEditor| editor.save())
                .build(k),
        )
        .child(el().key("spacer").grow(1.0))
        .children((!editor.is_new).then(|| {
            el().key("delete").child(
                Button::new(tr("Delete profile", "Profili sil"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(|editor: &mut GameEditor, tx: &mut Tx| editor.delete(tx))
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
        .children(is_dota_app(&editor.app.text).then(|| {
            let language = editor.hub.state().config.language;
            dota_fields(k, &mut layer, editor, language)
        }))
        .child(ui::group(
            k,
            "game-group",
            tr("Game matching", "Oyun eşleştirme"),
            game,
        ))
        .child(ui::group(
            k,
            "questions-group",
            tr("Quick questions", "Hızlı sorular"),
            quick_questions(k, editor),
        ))
        .child(ui::group(
            k,
            "appearance-group",
            tr("Overlay appearance", "Oyun panelinin görünümü"),
            appearance_fields(k, &mut layer, editor),
        ))
        .child(ui::group(
            k,
            "notes-group",
            tr("How Cue helps", "Cue nasıl yardımcı olsun"),
            notes,
        ))
        .child(ui::group(
            k,
            "models-group",
            tr("Models", "Modeller"),
            models,
        ));
    let footer = col()
        .key("footer")
        .w_full()
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .w_full()
                .px(24.0)
                .py(12.0)
                .gap(8.0)
                .children(message)
                .child(actions),
        );
    let window = col()
        .key("window")
        .w_full()
        .h_full()
        .pt(ui::titlebar_space(cx.titlebar_inset()))
        .fill(k.c.page)
        .child(
            el().key("body")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(k.scroll_bar(page)),
        )
        .child(footer);
    rune_kit::root(window, layer)
}

/// The editor window, made hidden at startup and reused for every profile, so there's only
/// ever one.
pub fn window(hub: &Hub) -> WindowSpec<GameEditor> {
    let spec = AppSpec {
        scenes: &[("dota", |editor: &mut GameEditor| {
            let mut game = GameProfile::for_window("dota2", "Dota 2");
            game.name = "Dota 2".into();
            game.dota = Some(DotaProfile {
                hero: "Crystal Maiden".into(),
                role: Some(DotaRole::HardSupport),
                play_style: Some(DotaPlayStyle::Cautious),
            });
            editor.load(game, false);
        })],
        min_size: Some((420.0, 480.0)),
        ..AppSpec::new(window_title(), (520.0, 720.0), detached, view)
    };
    WindowSpec::new(WINDOW_KEY, spec)
        .state(GameEditor::new(hub.clone()))
        .options(WindowOptions::default().visible(false))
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
    editor.update(move |editor, tx| {
        editor.load(profile, is_new);
        tx.set_title(window_title());
    });
    editor.open();
}

fn window_title() -> &'static str {
    tr("Game profile", "Oyun profili")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cue_core::OverlayPosition;

    #[test]
    fn new_appearance_override_starts_from_the_global_look() {
        let mut state = AppState::in_memory();
        state.config.overlay = OverlaySettings {
            theme: "ocean".into(),
            opacity: 0.45,
            text_size: TextSize::Large,
            position: Some(OverlayPosition { x: 15.0, y: 30.0 }),
            compact: false,
        };
        let mut editor = GameEditor::new(Hub::new(state));
        editor.toggle_appearance();
        assert_eq!(
            editor.draft.overlay,
            Some(OverlaySettings {
                theme: "ocean".into(),
                opacity: 0.45,
                text_size: TextSize::Large,
                ..OverlaySettings::default()
            })
        );
        editor.toggle_appearance();
        assert!(editor.draft.overlay.is_none());
    }

    #[test]
    fn dota_preferences_load_into_the_editor_and_clear_when_switching_games() {
        let mut editor = GameEditor::new(Hub::new(AppState::in_memory()));
        let mut game = GameProfile::for_window("dota2", "Dota 2");
        let dota = DotaProfile {
            hero: "Crystal Maiden".into(),
            role: Some(DotaRole::HardSupport),
            play_style: Some(DotaPlayStyle::Cautious),
        };
        game.dota = Some(dota.clone());
        editor.load(game, false);
        assert_eq!(editor.dota_preferences(), dota);
        editor.fill_dota_questions();
        assert!(!editor.questions[2].text.is_empty());
        editor.load(GameProfile::for_window("Other", "Other"), true);
        assert!(editor.dota_preferences().is_empty());
        assert!(editor.questions.iter().all(|q| q.text.is_empty()));
    }

    #[test]
    fn failed_save_leaves_the_live_config_unchanged() {
        let hub = Hub::new(AppState::in_memory());
        let mut editor = GameEditor::new(hub.clone());
        editor.load(GameProfile::for_window("dota2", "Dota 2"), true);
        editor.questions[0] = TextEdit::new("  Which item should I buy?  ");
        editor.save();

        assert!(editor.is_new);
        assert!(matches!(editor.message, Some(Notice::Error(_))));
        assert!(hub.state().config.games.is_empty());
        assert_eq!(editor.draft.questions, ["Which item should I buy?"]);
    }
}
