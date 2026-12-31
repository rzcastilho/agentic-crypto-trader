//! US7 (012): the cost of one cycle is bounded and can be stated before the first run (QS19,
//! SC-007). Pure and hermetic; the per-cycle limits themselves are exercised in
//! `agent_budget.rs`.

use actrader::agents::roles::ModelTier;
use actrader::config::ai::PriceKind;
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::domain::interval::Interval;
use actrader::gateway::usage::{PriceTable, TierPrice};
use actrader::output::spend_summary;
use actrader::spend::StartPlan;
use actrader::spend::estimate::{Basis, estimate, worst_case_cycle_cost};
use rust_decimal::Decimal;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

const TIERS: [ModelTier; 2] = [ModelTier::Standard, ModelTier::Advanced];

fn priced_config(prices: [(ModelTier, PriceKind, i64); 4]) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
    for (tier, kind, value) in prices {
        config.ai.prices.insert(
            (tier, kind),
            Sourced::new(Some(Decimal::from(value)), Source::CommandLine),
        );
    }
    config
}

fn standard_and_advanced() -> ResolvedConfig {
    priced_config([
        (ModelTier::Standard, PriceKind::InputPerMtok, 1),
        (ModelTier::Standard, PriceKind::OutputPerMtok, 4),
        (ModelTier::Advanced, PriceKind::InputPerMtok, 5),
        (ModelTier::Advanced, PriceKind::OutputPerMtok, 25),
    ])
}

#[test]
fn the_worst_case_is_six_requests_of_the_largest_input_and_output_at_the_highest_prices() {
    let prices = PriceTable {
        standard: TierPrice::new(dec("1"), dec("4")),
        advanced: TierPrice::new(dec("5"), dec("25")),
    };
    // 6 × (65,536 × 5 + 16,000 × 25) ÷ 1,000,000
    assert_eq!(worst_case_cycle_cost(&prices, &TIERS), Some(dec("4.36608")));
    // Only the prices change it: the same prices always give the same figure.
    assert_eq!(
        worst_case_cycle_cost(&prices, &TIERS),
        worst_case_cycle_cost(&prices, &TIERS)
    );
}

#[test]
fn the_figure_is_known_from_prices_alone_before_any_cycle_has_run() {
    let plan = StartPlan::resolve(&standard_and_advanced(), &[]).unwrap();
    let e = plan.estimate.as_ref().unwrap();
    assert_eq!(e.basis, Basis::WorstCase);
    assert_eq!(e.full_cycle_cost, dec("4.36608"));
    assert_eq!(
        e.expected_daily,
        dec("4.36608") * Decimal::from(24),
        "24 cycles a day on a one-hour interval"
    );
    let measured = estimate(&plan.prices, &TIERS, Interval::H1, dec("10000"), &[]).unwrap();
    assert_eq!(measured.full_cycle_cost, e.full_cycle_cost);
}

#[test]
fn the_startup_summary_states_the_worst_case_cycle_and_its_bounds_on_the_worst_case_basis() {
    let plan = StartPlan::resolve(&standard_and_advanced(), &[]).unwrap();
    let text = spend_summary(&plan);
    let line = text
        .lines()
        .find(|l| l.contains("Worst case per cycle"))
        .unwrap_or_else(|| panic!("no worst-case line in:\n{text}"));
    assert!(line.contains("4.36608"), "{line}");
    assert!(line.contains("6 invocations"), "{line}");
    assert!(line.contains("65,536"), "{line}");
    assert!(line.contains("16,000"), "{line}");
}

#[test]
fn the_summary_does_not_state_a_worst_case_line_on_the_measured_basis() {
    let samples: Vec<_> = (0..5)
        .map(|_| actrader::spend::estimate::CycleSample {
            cost: dec("0.10"),
            unknown: 0,
        })
        .collect();
    let plan = StartPlan::resolve(&standard_and_advanced(), &samples).unwrap();
    assert_eq!(plan.estimate.as_ref().unwrap().basis, Basis::Measured);
    let text = spend_summary(&plan);
    assert!(!text.contains("Worst case per cycle"), "{text}");
}
