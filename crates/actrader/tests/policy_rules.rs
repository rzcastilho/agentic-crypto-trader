//! Rule tests for the US1 checks: `action-type-known`, `stop-present`, `figures-consistent` and
//! `stop-distance` (feature 005, FR-004, FR-005, FR-037).

mod common;

use actrader::policy::input::{
    ActionClass, ActionType, EvaluationInput, HealthInputs, OrderMethod, Phase, ProposalFigures,
};
use actrader::policy::risk_state::{Halt, HaltRule, OpenPosition, ResumeCondition};
use actrader::policy::rules::{RuleId, check, entry_rules, reducing_rules};
use actrader::policy::{ResultKind, RuleResult, Verdict, evaluate_indexed};
use common::policy::{PolicyInput, T0, dec};
use std::collections::BTreeMap;
use std::time::Duration;

fn run(rule: RuleId, input: &PolicyInput) -> RuleResult {
    check(rule, &input.build()).expect("the rule is implemented")
}

#[test]
fn a_known_type_passes_and_an_unknown_one_fails() {
    let known = run(RuleId::ActionTypeKnown, &PolicyInput::new());
    assert_eq!(known.result, ResultKind::Pass);
    let unknown = run(
        RuleId::ActionTypeKnown,
        &PolicyInput::new().action_type(ActionType::Unknown("short_sell".into())),
    );
    assert_eq!(unknown.result, ResultKind::Fail);
    assert_eq!(unknown.measured["type"], "short_sell");
    assert!(unknown.explanation.contains("action-type-known"));
}

#[test]
fn a_stop_must_be_present() {
    assert_eq!(
        run(RuleId::StopPresent, &PolicyInput::new()).result,
        ResultKind::Pass
    );
    let missing = run(RuleId::StopPresent, &PolicyInput::new().stop(None));
    assert_eq!(missing.result, ResultKind::Fail);
    assert!(missing.explanation.contains("stop-present"));
}

fn figures(input: &PolicyInput) -> ProposalFigures {
    input
        .build()
        .action
        .proposal_figures
        .expect("the builder attaches figures")
}

#[test]
fn consistent_figures_pass() {
    let result = run(RuleId::FiguresConsistent, &PolicyInput::new());
    assert_eq!(result.result, ResultKind::Pass, "{}", result.explanation);
}

#[test]
fn a_mismatch_on_any_one_figure_fails_and_names_it() {
    type Tamper = fn(&mut ProposalFigures);
    let cases: [(&str, Tamper); 5] = [
        ("per_unit_risk", |f| f.per_unit_risk += dec("0.001")),
        ("max_loss", |f| f.max_loss -= dec("0.01")),
        ("order_value", |f| f.order_value += dec("1")),
        ("reward_to_risk", |f| f.reward_to_risk = Some(dec("3"))),
        ("quantity", |f| f.quantity += dec("0.001")),
    ];
    for (field, tamper) in cases {
        let mut attached = figures(&PolicyInput::new());
        tamper(&mut attached);
        let input = PolicyInput::new().attached_figures(Some(attached));
        let result = run(RuleId::FiguresConsistent, &input);
        assert_eq!(result.result, ResultKind::Fail, "{field}");
        assert!(result.measured.contains_key(field), "{field}: {result:?}");
        assert_eq!(result.measured["mismatches"], "1", "{field}");
    }
}

#[test]
fn reward_to_risk_is_compared_at_four_decimals() {
    let mut attached = figures(&PolicyInput::new());
    let exact = attached.reward_to_risk.expect("a target is set");
    attached.reward_to_risk = Some(exact + dec("0.00001"));
    let input = PolicyInput::new().attached_figures(Some(attached));
    assert_eq!(
        run(RuleId::FiguresConsistent, &input).result,
        ResultKind::Pass
    );
}

