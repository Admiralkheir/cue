//! Suggests a model for each tier from the models the user's keys can reach.
//! These are only suggestions; the user always makes the final pick.

use serde::{Deserialize, Serialize};

use crate::provider::{ModelInfo, ModelRef, ProviderAccount, ProviderKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Default for quick in-game questions: low latency, low cost.
    Fast,
    /// "Think deeper" for strategy questions: slower, more capable.
    Deep,
}

/// The models one account listed.
#[derive(Debug, Clone, Copy)]
pub struct AccountModels<'a> {
    pub account: &'a ProviderAccount,
    pub models: &'a [ModelInfo],
}

/// Preferred model ids for a provider and tier, best first. Every one takes images.
fn preferences(kind: ProviderKind, tier: Tier) -> &'static [&'static str] {
    match (kind, tier) {
        (
            ProviderKind::Anthropic | ProviderKind::OpenCodeZen | ProviderKind::OpenCodeGo,
            Tier::Fast,
        ) => &["claude-haiku-5-5", "claude-haiku-4-5"],
        (
            ProviderKind::Anthropic | ProviderKind::OpenCodeZen | ProviderKind::OpenCodeGo,
            Tier::Deep,
        ) => &[
            "claude-sonnet-5-6",
            "claude-sonnet-5-5",
            "claude-sonnet-5",
            "claude-opus-5-6",
            "claude-opus-5-5",
        ],
        (ProviderKind::OpenAi, Tier::Fast) => &["gpt-6-luna", "gpt-6.1-terra"],
        (ProviderKind::OpenAi, Tier::Deep) => &["gpt-6.2-sol", "gpt-6.1-terra"],
        (ProviderKind::Gemini, Tier::Fast) => &["gemini-3.5-flash-lite", "gemini-3.1-flash-lite"],
        (ProviderKind::Gemini, Tier::Deep) => &["gemini-4-neon", "gemini-helium"],
        // Their models depend on the key or the computer; see `recommend`.
        (ProviderKind::Evren | ProviderKind::Ollama, _) => &[],
    }
}

/// Gateways like OpenCode Zen may namespace ids, e.g. `anthropic/claude-haiku-5-5`.
fn id_matches(model_id: &str, preferred: &str) -> bool {
    model_id == preferred || model_id.rsplit('/').next() == Some(preferred)
}

