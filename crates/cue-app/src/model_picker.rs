//! The model dropdown shared by the settings window and the game profile editor.

use std::collections::HashMap;

use cue_core::{AccountModels, Config, ModelInfo, ModelRef};
use rune_kit::SelectOption;

use crate::i18n::{account_label, tr};

/// Stands between the account and the model in a choice's id. Neither can contain it.
const ID_SEPARATOR: char = '\u{1f}';
/// The id of the entry that falls back to the global pick.
const DEFAULT_ID: &str = "default";

/// One entry in a model picker. `None` stands for "use the default model".
#[derive(Clone)]
pub struct ModelChoice {
    title: String,
    value: Option<ModelRef>,
}

impl ModelChoice {
    /// Whether this entry stands for `model`.
    pub fn is(&self, model: &ModelRef) -> bool {
        self.value.as_ref() == Some(model)
    }

    pub fn option(&self) -> SelectOption {
        SelectOption::new(id_of(&self.value), self.title.clone())
    }
}

/// The id a dropdown knows a pick by.
pub fn id_of(model: &Option<ModelRef>) -> String {
    match model {
        Some(model) => format!("{}{ID_SEPARATOR}{}", model.account_id, model.model),
        None => DEFAULT_ID.to_owned(),
    }
}

/// The pick behind a dropdown id: `Some(None)` for the default entry, `None` for an id no
/// picker made.
pub fn from_id(id: &str) -> Option<Option<ModelRef>> {
    if id == DEFAULT_ID {
        return Some(None);
    }
    let (account_id, model) = id.split_once(ID_SEPARATOR)?;
    Some(Some(ModelRef {
        account_id: account_id.to_owned(),
        model: model.to_owned(),
    }))
}

/// The accounts whose model lists have loaded, in the user's order.
pub fn available<'a>(
    config: &'a Config,
    models: &'a HashMap<String, Vec<ModelInfo>>,
) -> Vec<AccountModels<'a>> {
    config
        .accounts
        .iter()
        .filter_map(|account| {
            let models = models.get(&account.id)?;
            Some(AccountModels { account, models })
        })
        .collect()
}

/// Every model the user's keys reach that can take a screenshot, labeled with its account.
pub fn choices(
    available: &[AccountModels<'_>],
    recommended: Option<&ModelRef>,
) -> Vec<ModelChoice> {
    available
        .iter()
        .flat_map(|entry| {
            entry
                .models
                .iter()
                .filter(|model| model.vision != Some(false))
                .map(move |model| {
                    let value = ModelRef {
                        account_id: entry.account.id.clone(),
                        model: model.id.clone(),
                    };
                    let name = model.display_name.as_deref().unwrap_or(&model.id);
                    let badge = if recommended == Some(&value) {
                        tr(" (recommended)", " (önerilen)")
                    } else {
                        ""
                    };
                    ModelChoice {
                        title: format!("{name} · {}{badge}", account_label(entry.account)),
                        value: Some(value),
                    }
                })
        })
        .collect()
}

/// A first entry for leaving an optional model out.
pub fn none_choice() -> ModelChoice {
    ModelChoice {
        title: tr("None", "Yok").to_owned(),
        value: None,
    }
}

/// A first entry that falls back to the global pick, described as `default_label`.
pub fn default_choice(default_label: &str) -> ModelChoice {
    ModelChoice {
        title: format!(
            "{} ({default_label})",
            tr("Use the default", "Varsayılanı kullan")
        ),
        value: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let model = Some(ModelRef {
            account_id: "anthropic-1".into(),
            model: "claude-haiku-5-5".into(),
        });
        assert_eq!(from_id(&id_of(&model)), Some(model));
        assert_eq!(from_id(&id_of(&None)), Some(None));
        assert_eq!(from_id("made up"), None);
    }
}