#[test]
fn no_attached_figures_or_no_capital_fails_as_unavailable() {
    let none = run(
        RuleId::FiguresConsistent,
        &PolicyInput::new().attached_figures(None),
    );
    assert_eq!(none.result, ResultKind::Fail);
    assert_eq!(
        none.unavailable.as_deref(),
        Some("input unavailable: proposal figures")
    );
    let no_capital = run(
        RuleId::FiguresConsistent,
        &PolicyInput::new()
            .capital(None)
            .attached_figures(Some(figures(&PolicyInput::new()))),
    );
    assert_eq!(no_capital.result, ResultKind::Fail);
    assert!(no_capital.unavailable.is_some());
}

/// The stop sits `distance` ATRs below an entry of 100 with ATR14 = 1.
fn stop_for(distance: &str) -> String {
    (dec("100") - dec(distance)).to_string()
}

#[test]
fn stop_distance_bounds_are_inclusive() {
    for (distance, passes) in [
        ("0.5", true),
        ("0.49", false),
        ("0.3", false),
        ("4", true),
        ("4.2", false),
        ("2", true),
    ] {
        let stop = stop_for(distance);
        let result = run(
            RuleId::StopDistance,
            &PolicyInput::new().stop(Some(&stop)).target(Some("110")),
        );
        let expected = if passes {
            ResultKind::Pass
        } else {
            ResultKind::Fail
        };
        assert_eq!(result.result, expected, "distance {distance}");
        assert_eq!(result.measured["stop_distance_atr"], distance);
    }
}

#[test]
fn a_stop_at_point_three_atr_is_rejected_naming_the_measure_and_the_bound() {
    let result = run(RuleId::StopDistance, &PolicyInput::new().stop(Some("99.7")));
    assert_eq!(result.result, ResultKind::Fail);
    assert_eq!(result.limit, "0.5–4");
    assert_eq!(result.measured["stop_distance_atr"], "0.3");
    assert!(result.explanation.contains("stop-distance"));
    assert!(result.explanation.contains("0.3"));
    assert!(result.explanation.contains("0.5–4"));
}

#[test]
fn a_missing_atr_fails_the_entry_as_unavailable() {
    for atr in [None, Some("0")] {
        let result = run(RuleId::StopDistance, &PolicyInput::new().atr14(atr));
        assert_eq!(result.result, ResultKind::Fail);
        assert!(result.measured.is_empty());
        assert!(
            result
                .unavailable
                .as_deref()
                .is_some_and(|u| u.starts_with("input unavailable:")),
            "{result:?}"
        );
    }
}

#[test]
fn agent_stated_figures_feed_no_rule_but_the_consistency_check() {
    // Wrong attached figures change only `figures-consistent`.
    let mut attached = figures(&PolicyInput::new());
    attached.max_loss = dec("0.01");
    attached.order_value = dec("1");
    let tampered = PolicyInput::new().attached_figures(Some(attached));
    let honest = PolicyInput::new();
    for rule in [
        RuleId::ActionTypeKnown,
        RuleId::StopPresent,
        RuleId::StopDistance,
    ] {
        assert_eq!(run(rule, &tampered), run(rule, &honest), "{rule:?}");
    }
    assert_ne!(
        run(RuleId::FiguresConsistent, &tampered),
        run(RuleId::FiguresConsistent, &honest)
    );
}

// ---------------------------------------------------------------------------------------------
// Per-rule coverage audit (FR-037, Constitution III): every rule id has a case that passes, a
// case that fails, and a missing-data case, all registered in one table.
// ---------------------------------------------------------------------------------------------

/// A change to the base input of a rule's class.
type Change = fn(&mut EvaluationInput);

/// What happens to a rule when the input it reads is missing.
enum Missing {
    /// Removing this input makes the rule report `input unavailable` (a failure for an entry, a
    /// pass for a reducing action).
    Input(Change),
    /// The rule reads only values that are always present (counters, flags the action carries):
    /// with every optional input stripped it never reports `input unavailable`.
    AlwaysPresent,
}

struct Case {
    /// The input just inside the limit.
    pass: Change,
    /// The input just beyond it.
    fail: Change,
    missing: Missing,
}

fn keep(_: &mut EvaluationInput) {}

fn halt() -> Halt {
    Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.1".into(),
        limit: "3".into(),
        since: T0,
        resume: ResumeCondition::DailyReset,
    }
}

