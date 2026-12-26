use std::collections::BTreeSet;

use cue_core::usage::{ModelRate, SessionTotals};
use cue_core::{Config, ModelRef, ProviderAccount};
use rune::{El, Icon, TextEdit, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Kit, Select, SelectAppearance, SelectOption, SelectState, TextInput,
};

use super::{Page, Settings, home_scene};
use crate::app_state::AppState;
use crate::i18n::{account_label, tr};
use crate::model_picker;
use crate::ui::{self, HEADING, Notice, SMALL, TITLE};
use crate::usage::format_usd;

pub(super) static USAGE_ICON: Icon = Icon {
    name: "cue-usage",
    view: 16.0,
    body: r#"<path d="M2.5 2.5V13.5H13.5M5.5 10.5V7.5M8.5 10.5V4.5M11.5 10.5V6" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) struct RateEditor {
    picker: SelectState,
    model: Option<ModelRef>,
    input: TextEdit,
    cached: TextEdit,
    output: TextEdit,
}

impl Default for RateEditor {
    fn default() -> Self {
        Self {
            picker: SelectState::new(),
            model: None,
            input: TextEdit::new(""),
            cached: TextEdit::new(""),
            output: TextEdit::new(""),
        }
    }
}

impl RateEditor {
    fn select(&mut self, model: ModelRef, rate: Option<&ModelRate>) {
        self.input.replace_text(
            rate.map_or_else(String::new, |rate| rate.input_usd_per_million.to_string()),
        );
        self.cached.replace_text(
            rate.and_then(|rate| rate.cached_input_usd_per_million)
                .map_or_else(String::new, |rate| rate.to_string()),
        );
        self.output.replace_text(
            rate.map_or_else(String::new, |rate| rate.output_usd_per_million.to_string()),
        );
        self.model = Some(model);
    }
}

fn select_rate(settings: &mut Settings, id: &str) {
    if let Some(Some(model)) = model_picker::from_id(id) {
        let state = settings.hub.state();
        let rate = state.config.model_rate(&model.account_id, &model.model);
        settings.usage_editor.select(model, rate);
    }
}

