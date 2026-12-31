//! US2 (012): the expected spend and the proposed daily cap (QS5, QS6). Pure and hermetic.

use actrader::agents::roles::ModelTier;
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::domain::interval::Interval;
use actrader::gateway::usage::{PriceTable, TierPrice};
use actrader::spend::StartPlan;
use actrader::spend::estimate::{Basis, CycleSample, estimate, worst_case_cycle_cost};
use rust_decimal::Decimal;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn prices() -> PriceTable {
    PriceTable {
        standard: TierPrice::new(dec("1"), dec("4")),
        advanced: TierPrice::new(dec("5"), dec("25")),
    }
}

fn cycles(cost: &str, count: usize) -> Vec<CycleSample> {
    (0..count)
        .map(|_| CycleSample {
            cost: dec(cost),
            unknown: 0,
        })
        .collect()
}

const TIERS: [ModelTier; 2] = [ModelTier::Standard, ModelTier::Advanced];

#[test]
fn qs5_a_full_cycle_of_ten_cents_on_a_one_hour_interval() {
    let big = estimate(
        &prices(),
        &TIERS,
        Interval::H1,
        dec("10000"),
        &cycles("0.10", 5),
    )
    .unwrap();
    assert_eq!(big.basis, Basis::Measured);
    assert_eq!(big.expected_daily, dec("2.40"));
    assert_eq!(big.proposal, dec("3.60"));
    assert!(!big.exceeds_halt);

    let small = estimate(
        &prices(),
        &TIERS,
        Interval::H1,
        dec("1000"),
        &cycles("0.10", 5),
    )
    .unwrap();
    assert_eq!(small.expected_daily, dec("2.40"));
    assert_eq!(small.proposal, dec("1.67"));
    assert!(small.exceeds_halt, "72.00 over 30 days is above 50.00");
}

#[test]
fn qs6_the_worst_case_with_both_tiers_priced() {
    assert_eq!(
        worst_case_cycle_cost(&prices(), &TIERS),
        Some(dec("4.36608"))
    );
}

#[test]
fn the_measured_basis_needs_five_eligible_full_cycles_and_no_unknown_cost() {
    let four = estimate(
        &prices(),
        &TIERS,
        Interval::H1,
        dec("10000"),
        &cycles("0.10", 4),
    )
    .unwrap();
    assert_eq!(four.basis, Basis::WorstCase);
    let mut with_unknown = cycles("0.10", 5);
    with_unknown[0].unknown = 1;
    let e = estimate(&prices(), &TIERS, Interval::H1, dec("10000"), &with_unknown).unwrap();
    assert_eq!(
        e.basis,
        Basis::WorstCase,
        "the unknown-cost cycle is not eligible"
    );
}

#[test]
fn a_four_hour_interval_has_a_quarter_of_the_cycles_a_day() {
    let samples = cycles("0.10", 5);
    let one = estimate(&prices(), &TIERS, Interval::H1, dec("10000"), &samples).unwrap();
    let four = estimate(&prices(), &TIERS, Interval::H4, dec("10000"), &samples).unwrap();
    assert_eq!(four.cycles_per_day, dec("6"));
    assert_eq!(four.expected_daily, dec("0.60"));
    assert_eq!(one.expected_daily, four.expected_daily * Decimal::from(4));
    assert_eq!(four.proposal, dec("0.90"));
}

fn priced_config(interval: Interval) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), interval);
    for ((tier, kind), value) in [
        (
            (
                ModelTier::Standard,
                actrader::config::ai::PriceKind::InputPerMtok,
            ),
            1,
        ),
        (
            (
                ModelTier::Standard,
                actrader::config::ai::PriceKind::OutputPerMtok,
            ),
            4,
        ),
        (
            (
                ModelTier::Advanced,
                actrader::config::ai::PriceKind::InputPerMtok,
            ),
            5,
        ),
        (
            (
                ModelTier::Advanced,
                actrader::config::ai::PriceKind::OutputPerMtok,
            ),
            25,
        ),
    ] {
        config.ai.prices.insert(
            (tier, kind),
            Sourced::new(Some(Decimal::from(value)), Source::CommandLine),
        );
    }
    config
}

#[test]
fn an_explicit_cap_overrides_the_proposal_but_the_proposal_is_still_shown() {
    let mut config = priced_config(Interval::H1);
    config.allocation = Sourced::new("10000".parse().unwrap(), Source::CommandLine);
    let proposed = StartPlan::resolve(&config, &[]).unwrap();
    let cap = proposed.cap.as_ref().unwrap();
    assert_eq!(cap.source, "proposed from interval");
    assert_eq!(cap.value, proposed.estimate.unwrap().proposal);

    config.ai.daily_spend_cap = Some(Sourced::new(dec("5"), Source::CommandLine));
    let explicit = StartPlan::resolve(&config, &[]).unwrap();
    let cap = explicit.cap.as_ref().unwrap();
    assert_eq!((cap.value, cap.source.as_str()), (dec("5"), "command line"));
    assert_eq!(
        explicit.estimate.unwrap().proposal,
        proposed.estimate.unwrap().proposal
    );
}

#[test]
fn the_interval_scales_the_expected_spend_and_the_proposal_of_a_plan() {
    let one = StartPlan::resolve(&priced_config(Interval::H1), &[]).unwrap();
    let four = StartPlan::resolve(&priced_config(Interval::H4), &[]).unwrap();
    let (one, four) = (one.estimate.unwrap(), four.estimate.unwrap());
    assert_eq!(one.expected_daily, four.expected_daily * Decimal::from(4));
}

#[test]
fn an_anthropic_plan_with_an_unpriced_tier_is_refused() {
    let mut config = priced_config(Interval::H1);
    config.ai.prices.insert(
        (
            ModelTier::Advanced,
            actrader::config::ai::PriceKind::OutputPerMtok,
        ),
        Sourced::new(None, Source::Default),
    );
    let error = StartPlan::resolve(&config, &[]).unwrap_err();
    let text = error.render();
    assert!(text.contains("advanced"), "{text}");
    assert!(text.contains("ai.price.advanced.output_per_mtok"), "{text}");
}