fn holding(input: &mut EvaluationInput, quantity: &str, stop: &str) {
    input.risk.position = Some(OpenPosition {
        quantity: dec(quantity),
        cost_basis: dec("1000"),
        stop_price: dec(stop),
        ..OpenPosition::default()
    });
}

/// A partial exit of 5 from a position of 10, with a healthy book.
fn exit_base() -> EvaluationInput {
    let mut input = PolicyInput::new().build();
    input.action.action_type = ActionType::PartialExit;
    input.action.quantity = Some(dec("5"));
    input.action.proposal_figures = None;
    holding(&mut input, "10", "98");
    input
}

/// A stop adjustment from 98 to 98.5 on a held position, with a bid of 99.99.
fn stop_base() -> EvaluationInput {
    let mut input = exit_base();
    input.action.action_type = ActionType::StopAdjust;
    input.action.quantity = None;
    input.action.stop_price = Some(dec("98.5"));
    input
}

fn base_for(rule: RuleId) -> EvaluationInput {
    match rule {
        RuleId::ExitWithinHeld
        | RuleId::ExitMinQuantity
        | RuleId::ExitMinValue
        | RuleId::ExitQuantityIncrement => exit_base(),
        RuleId::StopTightensOnly | RuleId::StopBelowBid => stop_base(),
        _ => PolicyInput::new().build(),
    }
}

fn case_table() -> BTreeMap<RuleId, Case> {
    use Missing::{AlwaysPresent, Input};
    let mut t = BTreeMap::new();
    let mut add = |rule, pass, fail, missing| {
        assert!(
            t.insert(
                rule,
                Case {
                    pass,
                    fail,
                    missing
                }
            )
            .is_none(),
            "{rule:?} registered twice"
        );
    };
    add(
        RuleId::ActionTypeKnown,
        keep,
        |i| i.action.action_type = ActionType::Unknown("short_sell".into()),
        AlwaysPresent,
    );
    add(
        RuleId::NoActiveHalt,
        keep,
        |i| i.risk.active_halts.push(halt()),
        AlwaysPresent,
    );
    add(
        RuleId::StopPresent,
        keep,
        |i| i.action.stop_price = None,
        AlwaysPresent,
    );
    add(
        RuleId::FiguresConsistent,
        keep,
        |i| {
            if let Some(f) = i.action.proposal_figures.as_mut() {
                f.max_loss -= dec("0.01");
            }
        },
        Input(|i| i.action.proposal_figures = None),
    );
    add(
        RuleId::RiskPerTrade,
        keep,
        |i| i.limits.risk_per_trade = dec("0.5"),
        Input(|i| i.risk.capital = None),
    );
    add(
        RuleId::PositionValue,
        keep,
        |i| i.limits.position_value_cap = dec("10"),
        Input(|i| i.risk.capital = None),
    );
    add(
        RuleId::RewardToRisk,
        keep,
        |i| i.action.target_price = Some(dec("101")),
        Input(|i| i.action.target_price = None),
    );
    add(
        RuleId::FeeViability,
        keep,
        |i| i.action.target_price = Some(dec("100.1")),
        Input(|i| i.action.target_price = None),
    );
    add(
        RuleId::Liquidity,
        keep,
        |i| i.health.avg_traded_value_20 = Some(dec("1000")),
        Input(|i| i.health.avg_traded_value_20 = None),
    );
    add(
        RuleId::StopDistance,
        keep,
        |i| i.action.stop_price = Some(dec("99.7")),
        Input(|i| i.health.atr14 = None),
    );
    add(
        RuleId::OnePosition,
        keep,
        |i| i.risk.pending_entry = true,
        AlwaysPresent,
    );
    add(
        RuleId::EntriesPerDay,
        keep,
        |i| i.risk.entries_today = i.limits.entries_per_day,
        AlwaysPresent,
    );
    add(
        RuleId::ExitGap,
        keep,
        |i| i.risk.last_exit_fill_at = Some(T0 - Duration::from_secs(600)),
        AlwaysPresent,
    );
    add(
        RuleId::LossCooldown,
        keep,
        |i| i.risk.cooldown_until = Some(T0 + Duration::from_secs(3600)),
        AlwaysPresent,
    );
    add(
        RuleId::MarketEntrySlippage,
        keep,
        |i| i.action.method = Some(OrderMethod::Market),
        Input(|i| i.action.method = None),
    );
    add(
        RuleId::DataFresh,
        keep,
        |i| i.health.book_age = Some(Duration::from_millis(10_001)),
        Input(|i| i.health.book_age = None),
    );
    add(
        RuleId::Spread,
        keep,
        |i| i.health.spread = Some(dec("0.0021")),
        Input(|i| i.health.spread = None),
    );
    add(
        RuleId::ClockOffset,
        keep,
        |i| i.health.clock_offset_ms = Some(-1_001),
        Input(|i| i.health.clock_offset_ms = None),
    );
    add(
        RuleId::AiHealthy,
        keep,
        |i| i.risk.ai_failure_streak = 3,
        AlwaysPresent,
    );
    add(
        RuleId::Volatility,
        keep,
        |i| i.health.latest_true_range = Some(dec("4.01")),
        Input(|i| i.health.latest_true_range = None),
    );
    add(
        RuleId::PriceMove,
        keep,
        |i| i.health.best_ask = Some(dec("101")),
        Input(|i| i.health.best_ask = None),
    );
    add(
        RuleId::PairTrading,
        keep,
        |i| i.health.pair_trading = Some(false),
        Input(|i| i.health.pair_trading = None),
    );
    add(
        RuleId::RecordsWritable,
        keep,
        |i| i.health.records_writable = Some(false),
        Input(|i| i.health.records_writable = None),
    );
    add(
        RuleId::ExitWithinHeld,
        keep,
        |i| i.action.quantity = Some(dec("10.001")),
        Input(|i| i.risk.position = None),
    );
    add(
        RuleId::ExitMinQuantity,
        keep,
        |i| i.action.quantity = Some(dec("0.0009")),
        Input(|i| {
            i.action.quantity = None;
            i.risk.position = None;
            i.action.action_type = ActionType::FullExit;
        }),
    );
    add(
        RuleId::ExitMinValue,
        keep,
        |i| i.action.quantity = Some(dec("0.1")),
        Input(|i| i.health.best_bid = None),
    );
    add(
        RuleId::ExitQuantityIncrement,
        keep,
        |i| i.action.quantity = Some(dec("5.0005")),
        Input(|i| i.rules.quantity_increment = dec("0")),
    );
    add(
        RuleId::StopTightensOnly,
        keep,
        |i| i.action.stop_price = Some(dec("97.99")),
        Input(|i| i.risk.position = None),
    );
    add(
        RuleId::StopBelowBid,
        keep,
        |i| i.action.stop_price = Some(dec("99.99")),
        Input(|i| i.health.best_bid = None),
    );
    t
}

