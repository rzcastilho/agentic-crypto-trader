//! Model usage, unit prices and cost (data-model.md §9; research B5).
//!
//! One [`ModelUsage`] is written per provider request attempt, failures included. Costs are exact
//! decimals; a price that is not configured makes the cost `"unknown"`, never a guess.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::agents::roles::{AgentRole, ModelTier};

/// Units priced per million.
const PER: i64 = 1_000_000;

/// What became of one request attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageOutcome {
    Ok,
    NoToolCall,
    TransportError,
    Rejected,
    RefusedSecret,
}

impl UsageOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoToolCall => "no_tool_call",
            Self::TransportError => "transport_error",
            Self::Rejected => "rejected",
            Self::RefusedSecret => "refused_secret",
        }
    }
}

/// Prices per million units for one tier, in the Instance's quote asset. A price that is absent
/// is not zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TierPrice {
    pub input_per_mtok: Option<Decimal>,
    pub output_per_mtok: Option<Decimal>,
}

impl TierPrice {
    pub fn new(input_per_mtok: Decimal, output_per_mtok: Decimal) -> Self {
        Self {
            input_per_mtok: Some(input_per_mtok),
            output_per_mtok: Some(output_per_mtok),
        }
    }

    /// Both prices, or `None` when either is missing.
    pub fn both(&self) -> Option<(Decimal, Decimal)> {
        Some((self.input_per_mtok?, self.output_per_mtok?))
    }
}

/// The unit prices in force for each tier.
///
/// A table is a per-cycle snapshot: it is built from the settings in force when the cycle starts
/// and is `Copy`, so a price changed afterwards cannot reach a cycle that is already running. The
/// change applies from the next cycle's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PriceTable {
    pub standard: TierPrice,
    pub advanced: TierPrice,
}

impl PriceTable {
    /// The table of the `ai.price.*` settings as they are now. Take it once, at cycle start.
    pub fn from_ai(ai: &crate::config::ai::AiConfig) -> Self {
        use crate::config::ai::PriceKind;
        let price = |tier| TierPrice {
            input_per_mtok: ai.price(tier, PriceKind::InputPerMtok),
            output_per_mtok: ai.price(tier, PriceKind::OutputPerMtok),
        };
        Self {
            standard: price(ModelTier::Standard),
            advanced: price(ModelTier::Advanced),
        }
    }

    /// The table of the prices in a settings snapshot, taken once at the start of a cycle.
    pub fn from_snapshot(snapshot: &crate::config::settings::SettingsInForce) -> Self {
        use crate::config::ai::PriceKind;
        let price = |tier| TierPrice {
            input_per_mtok: snapshot
                .prices
                .get(&(tier, PriceKind::InputPerMtok))
                .and_then(|p| p.value),
            output_per_mtok: snapshot
                .prices
                .get(&(tier, PriceKind::OutputPerMtok))
                .and_then(|p| p.value),
        };
        Self {
            standard: price(ModelTier::Standard),
            advanced: price(ModelTier::Advanced),
        }
    }

    pub fn for_tier(&self, tier: ModelTier) -> TierPrice {
        match tier {
            ModelTier::Standard => self.standard,
            ModelTier::Advanced => self.advanced,
        }
    }
}

/// Stored `unit_prices`: both prices as decimal strings, or `"unknown"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UnitPrices {
    Known {
        input_per_mtok: String,
        output_per_mtok: String,
    },
    Unknown(UnknownMarker),
}

/// The literal `"unknown"`; any other string fails to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnknownMarker {
    #[serde(rename = "unknown")]
    Unknown,
}

/// One request attempt (data-model.md §9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelUsage {
    pub role: AgentRole,
    pub tier: ModelTier,
    pub model: String,
    /// The provider that handled the request. Required from record format 5; absent before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Provider token counts, or `null` when no response came back.
    pub input_units: Option<u64>,
    pub output_units: Option<u64>,
    pub unit_prices: UnitPrices,
    /// Decimal string, or `"unknown"`.
    pub cost: String,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub outcome: UsageOutcome,
}

pub const UNKNOWN: &str = "unknown";

