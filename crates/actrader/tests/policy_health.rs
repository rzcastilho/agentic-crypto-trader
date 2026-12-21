//! Rule tests for market and system health: `market-entry-slippage`, `data-fresh`, `spread`,
//! `clock-offset`, `ai-healthy`, `volatility`, `price-move`, `pair-trading` and `records-writable`
//! (feature 005, FR-018 – FR-025, US4, SC-004).
//!
//! Each rule passes just inside its bound, fails just beyond it, and fails an entry with
//! `input unavailable` when its input is `None`.

mod common;

use std::time::Duration;

use actrader::policy::input::OrderMethod;
use actrader::policy::rules::{RuleId, check};
use actrader::policy::{ResultKind, RuleResult};
use common::policy::{PolicyInput, dec};

fn run(rule: RuleId, input: &PolicyInput) -> RuleResult {
    check(rule, &input.build()).expect("the rule is implemented")
}

fn outcome(rule: RuleId, input: &PolicyInput) -> ResultKind {
    run(rule, input).result
}

/// The rule passes at `inside`, fails at `beyond`, and a failure names measured values and bound.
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

/// With its input missing the rule fails an entry, says what is unavailable and measures nothing.
fn unavailable(rule: RuleId, input: &PolicyInput, what: &str) {
    let result = run(rule, input);
    assert_eq!(result.result, ResultKind::Fail, "{rule:?}: {result:?}");
    let text = result.unavailable.as_deref().expect("unavailable is set");
    assert!(
        text.starts_with("input unavailable: ") && text.contains(what),
        "{text}"
    );
    assert!(result.measured.is_empty());
}

#[test]
fn the_default_entry_passes_every_health_rule() {
    for rule in [
        RuleId::MarketEntrySlippage,
        RuleId::DataFresh,
        RuleId::Spread,
        RuleId::ClockOffset,
        RuleId::AiHealthy,
        RuleId::Volatility,
        RuleId::PriceMove,
        RuleId::PairTrading,
        RuleId::RecordsWritable,
    ] {
        assert_eq!(
            outcome(rule, &PolicyInput::new()),
            ResultKind::Pass,
            "{rule:?}"
        );
    }
}

#[test]
fn a_market_entry_fails_because_the_book_depth_is_not_visible() {
    let market = PolicyInput::new().method(Some(OrderMethod::Market));
    let result = run(RuleId::MarketEntrySlippage, &market);
    assert_eq!(result.result, ResultKind::Fail);
    assert_eq!(
        result.unavailable.as_deref(),
        Some("input unavailable: visible book depth — a limit entry is required")
    );
    assert!(result.explanation.contains("market-entry-slippage"));
}

#[test]
fn a_limit_entry_is_not_subject_to_market_entry_slippage() {
    let limit = PolicyInput::new().method(Some(OrderMethod::Limit));
    let result = run(RuleId::MarketEntrySlippage, &limit);
    assert_eq!(result.result, ResultKind::Pass);
    assert!(result.unavailable.is_none());
    assert_eq!(result.measured["method"], "limit");
}

#[test]
fn a_missing_order_method_fails_the_entry() {
    unavailable(
        RuleId::MarketEntrySlippage,
        &PolicyInput::new().method(None),
        "order method",
    );
}

#[test]
fn book_age_is_inclusive_at_ten_seconds() {
    let at = |millis: u64| {
        PolicyInput::new().health(|h| h.book_age = Some(Duration::from_millis(millis)))
    };
    assert_eq!(outcome(RuleId::DataFresh, &at(10_000)), ResultKind::Pass);
    let fail = run(RuleId::DataFresh, &at(10_001));
    assert_eq!(fail.result, ResultKind::Fail);
    assert_eq!(fail.measured["book_age_seconds"], "10.001");
    assert!(fail.explanation.contains("older"), "{}", fail.explanation);
}

