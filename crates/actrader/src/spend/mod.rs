//! AI spend tracking and caps (feature 012): the spend ledger, the pre-start estimate, the cap and
//! 30-day guards, and the pre-invocation check (data-model.md §4–§8).

pub mod estimate;
pub mod guard;
pub mod ledger;
pub mod precheck;
pub mod report;

use crate::agents::roles::{AgentRole, ModelTier};
use crate::config::ResolvedConfig;
use crate::config::ai::{PROVIDER_ANTHROPIC, PriceKind};
use crate::error::AppError;
use crate::gateway::usage::PriceTable;
use estimate::{CycleSample, SpendEstimate};
use rust_decimal::Decimal;

/// Rolling 30-day spend above this percentage of the allocated capital raises the warning.
pub const WARN_PCT: u32 = 2;

/// Rolling 30-day spend above this percentage of the allocated capital halts the Instance.
pub const HALT_PCT: u32 = 5;

/// Worst-case input units of one invocation, used when no measured cycle cost exists.
pub const WORST_CASE_INPUT_UNITS: u64 = 65_536;

/// Worst-case output units of one invocation.
pub const WORST_CASE_OUTPUT_UNITS: u64 = 16_000;

/// Worst-case invocations in one cycle.
pub const WORST_CASE_INVOCATIONS: u64 = 6;

/// How far the daily cap is enforced in a cycle (data-model.md §7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Enforcement {
    /// Every tier in use is priced.
    Full,
    /// Claude Code only: some tiers in use are priced, these are not.
    Partial { unpriced: Vec<ModelTier> },
    /// Claude Code only: no tier in use is priced.
    NotEnforced,
}

/// A ledger figure as stored on a record: the known sum as a decimal string, the request count and
/// the number of requests whose cost is unknown.
pub fn stored_figure(figure: ledger::SpendFigure) -> crate::audit::spend_entry::SpendFigure {
    crate::audit::spend_entry::SpendFigure {
        spend: figure.known_sum.normalize().to_string(),
        requests: figure.requests,
        unknown: figure.unknown,
    }
}

/// How far the daily cap can be enforced with `prices` for the tiers `tiers` in use: every tier
/// priced is `full`, some is `partial`, none is `not_enforced`.
pub fn enforcement_label(
    prices: &crate::gateway::usage::PriceTable,
    tiers: impl IntoIterator<Item = ModelTier>,
) -> &'static str {
    let (mut priced, mut unpriced) = (0_usize, 0_usize);
    for tier in tiers {
        if prices.for_tier(tier).both().is_some() {
            priced += 1;
        } else {
            unpriced += 1;
        }
    }
    match (priced, unpriced) {
        (_, 0) => "full",
        (0, _) => "not_enforced",
        _ => "partial",
    }
}

/// The share of `allocation` that `spend` is, in percent, as a decimal string; `0` when there is
/// no allocation to measure against.
pub fn percent_of(spend: rust_decimal::Decimal, allocation: rust_decimal::Decimal) -> String {
    if allocation > rust_decimal::Decimal::ZERO {
        (spend * rust_decimal::Decimal::from(100) / allocation)
            .round_dp(4)
            .normalize()
            .to_string()
    } else {
        "0".to_owned()
    }
}

/// The 30-day warning, armed state and latched halt as the `ai_spend_event` entries of a trail
/// leave them (feature 012, FR-027, SC-009): a restart rebuilds them from the trail alone, and a
/// risk-state sidecar that disagrees is overruled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThirtyDayReplay {
    pub warning: bool,
    pub armed: bool,
    /// The latest `halt_tripped` not followed by a `halt_resumed`: when, and the percent then.
    pub halt: Option<(time::OffsetDateTime, String)>,
}

impl Default for ThirtyDayReplay {
    fn default() -> Self {
        Self {
            warning: false,
            armed: true,
            halt: None,
        }
    }
}