fn run_with(rule: RuleId, change: Change) -> RuleResult {
    let mut input = base_for(rule);
    change(&mut input);
    check(rule, &input).expect("every rule has a check")
}

fn strip_optional_inputs(input: &mut EvaluationInput) {
    input.health = HealthInputs {
        best_bid: None,
        best_ask: None,
        spread: None,
        book_age: None,
        candle_missed: None,
        clock_offset_ms: None,
        pair_trading: None,
        atr14: None,
        latest_true_range: None,
        atr14_prior: None,
        avg_traded_value_20: None,
        records_writable: None,
    };
    input.risk.capital = None;
    input.action.proposal_figures = None;
}

#[test]
fn every_rule_has_a_pass_a_fail_and_a_missing_data_case() {
    let table = case_table();
    let all: Vec<RuleId> = entry_rules()
        .iter()
        .chain(reducing_rules())
        .copied()
        .collect();
    assert_eq!(all.len(), 29, "23 entry rules and 6 reducing rules");
    let unregistered: Vec<&str> = all
        .iter()
        .filter(|rule| !table.contains_key(rule))
        .map(|rule| rule.as_str())
        .collect();
    assert!(
        unregistered.is_empty(),
        "rules without pass/fail/missing cases: {unregistered:?}"
    );
    assert_eq!(
        table.len(),
        all.len(),
        "the table names a rule that is not in the rule table"
    );

    for rule in all {
        let case = &table[&rule];
        let id = rule.as_str();
        let class = rule.class();

        let pass = run_with(rule, case.pass);
        assert_eq!(pass.result, ResultKind::Pass, "{id} pass case: {pass:?}");
        assert!(pass.unavailable.is_none(), "{id} pass case: {pass:?}");

        let fail = run_with(rule, case.fail);
        assert_eq!(fail.result, ResultKind::Fail, "{id} fail case: {fail:?}");
        assert!(fail.explanation.contains(id), "{id} names itself: {fail:?}");

        match &case.missing {
            Missing::Input(remove) => {
                let missing = run_with(rule, *remove);
                assert!(
                    missing
                        .unavailable
                        .as_deref()
                        .is_some_and(|u| u.starts_with("input unavailable:")),
                    "{id} missing case reports unavailable: {missing:?}"
                );
                assert!(missing.measured.is_empty(), "{id}: {missing:?}");
                let expected = match class {
                    ActionClass::Entry => ResultKind::Fail,
                    ActionClass::Reducing => ResultKind::Pass,
                };
                assert_eq!(missing.result, expected, "{id} missing case: {missing:?}");
            }
            Missing::AlwaysPresent => {
                let mut input = base_for(rule);
                strip_optional_inputs(&mut input);
                let stripped = check(rule, &input).expect("every rule has a check");
                assert!(
                    stripped.unavailable.is_none(),
                    "{id} is registered as always-present but reports {stripped:?}"
                );
            }
        }
    }
}

