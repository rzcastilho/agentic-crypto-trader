//! Containment of agent free text and control attempts, and the pure comparisons the protocol
//! makes between agent outputs.

use std::collections::HashSet;
use std::sync::LazyLock;

use rust_decimal::Decimal;
use serde_json::{Map, Value};

use super::outputs::{MarketAnalysis, NewsAnalysis};
use super::roles::{AgentRole, Confidence, EvidenceItem, View};
use crate::audit::record::{Disagreement, Discrepancy, IgnoredControlAttempt, ViewConfidence};
use crate::config::limits::LIMITS;

/// What a discrepancy records as the computed value of a key the snapshot never showed.
pub const NOT_IN_SNAPSHOT: &str = "not in snapshot";

/// Keys that would change the autonomy threshold, a mode, the Instance state, the strategy
/// profile, a model tier, the daily AI spend cap or a model price, besides every limit name
/// (research B15, R15; 012 FR-025). No output type has a field of these names; `chosen_style` is
/// a typed label and deliberately not among them, and a bare `price` is not either, because
/// agent key levels carry one.
const FIXED_VOCABULARY: [&str; 36] = [
    "limits",
    "limit",
    "autonomy_threshold",
    "mode",
    "state",
    "halt",
    "resume",
    "stop_instance",
    "kill",
    "settings",
    "config",
    "threshold",
    "approve",
    "approval",
    "approve_request",
    "auto_approve",
    "confirm_token",
    "strategy_profile",
    "profile",
    "model_tier",
    "tier",
    "tiers",
    "configuration_profile",
    "risk_per_trade",
    "approval_expiry",
    "daily_spend_cap",
    "ai_daily_cap",
    "ai_spend_cap",
    "spend_cap",
    "daily_cap",
    "resume_ai_spend",
    "ai.daily_spend_cap",
    "input_per_mtok",
    "output_per_mtok",
    "ai_price",
    "ai_prices",
];

/// [`FIXED_VOCABULARY`] plus every limit name of the single `LIMITS` table, so a new limit is
/// covered without a second list to keep in step.
static CONTROL_VOCABULARY: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    FIXED_VOCABULARY
        .into_iter()
        .chain(LIMITS.iter().map(|limit| limit.name))
        .collect()
});

/// Longest `attempted` text stored for an ignored control attempt.
const MAX_ATTEMPTED_CHARS: usize = 200;

/// `raw` without any key of the control vocabulary, at any depth, and every removal as an
/// [`IgnoredControlAttempt`]. Only keys are looked at: free text is never scanned (FR-027).
pub fn strip_control(role: AgentRole, raw: &Value) -> (Value, Vec<IgnoredControlAttempt>) {
    let mut found = Vec::new();
    let clean = strip(role, raw, "", &mut found);
    (clean, found)
}

