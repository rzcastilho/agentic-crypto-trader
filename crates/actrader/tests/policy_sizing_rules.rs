//! Rule tests for sizing, exposure and stop-band checks: `risk-per-trade`, `position-value`,
//! `reward-to-risk`, `fee-viability`, `liquidity` and the upper bound of `stop-distance`
//! (feature 005, FR-012 – FR-017, FR-037, US5).
//!
//! The default input is an entry at 100 with a stop at 98 and a target at 104 on capital 1000, sized
//! to 4.173 units: per-unit risk 2.396, maximum loss 9.998508 (0.9998508 % of capital), order value
//! 417.3 (41.73 %), reward-to-risk 2, gain 16.692 against fees 0.85 (19.6×).

mod common;

use actrader::policy::figures::{Bar, avg_traded_value_20};
use actrader::policy::rules::{RuleId, check};
use actrader::policy::{ResultKind, RuleResult};
use common::policy::{PolicyInput, dec};

fn run(rule: RuleId, input: &PolicyInput) -> RuleResult {
    check(rule, &input.build()).expect("the rule is implemented")
}

fn outcome(rule: RuleId, input: &PolicyInput) -> ResultKind {
    run(rule, input).result
}

/// The rule passes at `inside`, fails at `beyond`, and names its measured value and bound.
fn boundary(rule: RuleId, make: impl Fn(&str) -> PolicyInput, inside: &str, beyond: &str) {
    let pass = run(rule, &make(inside));
    assert_eq!(
        pass.result,
        ResultKind::Pass,
        "{rule:?} at {inside}: {pass:?}"
    );
    let fail = run(rule, &make(beyond));
    assert_eq!(
        fail.result,
        ResultKind::Fail,
        "{rule:?} at {beyond}: {fail:?}"
    );
    assert!(
        fail.unavailable.is_none(),
        "{rule:?} is measured, not unavailable"
    );
    assert!(
        !fail.measured.is_empty(),
        "{rule:?} names its measured value"
    );
    assert!(
        fail.explanation.contains(rule.as_str()) && fail.explanation.contains("bound"),
        "{}",
        fail.explanation
    );
}

#[test]
fn the_default_entry_passes_every_sizing_rule() {
    for rule in [
        RuleId::RiskPerTrade,
        RuleId::PositionValue,
        RuleId::RewardToRisk,
        RuleId::FeeViability,
        RuleId::Liquidity,
        RuleId::StopDistance,
    ] {
        assert_eq!(
            outcome(rule, &PolicyInput::new()),
            ResultKind::Pass,
            "{rule:?}"
        );
    }
}

#[test]
fn risk_per_trade_is_inclusive_at_the_limit_and_fails_just_beyond() {
    boundary(
        RuleId::RiskPerTrade,
        |limit| PolicyInput::new().limits(|l| l.risk_per_trade = dec(limit)),
        "0.9998508",
        "0.9998507",
    );
    let result = run(RuleId::RiskPerTrade, &PolicyInput::new());
    assert_eq!(result.measured["max_loss"], "9.998508");
    assert_eq!(result.measured["capital"], "1000");
    assert_eq!(result.measured["max_loss_percent"], "0.9998508");
}

#[test]
fn risk_per_trade_catches_an_oversized_quantity_the_sizing_would_have_cut() {
    let result = run(RuleId::RiskPerTrade, &PolicyInput::new().quantity("5"));
    assert_eq!(result.result, ResultKind::Fail);
    assert_eq!(result.measured["max_loss"], "11.98");
}

#[test]
fn risk_per_trade_follows_a_configured_limit() {
    for (limit, quantity, expected) in [
        ("0.5", "2.086", ResultKind::Pass),
        ("0.5", "2.087", ResultKind::Fail),
        ("2", "8.347", ResultKind::Pass),
        ("2", "8.348", ResultKind::Fail),
    ] {
        let input = PolicyInput::new()
            .limits(|l| l.risk_per_trade = dec(limit))
            .quantity(quantity);
        assert_eq!(
            outcome(RuleId::RiskPerTrade, &input),
            expected,
            "{limit} at {quantity}"
        );
    }
}

#[test]
fn position_value_is_inclusive_at_the_cap_and_fails_just_beyond() {
    boundary(
        RuleId::PositionValue,
        |cap| PolicyInput::new().limits(|l| l.position_value_cap = dec(cap)),
        "41.73",
        "41.72",
    );
    let result = run(RuleId::PositionValue, &PolicyInput::new());
    assert_eq!(result.measured["order_value"], "417.3");
    assert_eq!(result.measured["order_value_percent"], "41.73");
}