#[test]
fn a_missed_candle_fails_data_freshness_with_a_fresh_book() {
    let missed = PolicyInput::new().health(|h| h.candle_missed = Some(true));
    let result = run(RuleId::DataFresh, &missed);
    assert_eq!(result.result, ResultKind::Fail);
    assert_eq!(result.measured["candle_missed"], "true");
    assert!(
        result.explanation.contains("candle was missed"),
        "{}",
        result.explanation
    );
}

#[test]
fn data_freshness_needs_both_the_book_age_and_the_candle_check() {
    unavailable(
        RuleId::DataFresh,
        &PolicyInput::new().health(|h| h.book_age = None),
        "book age",
    );
    unavailable(
        RuleId::DataFresh,
        &PolicyInput::new().health(|h| h.candle_missed = None),
        "candle",
    );
}

#[test]
fn the_spread_is_inclusive_at_the_configured_limit() {
    // 0.2 % passes and 0.21 % fails at the default limit of 0.2.
    boundary(
        RuleId::Spread,
        |spread| PolicyInput::new().health(|h| h.spread = Some(dec(spread))),
        "0.002",
        "0.0021",
    );
    let fail = run(
        RuleId::Spread,
        &PolicyInput::new().health(|h| h.spread = Some(dec("0.0021"))),
    );
    assert_eq!(fail.measured["spread_percent"], "0.21");
    assert_eq!(fail.limit, "≤ 0.2%");
}

#[test]
fn the_spread_follows_the_configured_limit() {
    let spread = |limit: &str| {
        PolicyInput::new()
            .limits(|l| l.spread_limit = dec(limit))
            .health(|h| h.spread = Some(dec("0.0021")))
    };
    assert_eq!(outcome(RuleId::Spread, &spread("0.21")), ResultKind::Pass);
    assert_eq!(outcome(RuleId::Spread, &spread("0.2")), ResultKind::Fail);
}

#[test]
fn the_clock_offset_is_inclusive_at_one_second_either_way() {
    boundary(
        RuleId::ClockOffset,
        |ms| PolicyInput::new().health(|h| h.clock_offset_ms = ms.parse().ok()),
        "1000",
        "1001",
    );
    boundary(
        RuleId::ClockOffset,
        |ms| PolicyInput::new().health(|h| h.clock_offset_ms = ms.parse().ok()),
        "-1000",
        "-1001",
    );
}

#[test]
fn the_ai_failure_streak_passes_at_two_and_fails_at_three() {
    let streak = |n: u32| PolicyInput::new().risk(|r| r.ai_failure_streak = n);
    assert_eq!(outcome(RuleId::AiHealthy, &streak(0)), ResultKind::Pass);
    assert_eq!(outcome(RuleId::AiHealthy, &streak(2)), ResultKind::Pass);
    let fail = run(RuleId::AiHealthy, &streak(3));
    assert_eq!(fail.result, ResultKind::Fail);
    assert_eq!(fail.measured["ai_failure_streak"], "3");
    assert!(fail.explanation.contains("bound"));
}

#[test]
fn volatility_is_inclusive_at_four_times_the_prior_atr() {
    boundary(
        RuleId::Volatility,
        |range| PolicyInput::new().health(|h| h.latest_true_range = Some(dec(range))),
        "4",
        "4.0001",
    );
    let fail = run(
        RuleId::Volatility,
        &PolicyInput::new().health(|h| h.latest_true_range = Some(dec("5"))),
    );
    assert_eq!(fail.measured["true_range_to_atr"], "5");
}

#[test]
fn volatility_without_enough_candles_is_unavailable() {
    // Fewer than 15 candles leave the prior ATR (or the range) unknown.
    unavailable(
        RuleId::Volatility,
        &PolicyInput::new().health(|h| h.atr14_prior = None),
        "15 closed candles",
    );
    unavailable(
        RuleId::Volatility,
        &PolicyInput::new().health(|h| h.latest_true_range = None),
        "15 closed candles",
    );
}