/// Picks the first account, in the user's order, that lists a preferred model for
/// `tier`, and within it the most preferred model.
pub fn recommend(tier: Tier, accounts: &[AccountModels<'_>]) -> Option<ModelRef> {
    accounts.iter().find_map(|entry| {
        // EVREN's catalog varies per key, and Ollama lists whatever is installed. Don't
        // guess a ranking when there is a choice.
        if matches!(
            entry.account.kind,
            ProviderKind::Evren | ProviderKind::Ollama
        ) {
            return match entry.models {
                [model] if model.vision == Some(true) => Some(ModelRef {
                    account_id: entry.account.id.clone(),
                    model: model.id.clone(),
                }),
                _ => None,
            };
        }
        preferences(entry.account.kind, tier)
            .iter()
            .find_map(|preferred| {
                entry
                    .models
                    .iter()
                    // Cue always sends a screenshot.
                    .find(|model| model.vision != Some(false) && id_matches(&model.id, preferred))
                    .map(|model| ModelRef {
                        account_id: entry.account.id.clone(),
                        model: model.id.clone(),
                    })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, kind: ProviderKind) -> ProviderAccount {
        ProviderAccount {
            id: id.into(),
            kind,
            label: None,
            base_url: None,
        }
    }

    fn models(ids: &[&str]) -> Vec<ModelInfo> {
        ids.iter().copied().map(ModelInfo::new).collect()
    }

    #[test]
    fn picks_most_preferred_model_the_key_can_reach() {
        let anthropic = account("a", ProviderKind::Anthropic);
        let listed = models(&["claude-opus-5-5", "claude-sonnet-5", "claude-haiku-4-5"]);
        let accounts = [AccountModels {
            account: &anthropic,
            models: &listed,
        }];

        assert_eq!(
            recommend(Tier::Fast, &accounts).map(|m| m.model).as_deref(),
            Some("claude-haiku-4-5")
        );
        assert_eq!(
            recommend(Tier::Deep, &accounts).map(|m| m.model).as_deref(),
            Some("claude-sonnet-5")
        );
    }

    #[test]
    fn falls_through_to_the_next_account() {
        let openai = account("o", ProviderKind::OpenAi);
        let zen = account("z", ProviderKind::OpenCodeZen);
        let openai_models = models(&["some-openai-model"]);
        let zen_models = models(&["anthropic/claude-haiku-5-5"]);
        let accounts = [
            AccountModels {
                account: &openai,
                models: &openai_models,
            },
            AccountModels {
                account: &zen,
                models: &zen_models,
            },
        ];

        assert_eq!(
            recommend(Tier::Fast, &accounts),
            Some(ModelRef {
                account_id: "z".into(),
                model: "anthropic/claude-haiku-5-5".into()
            })
        );
    }

    #[test]
    fn skips_models_without_vision() {
        let anthropic = account("a", ProviderKind::Anthropic);
        let mut blind = ModelInfo::new("claude-haiku-5-5");
        blind.vision = Some(false);
        let listed = vec![blind, ModelInfo::new("claude-haiku-4-5")];
        let accounts = [AccountModels {
            account: &anthropic,
            models: &listed,
        }];
        assert_eq!(
            recommend(Tier::Fast, &accounts).map(|m| m.model).as_deref(),
            Some("claude-haiku-4-5")
        );
    }

    #[test]
    fn recommends_openai_and_gemini_models_for_each_tier() {
        for (kind, listed, fast, deep) in [
            (
                ProviderKind::OpenAi,
                models(&[
                    "gpt-6-luna",
                    "gpt-6.1-terra",
                    "gpt-6.2-sol",
                    "gpt-6.3-astra",
                ]),
                "gpt-6-luna",
                "gpt-6.2-sol",
            ),
            (
                ProviderKind::Gemini,
                models(&["gemini-3.5-flash-lite", "gemini-4-neon", "gemini-helium"]),
                "gemini-3.5-flash-lite",
                "gemini-4-neon",
            ),
        ] {
            let account = account("a", kind);
            let accounts = [AccountModels {
                account: &account,
                models: &listed,
            }];
            let pick = |tier| recommend(tier, &accounts).map(|m| m.model);
            assert_eq!(pick(Tier::Fast).as_deref(), Some(fast));
            assert_eq!(pick(Tier::Deep).as_deref(), Some(deep));
        }
    }

    #[test]
    fn evren_and_ollama_recommend_only_a_single_verified_vision_model() {
        for kind in [ProviderKind::Evren, ProviderKind::Ollama] {
            let account = account("a", kind);
            let pick = |models: &[ModelInfo]| {
                recommend(
                    Tier::Fast,
                    &[AccountModels {
                        account: &account,
                        models,
                    }],
                )
            };
            let mut listed = models(&["vision-a"]);
            assert!(pick(&listed).is_none());
            listed[0].vision = Some(true);
            assert_eq!(pick(&listed).unwrap().model, "vision-a");
            listed.push(ModelInfo {
                id: "vision-b".into(),
                vision: Some(true),
                display_name: None,
            });
            assert!(pick(&listed).is_none());
        }
    }

    #[test]
    fn no_recommendation_without_a_known_model() {
        let openai = account("o", ProviderKind::OpenAi);
        let listed = models(&["some-openai-model"]);
        assert_eq!(
            recommend(
                Tier::Fast,
                &[AccountModels {
                    account: &openai,
                    models: &listed
                }]
            ),
            None
        );
    }
}