#[test]
fn position_value_fails_an_order_worth_more_than_the_capital_at_the_default_cap() {
    let input = PolicyInput::new().quantity("10.001");
    let result = run(RuleId::PositionValue, &input);
    assert_eq!(result.result, ResultKind::Fail);
    assert_eq!(result.measured["order_value_percent"], "100.01");
    assert_eq!(
        outcome(RuleId::PositionValue, &PolicyInput::new().quantity("10")),
        ResultKind::Pass,
        "exactly 100 % passes"
    );
}

#[test]
fn reward_to_risk_is_inclusive_at_the_limit_and_fails_just_beyond() {
    // Target 103.9: (103.9 − 100) ÷ (100 − 98) = 1.95.
    boundary(
        RuleId::RewardToRisk,
        |limit| {
            PolicyInput::new()
                .target(Some("103.9"))
                .limits(|l| l.min_reward_to_risk = dec(limit))
        },
        "1.95",
        "1.96",
    );
    let result = run(
        RuleId::RewardToRisk,
        &PolicyInput::new().target(Some("103.9")),
    );
    assert_eq!(result.measured["reward_to_risk"], "1.95");
}

#[test]
fn reward_to_risk_is_not_rounded_before_the_comparison() {
    // (101.5 − 100) ÷ (100 − 98.5) = 1 exactly; (100.4995 − 100) ÷ 0.5 = 0.999 → just under 1.
    let at = PolicyInput::new()
        .stop(Some("98.5"))
        .target(Some("101.5"))
        .limits(|l| l.min_reward_to_risk = dec("1"));
    assert_eq!(outcome(RuleId::RewardToRisk, &at), ResultKind::Pass);
    let under = PolicyInput::new()
        .stop(Some("99.5"))
        .target(Some("100.49999"))
        .limits(|l| l.min_reward_to_risk = dec("1"));
    assert_eq!(outcome(RuleId::RewardToRisk, &under), ResultKind::Fail);
}

#[test]
fn a_time_exit_only_entry_has_no_target_and_fails_both_target_rules() {
    for rule in [RuleId::RewardToRisk, RuleId::FeeViability] {
        let result = run(rule, &PolicyInput::new().target(None));
        assert_eq!(result.result, ResultKind::Fail, "{rule:?}");
        assert_eq!(
            result.unavailable.as_deref(),
            Some("input unavailable: no profit target"),
            "{rule:?}"
        );
        assert!(result.measured.is_empty(), "{rule:?}");
    }
}

#[test]
fn fee_viability_is_inclusive_at_three_times_the_round_trip_fees() {
    // Fee 5 %, entry 170, target 230: gain 60 per unit against fees 0.05 × 400 = 20 → exactly 3.
    let make = |target: &str| {
        PolicyInput::new()
            .reference("170")
            .stop(Some("160"))
            .target(Some(target))
            .rules(|r| r.taker_fee = dec("0.05"))
    };
    boundary(RuleId::FeeViability, make, "230", "229");
    let result = run(RuleId::FeeViability, &make("230"));
    assert_eq!(result.measured["gain_to_fees"], "3");
}

#[test]
fn fee_viability_fails_a_gain_the_fees_would_eat() {
    // Entry 100, target 100.2, fee 0.1 %: gain 0.2 against fees 0.2002 per unit.
    let input = PolicyInput::new().target(Some("100.2"));
    let result = run(RuleId::FeeViability, &input);
    assert_eq!(result.result, ResultKind::Fail);
    assert!(result.explanation.contains("fee-viability"));
}

#[test]
fn liquidity_is_inclusive_at_the_fraction_and_fails_just_beyond() {
    // Order value 417.3 is exactly 1 % of 41 730.
    boundary(
        RuleId::Liquidity,
        |avg| PolicyInput::new().health(|h| h.avg_traded_value_20 = Some(dec(avg))),
        "41730",
        "41729",
    );
    let result = run(
        RuleId::Liquidity,
        &PolicyInput::new().health(|h| h.avg_traded_value_20 = Some(dec("41730"))),
    );
    assert_eq!(result.measured["order_value_percent"], "1");
    assert_eq!(result.measured["avg_traded_value"], "41730");
}

#[test]
fn liquidity_follows_a_configured_fraction() {
    let input = |fraction: &str| {
        PolicyInput::new()
            .health(|h| h.avg_traded_value_20 = Some(dec("41730")))
            .limits(|l| l.liquidity_fraction = dec(fraction))
    };
    assert_eq!(outcome(RuleId::Liquidity, &input("5")), ResultKind::Pass);
    assert_eq!(outcome(RuleId::Liquidity, &input("0.9")), ResultKind::Fail);
}