#[test]
fn the_price_move_is_capped_at_the_tolerance_or_half_a_percent_whichever_is_less() {
    // Tolerance 0.3 % (the default input): the cap is 0.3 %, reference 100.
    boundary(
        RuleId::PriceMove,
        |ask| PolicyInput::new().health(|h| h.best_ask = Some(dec(ask))),
        "100.3",
        "100.31",
    );
    // Downward moves count the same.
    assert_eq!(
        outcome(
            RuleId::PriceMove,
            &PolicyInput::new().health(|h| h.best_ask = Some(dec("99.69")))
        ),
        ResultKind::Fail
    );
}

#[test]
fn a_tolerance_of_one_percent_is_evaluated_at_half_a_percent() {
    let wide = |ask: &str| {
        let mut input = PolicyInput::new().health(|h| h.best_ask = Some(dec(ask)));
        input = input.tolerance(Some("0.01"));
        input
    };
    assert_eq!(outcome(RuleId::PriceMove, &wide("100.5")), ResultKind::Pass);
    let fail = run(RuleId::PriceMove, &wide("100.51"));
    assert_eq!(fail.result, ResultKind::Fail);
    assert_eq!(fail.limit, "≤ 0.5% of the reference price");
    assert_eq!(fail.measured["move_percent"], "0.51");
}

#[test]
fn the_price_move_needs_the_ask_and_the_reference_price() {
    unavailable(
        RuleId::PriceMove,
        &PolicyInput::new().health(|h| h.best_ask = None),
        "best ask",
    );
    let mut no_reference = PolicyInput::new();
    no_reference = no_reference.reference_price(None);
    unavailable(RuleId::PriceMove, &no_reference, "reference price");
}

#[test]
fn a_pair_that_is_not_trading_fails_the_entry() {
    let halted = PolicyInput::new().health(|h| h.pair_trading = Some(false));
    let fail = run(RuleId::PairTrading, &halted);
    assert_eq!(fail.result, ResultKind::Fail);
    assert_eq!(fail.measured["pair_trading"], "false");
}

#[test]
fn an_unwritable_record_store_fails_the_entry() {
    let broken = PolicyInput::new().health(|h| h.records_writable = Some(false));
    let fail = run(RuleId::RecordsWritable, &broken);
    assert_eq!(fail.result, ResultKind::Fail);
    assert_eq!(fail.measured["records_writable"], "false");
}

#[test]
fn every_health_rule_fails_an_entry_when_its_input_is_missing() {
    unavailable(
        RuleId::Spread,
        &PolicyInput::new().health(|h| h.spread = None),
        "spread",
    );
    unavailable(
        RuleId::ClockOffset,
        &PolicyInput::new().health(|h| h.clock_offset_ms = None),
        "clock offset",
    );
    unavailable(
        RuleId::PairTrading,
        &PolicyInput::new().health(|h| h.pair_trading = None),
        "pair",
    );
    unavailable(
        RuleId::RecordsWritable,
        &PolicyInput::new().health(|h| h.records_writable = None),
        "record store",
    );
    // The streak is counted by the system and is never missing.
    assert_eq!(
        outcome(RuleId::AiHealthy, &PolicyInput::new()),
        ResultKind::Pass
    );
}

#[test]
fn the_health_rules_never_reject_an_exit() {
    use actrader::policy::evaluate;
    use actrader::policy::input::ActionType;
    use actrader::policy::risk_state::OpenPosition;
    let mut input = PolicyInput::new()
        .action_type(ActionType::FullExit)
        .quantity("1")
        .health(|h| {
            h.spread = Some(dec("0.5"));
            h.book_age = Some(Duration::from_secs(600));
            h.candle_missed = Some(true);
            h.clock_offset_ms = Some(60_000);
            h.pair_trading = Some(false);
            h.records_writable = Some(false);
            h.atr14_prior = None;
        })
        .risk(|r| {
            r.ai_failure_streak = 9;
            r.position = Some(OpenPosition {
                quantity: dec("2"),
                cost_basis: dec("200"),
                stop_price: dec("98"),
                ..OpenPosition::default()
            });
        })
        .build();
    input.action.proposal_figures = None;
    let evaluation = evaluate(&input);
    assert!(
        evaluation
            .results
            .iter()
            .all(|r| r.result == ResultKind::Pass),
        "{evaluation:#?}"
    );
}