/// Feature 009 (Constitution III): a parked entry is judged again when the Operator approves it,
/// by the same rules in the same order. Every rule's pass and fail case gives the same result in
/// the `re_check_on_approval` phase as in the first pass.
#[test]
fn every_rule_gives_the_same_pass_and_fail_in_the_re_check_phase() {
    let table = case_table();
    let all: Vec<RuleId> = entry_rules()
        .iter()
        .chain(reducing_rules())
        .copied()
        .collect();
    for rule in all {
        let case = &table[&rule];
        let id = rule.as_str();
        for (name, change, expected) in [
            ("pass", case.pass, ResultKind::Pass),
            ("fail", case.fail, ResultKind::Fail),
        ] {
            let mut initial = base_for(rule);
            change(&mut initial);
            let mut again = initial.clone();
            again.phase = Phase::ReCheckOnApproval;
            let first = check(rule, &initial).expect("every rule has a check");
            let second = check(rule, &again).expect("every rule has a check");
            assert_eq!(second.result, expected, "{id} {name} case on re-check");
            assert_eq!(second, first, "{id} {name} case: the phase changes nothing");
        }
    }
}

/// The re-check evaluation carries its phase and index, and is rejected by exactly the rule the
/// Operator's wait made fail: price beyond tolerance, a stale book, a halt, an entry limit.
#[test]
fn a_re_check_evaluation_is_rejected_by_the_rule_that_no_longer_holds() {
    let table = case_table();
    let cases = [
        RuleId::PriceMove,
        RuleId::DataFresh,
        RuleId::NoActiveHalt,
        RuleId::OnePosition,
        RuleId::EntriesPerDay,
        RuleId::Spread,
    ];
    for rule in cases {
        let mut input = base_for(rule);
        input.phase = Phase::ReCheckOnApproval;
        let passing = evaluate_indexed(&input, 1);
        assert_eq!(passing.phase, Phase::ReCheckOnApproval);
        assert_eq!(passing.evaluation_id, format!("{}:1", input.cycle_id));
        assert_eq!(passing.verdict, Verdict::Approved, "{rule:?}: {passing:?}");

        (table[&rule].fail)(&mut input);
        let failing = evaluate_indexed(&input, 1);
        assert_eq!(failing.verdict, Verdict::Rejected, "{rule:?}");
        let failed: Vec<&str> = failing
            .results
            .iter()
            .filter(|r| r.result == ResultKind::Fail)
            .map(|r| r.rule.as_str())
            .collect();
        assert!(failed.contains(&rule.as_str()), "{rule:?}: {failed:?}");
    }
}
