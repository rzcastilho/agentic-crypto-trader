//! US1 (012): every usage record carries an exact cost, or `unknown` (QS1, QS2, FR-003).
//! Hermetic: scripted provider with scripted usage, injected clock.

mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::usage::{PriceTable, TierPrice, UnitPrices, ai_cost};
use actrader::gateway::{ContentParts, Gateway, GatewayConfig, PriorKind};
use common::spend::{Units, advanced_price, clock_at, price_table, standard_price};
use rust_decimal::Decimal;
use serde_json::json;
use time::macros::datetime;

fn gateway(prices: PriceTable) -> (Arc<ScriptedProvider>, Gateway) {
    let fake = Arc::new(ScriptedProvider::new());
    let clock = clock_at(datetime!(2026-12-20 16:05:00 UTC));
    let config = GatewayConfig {
        prices,
        ..GatewayConfig::default()
    };
    (fake.clone(), Gateway::new(fake, clock, config))
}

async fn invoke(
    gateway: &Gateway,
    role: AgentRole,
    tier: ModelTier,
) -> Vec<actrader::gateway::usage::ModelUsage> {
    let deadline = datetime!(2026-12-20 17:00:00 UTC);
    let content = ContentParts::new("analyse").with(PriorKind::Snapshot, json!({}));
    gateway
        .invoke_as(role, tier, 1, deadline, "{}", content)
        .await
        .usage
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[tokio::test]
async fn a_priced_request_costs_units_times_price_and_the_record_carries_the_prices() {
    // QS1: standard 1 / 4 per million; 20,000 in and 1,000 out -> 0.02 + 0.004.
    let (fake, gateway) = gateway(price_table());
    let units = Units::new(20_000, 1_000);
    fake.push(
        AgentRole::MarketAnalyst,
        Step::respond_with_units(json!({}), units.input, units.output),
    );
    let usage = invoke(&gateway, AgentRole::MarketAnalyst, ModelTier::Standard).await;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].cost, "0.024");
    assert_eq!(
        usage[0].cost.parse::<Decimal>().unwrap(),
        units.cost(standard_price())
    );
    assert_eq!(
        usage[0].unit_prices,
        UnitPrices::Known {
            input_per_mtok: "1".into(),
            output_per_mtok: "4".into()
        }
    );
    // The cycle cost is the sum of its requests, exact.
    fake.push(
        AgentRole::Strategist,
        Step::respond_with_units(json!({}), 10_000, 2_000),
    );
    let strategist = invoke(&gateway, AgentRole::Strategist, ModelTier::Advanced).await;
    assert_eq!(strategist[0].cost, "0.1");
    let cycle: Vec<_> = usage.into_iter().chain(strategist).collect();
    assert_eq!(ai_cost(&cycle), "0.124");
    assert_eq!(advanced_price().both(), Some((dec("5"), dec("25"))));
}

#[tokio::test]
async fn an_unpriced_tier_costs_unknown_and_stays_out_of_the_total() {
    // QS2: only the standard tier is priced.
    let prices = PriceTable {
        standard: standard_price(),
        advanced: TierPrice::default(),
    };
    let (fake, gateway) = gateway(prices);
    fake.push(
        AgentRole::MarketAnalyst,
        Step::respond_with_units(json!({}), 20_000, 1_000),
    );
    fake.push(
        AgentRole::Strategist,
        Step::respond_with_units(json!({}), 20_000, 1_000),
    );
    let priced = invoke(&gateway, AgentRole::MarketAnalyst, ModelTier::Standard).await;
    let unpriced = invoke(&gateway, AgentRole::Strategist, ModelTier::Advanced).await;
    assert_eq!(unpriced[0].cost, "unknown");
    assert_eq!(
        serde_json::to_value(&unpriced[0]).unwrap()["unit_prices"],
        "unknown"
    );
    let ledger = actrader::spend::ledger::SpendLedger::replay(
        priced
            .iter()
            .chain(&unpriced)
            .map(|u| actrader::spend::ledger::SpendEntry::from_usage(u, uuid::Uuid::nil(), None)),
    );
    let now = datetime!(2026-12-20 16:10:00 UTC);
    let figure = ledger.cycle(uuid::Uuid::nil(), now);
    assert_eq!(figure.known_sum, dec("0.024"));
    assert_eq!((figure.requests, figure.unknown), (2, 1));
}

#[tokio::test]
async fn a_request_with_no_response_costs_zero_when_priced_and_unknown_when_not() {
    let (fake, priced) = gateway(price_table());
    fake.push(AgentRole::MarketAnalyst, Step::Rejected(429));
    let usage = invoke(&priced, AgentRole::MarketAnalyst, ModelTier::Standard).await;
    assert!(!usage.is_empty());
    assert!(
        usage
            .iter()
            .all(|u| u.cost == "0" && u.input_units.is_none())
    );

    let (fake, unpriced) = gateway(PriceTable::default());
    fake.push(AgentRole::MarketAnalyst, Step::Rejected(429));
    let usage = invoke(&unpriced, AgentRole::MarketAnalyst, ModelTier::Standard).await;
    assert!(usage.iter().all(|u| u.cost == "unknown"));
}

#[tokio::test]
async fn failed_and_retried_attempts_each_count_toward_spend() {
    // One transport failure, then a reply: two usage entries, both counted (FR-003).
    let (fake, gateway) = gateway(price_table());
    fake.push(AgentRole::MarketAnalyst, Step::Transport);
    fake.push(
        AgentRole::MarketAnalyst,
        Step::respond_with_units(json!({}), 20_000, 1_000),
    );
    let usage = invoke(&gateway, AgentRole::MarketAnalyst, ModelTier::Standard).await;
    assert_eq!(usage.len(), 2, "{usage:?}");
    assert_eq!(usage[0].cost, "0");
    assert_eq!(usage[1].cost, "0.024");
    assert_eq!(ai_cost(&usage), "0.024");
    let _ = Duration::from_secs(0);
}
