//! Session accounting uses only the usage metadata that providers report.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::provider::ModelRef;
use crate::providers::Usage;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRate {
    pub model: ModelRef,
    pub input_usd_per_million: f64,
    /// For input read from the provider's prompt cache. Without it, that input costs the same
    /// as the rest, which overstates a follow-up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_usd_per_million: Option<f64>,
    pub output_usd_per_million: f64,
}

impl ModelRate {
    pub fn matches(&self, account_id: &str, model: &str) -> bool {
        self.model.account_id == account_id && self.model.model == model
    }

    /// `cached_input_tokens` is the part of `input_tokens` read from the prompt cache.
    pub fn estimate(
        &self,
        input_tokens: u64,
        cached_input_tokens: u64,
        output_tokens: u64,
    ) -> Option<f64> {
        let cached_rate = self
            .cached_input_usd_per_million
            .unwrap_or(self.input_usd_per_million);
        if ![
            self.input_usd_per_million,
            cached_rate,
            self.output_usd_per_million,
        ]
        .into_iter()
        .all(|rate| rate.is_finite() && rate >= 0.0)
            || (input_tokens == 0 && output_tokens == 0)
        {
            return None;
        }
        let cached = cached_input_tokens.min(input_tokens);
        let cost = [
            (input_tokens - cached, self.input_usd_per_million),
            (cached, cached_rate),
            (output_tokens, self.output_usd_per_million),
        ]
        .into_iter()
        .map(|(tokens, rate)| tokens as f64 / 1_000_000.0 * rate)
        .sum::<f64>();
        cost.is_finite().then_some(cost)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionTotals {
    pub requests: u64,
    pub input_tokens: u64,
    /// The part of `input_tokens` read from a prompt cache.
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub web_searches: u64,
    /// Reports without either token count can't be priced.
    pub token_reports: u64,
}

impl SessionTotals {
    fn add(&mut self, counts: Self) {
        self.requests = self.requests.saturating_add(counts.requests);
        self.input_tokens = self.input_tokens.saturating_add(counts.input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(counts.cached_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(counts.output_tokens);
        self.web_searches = self.web_searches.saturating_add(counts.web_searches);
        self.token_reports = self.token_reports.saturating_add(counts.token_reports);
    }
}

/// In-memory counts keyed by account id and model id. Stores no request contents or labels.
#[derive(Debug, Default)]
pub struct SessionUsage {
    by_model: BTreeMap<(String, String), SessionTotals>,
}

impl SessionUsage {
    pub fn record(&mut self, account_id: &str, model: &str, usage: &Usage) {
        self.by_model
            .entry((account_id.to_owned(), model.to_owned()))
            .or_default()
            .add(SessionTotals {
                requests: 1,
                input_tokens: usage.input_tokens,
                cached_input_tokens: usage.cached_input_tokens,
                output_tokens: usage.output_tokens,
                web_searches: usage.web_searches.into(),
                token_reports: u64::from(usage.input_tokens > 0 || usage.output_tokens > 0),
            });
    }

    pub fn models(&self) -> impl Iterator<Item = (&str, &str, SessionTotals)> {
        self.by_model
            .iter()
            .map(|((account_id, model), counts)| (account_id.as_str(), model.as_str(), *counts))
    }

    pub fn totals(&self) -> SessionTotals {
        let mut totals = SessionTotals::default();
        for counts in self.by_model.values() {
            totals.add(*counts);
        }
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_by_account_and_model_even_without_token_counts() {
        let mut session = SessionUsage::default();
        let answer = Usage {
            input_tokens: 90,
            cached_input_tokens: 60,
            output_tokens: 20,
            web_searches: 2,
        };
        session.record("account-a", "model", &answer);
        session.record("account-a", "model", &answer);
        session.record("account-a", "other-model", &Usage::default());
        session.record("account-b", "model", &Usage::default());

        let rows = session.models().collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].2.requests, 2);
        assert_eq!(
            session.totals(),
            SessionTotals {
                requests: 4,
                input_tokens: 180,
                cached_input_tokens: 120,
                output_tokens: 40,
                web_searches: 4,
                token_reports: 2,
            }
        );
    }

    #[test]
    fn prices_reported_tokens_at_the_entered_input_and_output_rates() {
        let mut rate = ModelRate {
            model: ModelRef {
                account_id: "account".into(),
                model: "model".into(),
            },
            input_usd_per_million: 2.0,
            cached_input_usd_per_million: None,
            output_usd_per_million: 4.0,
        };
        assert_eq!(rate.estimate(500_000, 0, 250_000), Some(2.0));
        assert_eq!(rate.estimate(0, 0, 0), None);
        rate.output_usd_per_million = f64::INFINITY;
        assert_eq!(rate.estimate(500_000, 0, 250_000), None);
    }

    #[test]
    fn prices_cached_input_at_its_own_rate_when_there_is_one() {
        let mut rate = ModelRate {
            model: ModelRef {
                account_id: "account".into(),
                model: "model".into(),
            },
            input_usd_per_million: 4.0,
            cached_input_usd_per_million: None,
            output_usd_per_million: 8.0,
        };
        assert_eq!(rate.estimate(1_000_000, 750_000, 0), Some(4.0));
        rate.cached_input_usd_per_million = Some(0.5);
        assert_eq!(rate.estimate(1_000_000, 750_000, 0), Some(1.375));
        assert_eq!(rate.estimate(1_000_000, 2_000_000, 0), Some(0.5));
        rate.cached_input_usd_per_million = Some(-1.0);
        assert_eq!(rate.estimate(1_000_000, 750_000, 0), None);
    }

    #[test]
    fn rates_saved_before_cached_prices_still_load() {
        let rate: ModelRate = toml::from_str(
            "input_usd_per_million = 1.0\noutput_usd_per_million = 2.0\n\
             [model]\naccount_id = \"a\"\nmodel = \"m\"",
        )
        .unwrap();
        assert_eq!(rate.cached_input_usd_per_million, None);
    }
}