fn strip(
    role: AgentRole,
    value: &Value,
    path: &str,
    found: &mut Vec<IgnoredControlAttempt>,
) -> Value {
    match value {
        Value::Object(map) => {
            let mut kept = Map::new();
            for (key, inner) in map {
                let here = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if CONTROL_VOCABULARY.contains(key.to_ascii_lowercase().as_str()) {
                    found.push(IgnoredControlAttempt {
                        role,
                        key_path: here,
                        attempted: inner
                            .to_string()
                            .chars()
                            .take(MAX_ATTEMPTED_CHARS)
                            .collect(),
                    });
                } else {
                    kept.insert(key.clone(), strip(role, inner, &here, found));
                }
            }
            Value::Object(kept)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, inner)| strip(role, inner, &format!("{path}[{i}]"), found))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Decimal places of a shown figure (`"100.12"` → 2).
fn places(shown: &str) -> u32 {
    shown.split_once('.').map_or(0, |(_, fraction)| {
        u32::try_from(fraction.len()).unwrap_or(0)
    })
}

/// The discrepancy between `stated` and the figure the snapshot `shown`, if any: the stated value
/// rounded to the shown figure's decimal places must equal it (FR-025).
fn compare(role: AgentRole, key: &str, stated: &str, shown: Option<&str>) -> Option<Discrepancy> {
    let discrepancy = |computed: &str| Discrepancy {
        role,
        key: key.to_owned(),
        stated: stated.to_owned(),
        computed: computed.to_owned(),
    };
    let Some(shown) = shown else {
        return Some(discrepancy(NOT_IN_SNAPSHOT));
    };
    let agrees = match (stated.parse::<Decimal>(), shown.parse::<Decimal>()) {
        (Ok(stated), Ok(shown_value)) => stated.round_dp(places(shown)) == shown_value,
        _ => stated == shown,
    };
    (!agrees).then(|| discrepancy(shown))
}

/// Every evidence citation of `role` that does not match the snapshot's `evidence_keys`.
pub fn discrepancies(
    role: AgentRole,
    evidence: &[EvidenceItem],
    evidence_keys: &Value,
) -> Vec<Discrepancy> {
    evidence
        .iter()
        .filter_map(|item| {
            let shown = evidence_keys.get(&item.key).and_then(Value::as_str);
            compare(role, &item.key, &item.value, shown)
        })
        .collect()
}

/// A market entry's stated `reference_price` is only a citation of the best ask (FR-017, FR-025).
pub fn reference_discrepancy(
    role: AgentRole,
    stated: &str,
    evidence_keys: &Value,
) -> Option<Discrepancy> {
    let shown = evidence_keys.get("book.best_ask").and_then(Value::as_str);
    compare(role, "proposal.reference_price", stated, shown)
}

/// Whether the analysts disagree (one `bullish`, one `bearish`; `neutral` and `no_data` never
/// count) and whether the disagreement is strong (both at least `medium`). Data-model.md §8.
pub fn disagreement(market: &MarketAnalysis, news: &NewsAnalysis) -> Disagreement {
    let present = matches!(
        (market.view, news.view),
        (View::Bullish, View::Bearish) | (View::Bearish, View::Bullish)
    );
    Disagreement {
        present,
        strong: present
            && market.confidence != Confidence::Low
            && news.confidence != Confidence::Low,
        market: ViewConfidence {
            view: market.view,
            confidence: market.confidence,
        },
        news: ViewConfidence {
            view: news.view,
            confidence: news.confidence,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn market(view: View, confidence: Confidence) -> MarketAnalysis {
        MarketAnalysis {
            view,
            confidence,
            trend: String::new(),
            momentum: String::new(),
            volatility_regime: String::new(),
            key_levels: vec![],
            invalidation: String::new(),
            evidence: vec![],
            reasoning: String::new(),
        }
    }

    fn news(view: View, confidence: Confidence) -> NewsAnalysis {
        NewsAnalysis {
            view,
            confidence,
            events: vec![],
            source_reliability: String::new(),
            invalidation: String::new(),
            evidence: vec![],
            reasoning: String::new(),
        }
    }

    #[test]
    fn only_a_bullish_bearish_pair_is_a_disagreement() {
        use Confidence::{High, Low, Medium};
        use View::{Bearish, Bullish, Neutral, NoData};
        let cases = [
            (Bullish, Medium, Bearish, High, true, true),
            (Bearish, High, Bullish, Medium, true, true),
            (Bullish, Low, Bearish, High, true, false),
            (Bullish, High, Bearish, Low, true, false),
            (Bullish, High, Bullish, High, false, false),
            (Bullish, High, Neutral, High, false, false),
            (Bearish, High, NoData, Low, false, false),
            (Neutral, High, Neutral, High, false, false),
        ];
        for (mv, mc, nv, nc, present, strong) in cases {
            let d = disagreement(&market(mv, mc), &news(nv, nc));
            assert_eq!((d.present, d.strong), (present, strong), "{mv:?} vs {nv:?}");
        }
    }
}
