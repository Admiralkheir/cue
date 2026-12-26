//! Moves on to the player's fallback model when the picked one fails without answering.

use cue_core::{Config, GameProfile, ModelRef, ProviderAccount, Tier};

use super::request_target;
use crate::i18n::{account_label, tr};

/// A model to ask and the account that pays for it.
#[derive(Debug, PartialEq)]
pub(super) struct Target {
    pub account: ProviderAccount,
    pub model: String,
}

impl Target {
    pub fn label(&self) -> String {
        format!("{} · {}", self.model, account_label(&self.account))
    }
}

/// The picked model and, if the player chose one, the model to try after it.
pub(super) fn targets(
    config: &Config,
    tier: Tier,
    game: Option<&GameProfile>,
) -> Option<(Target, Option<Target>)> {
    let (account, model) = request_target(config, tier, game)?;
    let picked = ModelRef {
        account_id: account.id.clone(),
        model: model.to_owned(),
    };
    let fallback = config.fallback_for(&picked).and_then(|fallback| {
        Some(Target {
            account: config.account(&fallback.account_id)?.clone(),
            model: fallback.model.clone(),
        })
    });
    let picked = Target {
        account: account.clone(),
        model: picked.model,
    };
    Some((picked, fallback))
}

pub(super) struct Answered<'a, T> {
    pub answer: T,
    /// Who gave it, and who the player pays.
    pub target: &'a Target,
    pub switched: Option<Switched>,
}

/// Why the picked model isn't the one that answered.
pub(super) struct Switched {
    pub notice: String,
    pub error: String,
}

/// Asks the picked model, then the fallback if that fails. `switch` says whether that's still
/// welcome: not once text has arrived or the player pressed stop.
pub(super) fn ask<'a, T>(
    picked: &'a Target,
    fallback: Option<&'a Target>,
    switch: &dyn Fn(&Target) -> bool,
    ask: &dyn Fn(&Target) -> Result<T, String>,
) -> Result<Answered<'a, T>, String> {
    let error = match ask(picked) {
        Ok(answer) => {
            return Ok(Answered {
                answer,
                target: picked,
                switched: None,
            });
        }
        Err(error) => error,
    };
    let Some(fallback) = fallback.filter(|fallback| switch(fallback)) else {
        return Err(error);
    };
    match ask(fallback) {
        Ok(answer) => Ok(Answered {
            answer,
            target: fallback,
            switched: Some(Switched {
                notice: tr(
                    "{picked} couldn't answer, so {fallback} did.",
                    "{picked} yanıt veremedi, {fallback} yanıtladı.",
                )
                .replace("{picked}", &picked.model)
                .replace("{fallback}", &fallback.model),
                error,
            }),
        }),
        Err(second) => Err(format!("{error}\n{second}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cue_core::ProviderKind;
    use std::cell::RefCell;

    fn target(model: &str) -> Target {
        Target {
            account: ProviderAccount {
                id: "account".into(),
                kind: ProviderKind::Ollama,
                label: None,
                base_url: None,
            },
            model: model.into(),
        }
    }

    /// Asks "picked" and "fallback", of which only `working` answers. Returns who was asked too.
    fn run(working: &str, welcome: bool) -> (Result<(String, bool), String>, Vec<String>) {
        let (picked, fallback) = (target("picked"), target("fallback"));
        let asked = RefCell::new(Vec::new());
        let result = ask(&picked, Some(&fallback), &|_| welcome, &|target| {
            asked.borrow_mut().push(target.model.clone());
            if target.model == working {
                Ok(())
            } else {
                Err(format!("{} failed", target.model))
            }
        })
        .map(|answered| (answered.target.model.clone(), answered.switched.is_some()));
        (result, asked.into_inner())
    }

    #[test]
    fn the_fallback_is_only_asked_when_the_picked_model_fails() {
        let (result, asked) = run("picked", true);
        assert_eq!(result, Ok(("picked".into(), false)));
        assert_eq!(asked, ["picked"]);

        let (result, asked) = run("fallback", true);
        assert_eq!(result, Ok(("fallback".into(), true)));
        assert_eq!(asked, ["picked", "fallback"]);
    }

    #[test]
    fn a_stopped_or_half_given_answer_never_reaches_the_fallback() {
        let (result, asked) = run("fallback", false);
        assert_eq!(result, Err("picked failed".into()));
        assert_eq!(asked, ["picked"]);
    }

    #[test]
    fn both_errors_show_when_neither_model_answers() {
        let (result, _) = run("none", true);
        assert_eq!(result, Err("picked failed\nfallback failed".into()));
    }

    #[test]
    fn nothing_goes_to_another_model_until_the_player_picks_a_fallback() {
        let model = |id: &str| {
            Some(ModelRef {
                account_id: "account".into(),
                model: id.into(),
            })
        };
        let mut config = Config {
            accounts: vec![target("").account],
            fast_model: model("fast"),
            ..Config::default()
        };
        let fallback = |config: &Config| targets(config, Tier::Fast, None).unwrap().1;
        assert_eq!(fallback(&config), None);

        config.fallback_model = model("other");
        assert_eq!(fallback(&config), Some(target("other")));

        config.fallback_model = model("fast");
        assert_eq!(fallback(&config), None, "it just failed");
    }
}