/// `units × price / 1e6`, summed over input and output.
pub fn cost_of(
    input_units: u64,
    output_units: u64,
    input_price: Decimal,
    output_price: Decimal,
) -> Decimal {
    (Decimal::from(input_units) * input_price + Decimal::from(output_units) * output_price)
        / Decimal::from(PER)
}

impl ModelUsage {
    /// Build the usage of one attempt. Without a response (`units = None`) the cost is `0` when
    /// the prices are known: nothing was billed.
    pub fn new(
        role: AgentRole,
        tier: ModelTier,
        model: &str,
        units: Option<(u64, u64)>,
        price: TierPrice,
        at: OffsetDateTime,
        outcome: UsageOutcome,
    ) -> Self {
        let (unit_prices, cost) = match price.both() {
            Some((input, output)) => {
                let cost = units.map_or(Decimal::ZERO, |(i, o)| cost_of(i, o, input, output));
                (
                    UnitPrices::Known {
                        input_per_mtok: input.normalize().to_string(),
                        output_per_mtok: output.normalize().to_string(),
                    },
                    cost.normalize().to_string(),
                )
            }
            None => (
                UnitPrices::Unknown(UnknownMarker::Unknown),
                UNKNOWN.to_owned(),
            ),
        };
        Self {
            role,
            tier,
            model: model.to_owned(),
            provider: None,
            input_units: units.map(|u| u.0),
            output_units: units.map(|u| u.1),
            unit_prices,
            cost,
            at,
            outcome,
        }
    }

    /// The same record, naming the provider that handled the request.
    #[must_use]
    pub fn with_provider(mut self, name: &str) -> Self {
        self.provider = Some(name.to_owned());
        self
    }
}