impl ThirtyDayReplay {
    /// Fold the events of the trail at `path`, in trail order. A missing trail leaves the
    /// defaults; an entry that cannot be decoded is skipped (`verify` reports it).
    pub fn from_trail(path: &std::path::Path) -> Self {
        use crate::audit::envelope::EntryKind;
        use crate::audit::formats::{decode_ai_spend_event, decode_envelope};
        use crate::audit::spend_entry::SpendEventKind;

        let mut replay = Self::default();
        let Ok(bytes) = std::fs::read(path) else {
            return replay;
        };
        for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let Ok(envelope) = decode_envelope(line) else {
                continue;
            };
            if envelope.kind != EntryKind::AiSpendEvent {
                continue;
            }
            let Ok(event) = decode_ai_spend_event(&envelope) else {
                continue;
            };
            match event.event {
                SpendEventKind::WarningRaised => replay.warning = true,
                SpendEventKind::WarningCleared => replay.warning = false,
                SpendEventKind::HaltTripped => {
                    let pct = event
                        .figures
                        .get("pct")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned();
                    replay.halt = Some((event.at, pct));
                }
                SpendEventKind::HaltResumed => {
                    replay.halt = None;
                    replay.armed = event
                        .figures
                        .get("armed")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true);
                }
                _ => {}
            }
        }
        replay
    }
}

/// The source of a daily cap that was proposed from the interval, not given (data-model.md §5).
pub const CAP_SOURCE_PROPOSED: &str = "proposed from interval";

/// The tiers the agents use, each once, in tier order.
pub fn tiers_in_use(ai: &crate::config::ai::AiConfig) -> Vec<ModelTier> {
    ModelTier::ALL
        .into_iter()
        .filter(|tier| {
            AgentRole::ALL
                .into_iter()
                .any(|role| ai.tier_of(role) == *tier)
        })
        .collect()
}

/// The tiers of `tiers` that `prices` does not price.
pub fn unpriced_tiers(prices: &PriceTable, tiers: &[ModelTier]) -> Vec<ModelTier> {
    tiers
        .iter()
        .copied()
        .filter(|tier| prices.for_tier(*tier).both().is_none())
        .collect()
}

/// How far the cap is enforced with `prices` for `tiers` (data-model.md §7).
pub fn enforcement(prices: &PriceTable, tiers: &[ModelTier]) -> Enforcement {
    let unpriced = unpriced_tiers(prices, tiers);
    if unpriced.is_empty() {
        Enforcement::Full
    } else if unpriced.len() == tiers.len() {
        Enforcement::NotEnforced
    } else {
        Enforcement::Partial { unpriced }
    }
}

/// A daily cap in force and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapInForce {
    pub value: Decimal,
    /// A source label: a configuration layer, `command line`, [`CAP_SOURCE_PROPOSED`] or the
    /// Operator's dashboard change.
    pub source: String,
}

/// What the start settled about spend before the first cycle: the enforcement, the estimate, and
/// the cap in force (feature 012, FR-004, FR-025).
#[derive(Debug, Clone, PartialEq)]
pub struct StartPlan {
    pub quote: String,
    pub allocation: Decimal,
    pub tiers: Vec<ModelTier>,
    pub prices: PriceTable,
    /// The label of where each tier in use got its price from.
    pub price_sources: Vec<(ModelTier, String)>,
    pub enforcement: Enforcement,
    /// `None` when no tier in use is priced.
    pub estimate: Option<SpendEstimate>,
    /// `None` only when no tier in use is priced and no cap was given.
    pub cap: Option<CapInForce>,
}

impl StartPlan {
    /// Settle the spend of a start from the resolved settings and the full cycles an earlier run
    /// of this Instance left in its trail. Refuses an Anthropic start with an unpriced tier in use.
    pub fn resolve(config: &ResolvedConfig, samples: &[CycleSample]) -> Result<Self, AppError> {
        let plan = Self::build(config, samples);
        if config.ai.provider.value == PROVIDER_ANTHROPIC && plan.enforcement != Enforcement::Full {
            return Err(unpriced_tier(&plan.unpriced()));
        }
        Ok(plan)
    }