fn parse_rate(text: &str) -> Option<f64> {
    let value = text.trim().replace(',', ".").parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// `Some(None)` when the field was left blank, `None` when it isn't a rate.
fn parse_optional_rate(text: &str) -> Option<Option<f64>> {
    if text.trim().is_empty() {
        Some(None)
    } else {
        parse_rate(text).map(Some)
    }
}

fn change_rate(settings: &mut Settings, remove: bool) {
    let Some(model) = settings.usage_editor.model.clone() else {
        return;
    };
    let rate = if remove {
        None
    } else {
        let (
            Some(input_usd_per_million),
            Some(cached_input_usd_per_million),
            Some(output_usd_per_million),
        ) = (
            parse_rate(&settings.usage_editor.input.text),
            parse_optional_rate(&settings.usage_editor.cached.text),
            parse_rate(&settings.usage_editor.output.text),
        )
        else {
            settings.tell(Notice::Error(
                tr(
                    "Enter a number of zero or higher for each rate. Only the cached rate can stay blank.",
                    "Her ücret için sıfır veya daha büyük bir sayı girin. Yalnızca önbellek ücreti boş kalabilir.",
                )
                .into(),
            ));
            return;
        };
        Some(ModelRate {
            model: model.clone(),
            input_usd_per_million,
            cached_input_usd_per_million,
            output_usd_per_million,
        })
    };
    let saved = {
        let mut state = settings.hub.state();
        if state.config.account(&model.account_id).is_none() {
            return;
        }
        let previous = state.config.model_rates.clone();
        state
            .config
            .model_rates
            .retain(|entry| entry.model != model);
        state.config.model_rates.extend(rate.clone());
        let saved = state.save();
        if saved.is_err() {
            state.config.model_rates = previous;
        }
        saved
    };
    match saved {
        Ok(()) => {
            settings.usage_editor.select(model, rate.as_ref());
            let message = if remove {
                tr(
                    "Rates removed. Usage counts are unchanged.",
                    "Ücretler kaldırıldı. Kullanım sayıları korundu.",
                )
            } else {
                tr(
                    "Rates saved. Session estimates updated.",
                    "Ücretler kaydedildi. Oturum tahminleri güncellendi.",
                )
            };
            settings.tell(Notice::Info(message.into()));
        }
        Err(err) => settings.tell(Notice::Error(format!(
            "{} {err:#}",
            tr("Couldn't save settings.", "Ayarlar kaydedilemedi.")
        ))),
    }
}

fn metric(k: &Kit, label: &str, value: String, detail: Option<String>) -> El {
    col()
        .key(label)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(ui::hint(k, label))
        .child(ui::paragraph(value, TITLE, k.c.text_base))
        .children(detail.map(|detail| ui::hint(k, detail)))
}

fn estimate(state: &AppState, account_id: &str, model: &str, counts: SessionTotals) -> Option<f64> {
    state.config.model_rate(account_id, model)?.estimate(
        counts.input_tokens,
        counts.cached_input_tokens,
        counts.output_tokens,
    )
}

fn requests(count: u64) -> String {
    let label = if count == 1 {
        tr("request", "istek")
    } else {
        tr("requests", "istek")
    };
    format!("{count} {label}")
}

fn summary(k: &Kit, state: &AppState) -> El {
    let totals = state.usage.totals();
    let (estimated_cost, priced_requests) = state
        .usage
        .models()
        .filter_map(|(account_id, model, counts)| {
            let cost = estimate(state, account_id, model, counts)?;
            Some((cost, counts.token_reports))
        })
        .fold(
            (0.0, 0u64),
            |(cost, requests), (model_cost, model_requests)| {
                (cost + model_cost, requests.saturating_add(model_requests))
            },
        );
    let cost = if priced_requests > 0 && estimated_cost.is_finite() {
        format_usd(estimated_cost)
    } else {
        "—".into()
    };
    let coverage = (priced_requests > 0 && priced_requests < totals.requests).then(|| {
        format!(
            "{priced_requests}/{} {}",
            totals.requests,
            tr("requests priced", "istek hesaplandı")
        )
    });
    let overview = ui::setting(
        k,
        "session",
        tr("This session", "Bu oturum"),
        Some(format!(
            "{} · {} {}",
            requests(totals.requests),
            totals.web_searches,
            if totals.web_searches == 1 {
                tr("web search", "web araması")
            } else {
                tr("web searches", "web araması")
            },
        )),
        Button::new(tr("Reset session", "Oturumu sıfırla"))
            .variant(ButtonVariant::Ghost)
            .disabled(totals.requests == 0)
            .on_press(|settings: &mut Settings| settings.hub.state().usage = Default::default())
            .build(k),
    );
    let metrics = row()
        .key("metrics")
        .w_full()
        .gap(12.0)
        .child(metric(
            k,
            tr("Input tokens", "Girdi tokenları"),
            totals.input_tokens.to_string(),
            None,
        ))
        .child(metric(
            k,
            tr("Output tokens", "Çıktı tokenları"),
            totals.output_tokens.to_string(),
            None,
        ))
        .child(metric(
            k,
            tr("Est. token cost", "Tahmini token maliyeti"),
            cost,
            coverage,
        ));
    ui::card(k, "summary", [overview, ui::padded("counts", metrics)])
}

fn usage_account_label(config: &Config, account: &ProviderAccount) -> String {
    let label = account_label(account);
    let mut matching = config
        .accounts
        .iter()
        .filter(|entry| account_label(entry) == label)
        .peekable();
    let order = matching
        .by_ref()
        .take_while(|entry| entry.id != account.id)
        .count();
    if order > 0 || matching.peek().is_some() {
        format!("{label} {}", order + 1)
    } else {
        label.to_owned()
    }
}

fn model_usage(k: &Kit, state: &AppState) -> El {
    let mut rows = Vec::new();
    for (index, (account_id, model, counts)) in state.usage.models().enumerate() {
        let account = state.config.account(account_id).map_or_else(
            || tr("Removed account", "Kaldırılmış hesap").to_owned(),
            |account| usage_account_label(&state.config, account),
        );
        let estimate = estimate(state, account_id, model, counts)
            .map_or_else(|| tr("No estimate", "Tahmin yok").to_owned(), format_usd);
        let tokens = if counts.token_reports == 0 {
            tr("Token counts unavailable", "Token sayısı bildirilmedi").to_owned()
        } else {
            let cached = match counts.cached_input_tokens {
                0 => String::new(),
                count => format!(" ({count} {})", tr("cached", "önbellekten")),
            };
            format!(
                "{} {}{cached} / {} {}",
                counts.input_tokens,
                tr("in", "girdi"),
                counts.output_tokens,
                tr("out", "çıktı")
            )
        };
        rows.push(ui::setting(
            k,
            format!("model-{index}"),
            model,
            Some(format!(
                "{account} · {} · {tokens}",
                requests(counts.requests)
            )),
            text(estimate).font(HEADING).color(k.c.text_base),
        ));
    }
    if rows.is_empty() {
        rows.push(ui::empty(
            k,
            "no-usage",
            &USAGE_ICON,
            tr("No requests yet", "Henüz istek yok"),
            tr(
                "Ask a question in the overlay to see usage here.",
                "Kullanım verilerini görmek için oyun panelinden bir soru sorun.",
            ),
        ));
    }
    ui::group(
        k,
        "by-model",
        tr("By model", "Modele göre"),
        ui::card(k, "model-usage", rows),
    )
}

fn rate_options(state: &AppState) -> Vec<SelectOption> {
    let mut options = Vec::new();
    for account in &state.config.accounts {
        let mut models = BTreeSet::new();
        if let Some(listed) = state.models.get(&account.id) {
            models.extend(
                listed
                    .iter()
                    .filter(|model| model.vision != Some(false))
                    .map(|model| model.id.as_str()),
            );
        }
        let config = &state.config;
        let picks = [
            &config.fast_model,
            &config.deep_model,
            &config.fallback_model,
        ]
        .into_iter()
        .chain(
            config
                .games
                .iter()
                .flat_map(|game| [&game.fast_model, &game.deep_model]),
        )
        .flatten()
        .chain(config.model_rates.iter().map(|rate| &rate.model));
        models.extend(
            picks
                .filter(|pick| pick.account_id == account.id)
                .map(|pick| pick.model.as_str()),
        );
        models.extend(
            state
                .usage
                .models()
                .filter(|(id, _, _)| *id == account.id)
                .map(|(_, model, _)| model),
        );
        let label = usage_account_label(&state.config, account);
        options.extend(models.into_iter().map(|model| {
            let choice = Some(ModelRef {
                account_id: account.id.clone(),
                model: model.to_owned(),
            });
            SelectOption::new(model_picker::id_of(&choice), format!("{model} · {label}"))
        }));
    }
    options
}

fn rate_editor(k: &Kit, layer: &mut Vec<El>, settings: &Settings, state: &AppState) -> El {
    let editor = &settings.usage_editor;
    let options = rate_options(state);
    let current = editor
        .model
        .as_ref()
        .map(|model| model_picker::id_of(&Some(model.clone())))
        .filter(|id| options.iter().any(|option| option.id() == id.as_str()));
    let currency_note = tr(
        "Enter your rates in USD per million tokens. Leave the cached rate blank to price input read from the provider's cache like the rest. Estimates use current rates and exclude web search, cache write and other fees.",
        "Ücretleri milyon token başına USD olarak girin. Önbellek ücretini boş bırakırsanız önbellekten okunan girdi normal girdi fiyatıyla hesaplanır. Tahminler güncel ücretleri kullanır. Web araması, önbelleğe yazma ve diğer ücretler dahil değildir.",
    );
    let mut rows = Vec::new();
    if options.is_empty() {
        rows.push(ui::padded("no-models", ui::hint(k, tr(
            "Connect a provider and load its models to set optional prices.",
            "İsteğe bağlı ücretleri belirlemek için bir sağlayıcı bağlayıp modellerini yükleyin.",
        ))));
    } else {
        let picker = Select::options("rate-model", options)
            .label(tr("Model", "Model"))
            .placeholder(tr("Choose a model", "Bir model seçin"))
            .current(current.as_deref())
            .appearance(SelectAppearance::Field)
            .fill()
            .match_trigger_width()
            .open_state(&editor.picker, |settings: &mut Settings| {
                &mut settings.usage_editor.picker
            })
            .on_choose(|settings, id, _| select_rate(settings, id))
            .build(k, layer);
        rows.push(ui::stacked(
            k,
            "rate-model",
            tr("Model", "Model"),
            Some(currency_note.to_owned()),
            picker,
        ));
    }
    if let Some(model) = editor.model.as_ref().filter(|_| current.is_some()) {
        let labels = [
            tr("Input rate", "Girdi ücreti"),
            tr("Cached rate (optional)", "Önbellek (isteğe bağlı)"),
            tr("Output rate", "Çıktı ücreti"),
        ];
        let placeholder = tr("0.00", "0,00");
        let input = TextInput::new(&editor.input)
            .width(None)
            .label(labels[0])
            .placeholder(placeholder)
            .on_edit(|settings: &mut Settings| &mut settings.usage_editor.input)
            .on_submit(|settings: &mut Settings, _| change_rate(settings, false))
            .build(k);
        let cached = TextInput::new(&editor.cached)
            .width(None)
            .label(labels[1])
            .placeholder(placeholder)
            .on_edit(|settings: &mut Settings| &mut settings.usage_editor.cached)
            .on_submit(|settings: &mut Settings, _| change_rate(settings, false))
            .build(k);
        let output = TextInput::new(&editor.output)
            .width(None)
            .label(labels[2])
            .placeholder(placeholder)
            .on_edit(|settings: &mut Settings| &mut settings.usage_editor.output)
            .on_submit(|settings: &mut Settings, _| change_rate(settings, false))
            .build(k);
        let fields = row().key("rate-fields").w_full().gap(8.0).children(
            labels
                .into_iter()
                .zip([input, cached, output])
                .map(|(label, field)| {
                    col()
                        .key(label)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(text(label).font(SMALL).color(k.c.text_muted))
                        .child(el().w_full().child(field))
                }),
        );
        let has_rate = state
            .config
            .model_rate(&model.account_id, &model.model)
            .is_some();
        let actions = row()
            .key("actions")
            .gap(8.0)
            .child(
                Button::new(tr("Save rates", "Ücretleri kaydet"))
                    .variant(ButtonVariant::Contrast)
                    .on_press(|settings: &mut Settings| change_rate(settings, false))
                    .build(k),
            )
            .children(has_rate.then(|| {
                Button::new(tr("Remove rates", "Ücretleri kaldır"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(|settings: &mut Settings| change_rate(settings, true))
                    .build(k)
            }));
        rows.push(ui::padded(
            "rate-inputs",
            col().gap(8.0).child(fields).child(actions),
        ));
    }
    ui::group(
        k,
        "prices",
        tr("Model rates", "Model ücretleri"),
        ui::card(k, "rate-editor", rows),
    )
}

pub(super) fn page(k: &Kit, layer: &mut Vec<El>, settings: &Settings, state: &AppState) -> Vec<El> {
    vec![
        ui::page_header(
            k,
            Page::Usage.title(),
            tr(
                "Counts come from providers and reset when you quit Cue.",
                "Sağlayıcıların bildirdiği kullanım sayıları Cue'yu kapattığınızda sıfırlanır.",
            ),
        ),
        summary(k, state),
        model_usage(k, state),
        rate_editor(k, layer, settings, state),
    ]
}

pub(super) fn scene(settings: &mut Settings) {
    use cue_core::providers::Usage;

    home_scene(settings);
    settings.page = Page::Usage;
    let mut state = settings.hub.state();
    let model = state.config.fast_model.clone().expect("preview model");
    let rate = ModelRate {
        model: model.clone(),
        input_usd_per_million: 1.0,
        cached_input_usd_per_million: Some(0.1),
        output_usd_per_million: 2.0,
    };
    state.config.model_rates.push(rate.clone());
    for (model, input, cached, output, searches) in [
        ("claude-haiku", 1634, 0, 382, 0),
        ("claude-haiku", 2036, 1610, 314, 0),
        ("claude-sonnet", 2920, 0, 745, 1),
    ] {
        state.record_usage(
            "preview-account",
            model,
            &Usage {
                input_tokens: input,
                cached_input_tokens: cached,
                output_tokens: output,
                web_searches: searches,
            },
        );
    }
    settings.usage_editor.select(model, Some(&rate));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_save_keeps_the_existing_rate_and_usage_totals() {
        let hub = crate::app_state::Hub::new(AppState::in_memory());
        let mut settings = Settings::new(hub.clone());
        scene(&mut settings);
        let original = hub.state().config.model_rates.clone();
        let counts = hub.state().usage.totals();
        settings.usage_editor.input.replace_text("8,90");
        change_rate(&mut settings, false);
        assert!(matches!(settings.notice, Some((_, Notice::Error(_)))));
        assert_eq!(hub.state().config.model_rates, original);
        change_rate(&mut settings, true);
        assert_eq!(hub.state().config.model_rates, original);
        assert_eq!(hub.state().usage.totals(), counts);
    }

    #[test]
    fn a_blank_cached_rate_is_allowed_but_a_wrong_one_is_not() {
        assert_eq!(parse_optional_rate("  "), Some(None));
        assert_eq!(parse_optional_rate("0,1"), Some(Some(0.1)));
        assert_eq!(parse_optional_rate("free"), None);
    }

    #[test]
    fn accepts_decimal_rates_in_either_interface_language() {
        assert_eq!(parse_rate("0"), Some(0.0));
        assert_eq!(parse_rate(" 1.25 "), Some(1.25));
        assert_eq!(parse_rate("1,25"), Some(1.25));
        for invalid in ["", "-1", "nan", "inf", "1.,25"] {
            assert_eq!(parse_rate(invalid), None, "{invalid}");
        }
    }
}