/// Cycle `ai_cost`: the sum of the costs, `"unknown"` when any cost is unknown and at least one
/// usage exists, `"0"` when there is none (SC-007).
pub fn ai_cost(usage: &[ModelUsage]) -> String {
    let mut total = Decimal::ZERO;
    for u in usage {
        match u.cost.parse::<Decimal>() {
            Ok(cost) => total += cost,
            Err(_) => return UNKNOWN.to_owned(),
        }
    }
    total.normalize().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    const AT: OffsetDateTime = datetime!(2026-12-20 16:05:00 UTC);

    fn usage(units: Option<(u64, u64)>, price: TierPrice) -> ModelUsage {
        ModelUsage::new(
            AgentRole::MarketAnalyst,
            ModelTier::Standard,
            "claude-sonnet-5-5",
            units,
            price,
            AT,
            UsageOutcome::Ok,
        )
    }

    fn ai_with_prices(standard: (&str, &str)) -> crate::config::ai::AiConfig {
        use crate::config::Source;
        use crate::config::ai::{AiConfig, AiLayer, PriceKind};
        let mut ai = AiConfig::default();
        let layer = AiLayer {
            prices: [
                (
                    (ModelTier::Standard, PriceKind::InputPerMtok),
                    dec(standard.0),
                ),
                (
                    (ModelTier::Standard, PriceKind::OutputPerMtok),
                    dec(standard.1),
                ),
            ]
            .into(),
            ..AiLayer::default()
        };
        ai.apply(&layer, &Source::Default);
        ai
    }

    #[test]
    fn a_table_is_built_from_the_settings_and_unset_prices_stay_unknown() {
        let table = PriceTable::from_ai(&ai_with_prices(("3", "15")));
        assert_eq!(table.standard, TierPrice::new(dec("3"), dec("15")));
        assert_eq!(table.advanced, TierPrice::default());
        assert_eq!(table.for_tier(ModelTier::Advanced).both(), None);
        assert_eq!(
            PriceTable::from_ai(&crate::config::ai::AiConfig::default()),
            PriceTable::default()
        );
    }

    #[test]
    fn a_price_changed_after_the_snapshot_does_not_affect_that_cycles_table() {
        let mut ai = ai_with_prices(("3", "15"));
        let this_cycle = PriceTable::from_ai(&ai);
        // The Operator's change is promoted in the middle of the cycle.
        ai = ai_with_prices(("4", "20"));
        assert_eq!(this_cycle.standard, TierPrice::new(dec("3"), dec("15")));
        let units = Some((10_000, 2_000));
        let during = ModelUsage::new(
            AgentRole::Strategist,
            ModelTier::Standard,
            "m",
            units,
            this_cycle.for_tier(ModelTier::Standard),
            AT,
            UsageOutcome::Ok,
        );
        assert_eq!(during.cost, "0.06");
        // The next cycle's table takes the new prices.
        let next_cycle = PriceTable::from_ai(&ai);
        assert_eq!(next_cycle.standard, TierPrice::new(dec("4"), dec("20")));
        let after = ModelUsage::new(
            AgentRole::Strategist,
            ModelTier::Standard,
            "m",
            units,
            next_cycle.for_tier(ModelTier::Standard),
            AT,
            UsageOutcome::Ok,
        );
        assert_eq!(after.cost, "0.08");
    }

    #[test]
    fn the_gateway_prices_are_the_same_snapshot() {
        let ai = ai_with_prices(("3", "15"));
        assert_eq!(
            crate::gateway::GatewayConfig::from_ai(&ai).prices,
            PriceTable::from_ai(&ai)
        );
    }

    #[test]
    fn cost_is_units_times_price_per_million() {
        let price = TierPrice::new(dec("3"), dec("15"));
        let u = usage(Some((10_000, 2_000)), price);
        assert_eq!(u.cost, "0.06");
        assert_eq!(
            u.unit_prices,
            UnitPrices::Known {
                input_per_mtok: "3".into(),
                output_per_mtok: "15".into()
            }
        );
        assert_eq!((u.input_units, u.output_units), (Some(10_000), Some(2_000)));
    }

    #[test]
    fn absent_prices_make_the_cost_unknown() {
        let u = usage(Some((10, 10)), TierPrice::default());
        assert_eq!(u.cost, "unknown");
        assert_eq!(serde_json::to_value(&u).unwrap()["unit_prices"], "unknown");
        let half = TierPrice {
            input_per_mtok: Some(dec("3")),
            output_per_mtok: None,
        };
        assert_eq!(usage(Some((1, 1)), half).cost, "unknown");
    }

    #[test]
    fn a_failed_attempt_costs_nothing_when_prices_are_known() {
        let u = usage(None, TierPrice::new(dec("3"), dec("15")));
        assert_eq!(u.cost, "0");
        assert_eq!((u.input_units, u.output_units), (None, None));
    }

    #[test]
    fn cycle_cost_is_the_exact_sum_of_per_agent_costs() {
        let price = TierPrice::new(dec("3"), dec("15"));
        let all = [
            usage(Some((1_000, 100)), price),
            usage(Some((2_000, 300)), price),
            usage(None, price),
        ];
        let sum: Decimal = all.iter().map(|u| u.cost.parse::<Decimal>().unwrap()).sum();
        assert_eq!(ai_cost(&all), sum.normalize().to_string());
        assert_eq!(ai_cost(&all), "0.015");
    }

    #[test]
    fn cycle_cost_is_unknown_when_any_cost_is_unknown_and_zero_when_empty() {
        let known = usage(Some((1, 1)), TierPrice::new(dec("3"), dec("15")));
        let unknown = usage(Some((1, 1)), TierPrice::default());
        assert_eq!(ai_cost(&[known.clone(), unknown]), "unknown");
        assert_eq!(ai_cost(&[]), "0");
        assert_eq!(ai_cost(&[known]), "0.000018");
    }

    #[test]
    fn usage_round_trips_and_rejects_unknown_fields() {
        let u = usage(Some((5, 6)), TierPrice::new(dec("3"), dec("15")));
        let json = serde_json::to_string(&u).unwrap();
        assert_eq!(serde_json::from_str::<ModelUsage>(&json).unwrap(), u);
        let mut value = serde_json::to_value(&u).unwrap();
        value["extra"] = true.into();
        assert!(serde_json::from_value::<ModelUsage>(value).is_err());
        let mut value = serde_json::to_value(&u).unwrap();
        value["unit_prices"] = "free".into();
        assert!(serde_json::from_value::<ModelUsage>(value).is_err());
    }
}