    /// The plan without the Anthropic refusal: what the Instance runs with once started.
    pub fn build(config: &ResolvedConfig, samples: &[CycleSample]) -> Self {
        let ai = &config.ai;
        let tiers = tiers_in_use(ai);
        let prices = PriceTable::from_ai(ai);
        let enforcement = enforcement(&prices, &tiers);
        let estimate = estimate::estimate(
            &prices,
            &tiers,
            config.interval.value,
            config.allocation.value.get(),
            samples,
        );
        let cap = match (&ai.daily_spend_cap, &estimate) {
            (Some(cap), _) => Some(CapInForce {
                value: cap.value,
                source: cap.source.label(),
            }),
            (None, Some(estimate)) => Some(CapInForce {
                value: estimate.proposal,
                source: CAP_SOURCE_PROPOSED.to_owned(),
            }),
            (None, None) => None,
        };
        let price_sources = tiers
            .iter()
            .map(|tier| (*tier, price_source(ai, *tier)))
            .collect();
        Self {
            quote: config.pair.value.quote().to_owned(),
            allocation: config.allocation.value.get(),
            tiers,
            prices,
            price_sources,
            enforcement,
            estimate,
            cap,
        }
    }

    /// The tiers in use that have no price.
    pub fn unpriced(&self) -> Vec<ModelTier> {
        unpriced_tiers(&self.prices, &self.tiers)
    }
}

/// A source named briefly for the summary and the trail: the layer, without paths.
fn short_source(source: &crate::config::Source) -> String {
    use crate::config::Source;
    match source {
        Source::Default => "default".to_owned(),
        Source::AccountConfig { .. } => "config file".to_owned(),
        Source::Profile { name, .. } => format!("profile {name}"),
        Source::Environment { var } => format!("environment ({var})"),
        Source::CommandLine => "command line".to_owned(),
        Source::Operator { .. } => "Operator, dashboard".to_owned(),
    }
}

/// Where the prices of `tier` come from: one label when both share a layer, else both named.
fn price_source(ai: &crate::config::ai::AiConfig, tier: ModelTier) -> String {
    let label = |kind| {
        ai.prices
            .get(&(tier, kind))
            .map(|p| short_source(&p.source))
            .unwrap_or_default()
    };
    let (input, output) = (
        label(PriceKind::InputPerMtok),
        label(PriceKind::OutputPerMtok),
    );
    if input == output {
        input
    } else {
        format!("input: {input}; output: {output}")
    }
}

/// The refusal of a start whose Anthropic provider bills a tier that has no price: every request
/// must have a cost, or the caps could not hold.
fn unpriced_tier(unpriced: &[ModelTier]) -> AppError {
    let names: Vec<String> = unpriced.iter().map(ToString::to_string).collect();
    let keys: Vec<String> = unpriced
        .iter()
        .flat_map(|tier| {
            PriceKind::ALL
                .into_iter()
                .map(move |kind| format!("ai.price.{tier}.{}", kind.key()))
        })
        .collect();
    AppError::invalid(
        format!(
            "tier {} has no price, so AI spend cannot be capped",
            names.join(", ")
        ),
        "the Instance was not started",
        format!(
            "set {} (quote asset per 1,000,000 units) in the configuration file; \
             prices can be changed later on the dashboard settings page",
            keys.join(", ")
        ),
    )
}

/// The `figures` of the `settings_at_start` event: the cap in force with its source, and each tier
/// in use with its prices and their source, or `"unknown"` when it has none
/// (contracts/trail-entries-v9.md).
pub fn settings_at_start_figures(plan: &StartPlan) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::Value;
    let text = |value: Decimal| Value::from(value.normalize().to_string());
    let mut figures = serde_json::Map::new();
    figures.insert(
        "cap".to_owned(),
        plan.cap.as_ref().map_or(Value::Null, |cap| text(cap.value)),
    );
    figures.insert(
        "cap_source".to_owned(),
        Value::from(plan.cap.as_ref().map_or("none", |cap| cap.source.as_str())),
    );
    let mut prices = serde_json::Map::new();
    for (tier, source) in &plan.price_sources {
        let price = plan.prices.for_tier(*tier);
        let entry = if price.input_per_mtok.is_none() && price.output_per_mtok.is_none() {
            Value::from("unknown")
        } else {
            let mut entry = serde_json::Map::new();
            for (name, value) in [
                ("input_per_mtok", price.input_per_mtok),
                ("output_per_mtok", price.output_per_mtok),
            ] {
                entry.insert(name.to_owned(), value.map_or(Value::Null, text));
            }
            entry.insert("source".to_owned(), Value::from(source.as_str()));
            Value::Object(entry)
        };
        prices.insert(tier.to_string(), entry);
    }
    figures.insert("prices".to_owned(), Value::Object(prices));
    figures
}