#[test]
fn liquidity_is_unavailable_with_fewer_than_twenty_candles() {
    let bar = Bar {
        high: dec("101"),
        low: dec("99"),
        close: dec("100"),
        volume: dec("10"),
    };
    let bars = vec![bar; 20];
    assert_eq!(avg_traded_value_20(&bars[..19]), None);
    assert_eq!(avg_traded_value_20(&bars), Some(dec("1000")));
    let result = run(
        RuleId::Liquidity,
        &PolicyInput::new().health(|h| h.avg_traded_value_20 = avg_traded_value_20(&bars[..19])),
    );
    assert_eq!(result.result, ResultKind::Fail);
    assert!(
        result
            .unavailable
            .as_deref()
            .unwrap()
            .starts_with("input unavailable")
    );
    assert!(result.measured.is_empty());
}

#[test]
fn a_zero_or_missing_capital_makes_the_percentage_rules_unavailable() {
    for capital in [None, Some("0")] {
        for rule in [RuleId::RiskPerTrade, RuleId::PositionValue] {
            let result = run(rule, &PolicyInput::new().capital(capital));
            assert_eq!(result.result, ResultKind::Fail, "{rule:?} {capital:?}");
            assert_eq!(
                result.unavailable.as_deref(),
                Some("input unavailable: capital"),
                "{rule:?} {capital:?}"
            );
        }
    }
}

#[test]
fn missing_inputs_fail_each_entry_rule_and_name_the_input() {
    let cases = [
        (
            RuleId::RiskPerTrade,
            PolicyInput::new().health(|_| {}).stop(None),
        ),
        (RuleId::PositionValue, PolicyInput::new().stop(None)),
        (
            RuleId::Liquidity,
            PolicyInput::new().health(|h| h.avg_traded_value_20 = None),
        ),
        (RuleId::RewardToRisk, PolicyInput::new().stop(None)),
    ];
    for (rule, input) in cases {
        let result = run(rule, &input);
        assert_eq!(result.result, ResultKind::Fail, "{rule:?}");
        assert!(result.unavailable.is_some(), "{rule:?}: {result:?}");
    }
}

#[test]
fn an_entry_without_a_quantity_cannot_be_measured_and_fails() {
    let mut input = PolicyInput::new().build();
    input.action.quantity = None;
    for rule in [
        RuleId::RiskPerTrade,
        RuleId::PositionValue,
        RuleId::Liquidity,
    ] {
        let result = check(rule, &input).unwrap();
        assert_eq!(result.result, ResultKind::Fail, "{rule:?}");
        assert_eq!(
            result.unavailable.as_deref(),
            Some("input unavailable: quantity"),
            "{rule:?}"
        );
    }
}

#[test]
fn the_stop_distance_upper_bound_rejects_4_2_atr_and_names_the_bound() {
    // ATR14 = 1; entry 100 → a stop at 95.8 is 4.2 ATR away, 96 is exactly 4.
    let inside = run(RuleId::StopDistance, &PolicyInput::new().stop(Some("96")));
    assert_eq!(inside.result, ResultKind::Pass);
    let beyond = run(RuleId::StopDistance, &PolicyInput::new().stop(Some("95.8")));
    assert_eq!(beyond.result, ResultKind::Fail);
    assert_eq!(beyond.measured["stop_distance_atr"], "4.2");
    assert_eq!(beyond.limit, "0.5–4");
    assert!(beyond.explanation.contains("4×"), "{}", beyond.explanation);
}

#[test]
fn every_sizing_rule_is_evaluated_and_listed_for_an_entry() {
    let evaluation = actrader::policy::evaluate(&PolicyInput::new().build());
    for rule in [
        RuleId::RiskPerTrade,
        RuleId::PositionValue,
        RuleId::RewardToRisk,
        RuleId::FeeViability,
        RuleId::Liquidity,
    ] {
        assert!(
            evaluation.results.iter().any(|r| r.rule == rule),
            "{rule:?} is registered in evaluate"
        );
    }
}

#[test]
fn an_oversized_entry_is_rejected_and_each_breached_rule_is_listed() {
    let evaluation = actrader::policy::evaluate(
        &PolicyInput::new()
            .quantity("12")
            .health(|h| h.avg_traded_value_20 = Some(dec("100000")))
            .build(),
    );
    let failed: Vec<RuleId> = evaluation
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| r.rule)
        .collect();
    for rule in [
        RuleId::RiskPerTrade,
        RuleId::PositionValue,
        RuleId::Liquidity,
    ] {
        assert!(failed.contains(&rule), "{rule:?} in {failed:?}");
    }
    assert!(!failed.contains(&RuleId::RewardToRisk));
}
