//! Deterministic Policy Engine (feature 005): the rules that decide whether an action may proceed.
//!
//! The engine takes plain values (the action, system-computed figures, the limits in force, health
//! inputs and the Instance's risk state) and returns an evaluation: one result per rule and a
//! verdict. Rules run in a fixed order and one failing rule rejects the action.
//!
//! Purity: this module is values in, values out. It holds no time source and does no file or
//! network access. It draws nothing non-deterministic, so equal inputs always give byte-identical
//! output. Callers supply every input, including the evaluation time, and persist every result.

pub mod approval;
pub mod explain;
pub mod figures;
pub mod input;
pub mod risk_state;
pub mod rules;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use input::{Action, ActionClass, EvaluationInput, Phase};
use rules::RuleId;

/// The outcome of one rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultKind {
    Pass,
    Fail,
}

/// The outcome of an evaluation: approved if and only if every rule passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approved,
    Rejected,
}

/// One rule's result: what was measured, the bound, and a plain-language explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleResult {
    pub rule: RuleId,
    pub result: ResultKind,
    /// Name to value, sorted by name. Empty when the input was unavailable.
    pub measured: BTreeMap<String, String>,
    /// The bound in human form, for example `0.5–4` or `≤ 0.2%`.
    pub limit: String,
    /// `input unavailable: <what>` when a needed input was missing.
    pub unavailable: Option<String>,
    /// Extra remark, for example `unchanged`.
    pub note: Option<String>,
    pub explanation: String,
}

/// An evaluation of one action: one result per applicable rule in the fixed rule order, and the
/// verdict. Serialization is byte-identical for equal inputs (ordered fields, sorted maps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyEvaluation {
    /// `<cycle_id>:<n>`, with `n` the 0-based index within the cycle.
    pub evaluation_id: String,
    pub cycle_id: Uuid,
    pub phase: Phase,
    pub action: Action,
    /// Hex SHA-256 of the canonical action form.
    pub action_digest: String,
    pub action_class: ActionClass,
    pub verdict: Verdict,
    pub results: Vec<RuleResult>,
    /// The limits in force, key to value.
    pub limits: BTreeMap<String, String>,
    /// For example `entry-only conditions do not apply`.
    pub note: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub evaluated_at: OffsetDateTime,
}

/// A stored evaluation that breaks its own invariants.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvaluationError {
    #[error("an evaluation lists at least one rule result")]
    NoResults,
    #[error("verdict {verdict:?} does not match the rule results")]
    VerdictMismatch { verdict: Verdict },
    #[error("rule `{}` does not belong in a {class:?} evaluation", .rule.as_str())]
    WrongClassRule { rule: RuleId, class: ActionClass },
    #[error("the action class does not match the action type")]
    ClassMismatch,
}

impl PolicyEvaluation {
    /// The verdict the results imply: approved if and only if every result passes.
    pub fn verdict_for(results: &[RuleResult]) -> Verdict {
        if results.iter().all(|r| r.result == ResultKind::Pass) {
            Verdict::Approved
        } else {
            Verdict::Rejected
        }
    }

    /// Check the invariants: results present, verdict implied by them, the action class matching
    /// the action, and no rule of the other class (a reducing evaluation never holds an
    /// entry-only rule).
    pub fn validate(&self) -> Result<(), EvaluationError> {
        if self.results.is_empty() {
            return Err(EvaluationError::NoResults);
        }
        if self.verdict != Self::verdict_for(&self.results) {
            return Err(EvaluationError::VerdictMismatch {
                verdict: self.verdict,
            });
        }
        if self.action_class != self.action.class() {
            return Err(EvaluationError::ClassMismatch);
        }
        if let Some(result) = self
            .results
            .iter()
            .find(|r| r.rule.class() != self.action_class)
        {
            return Err(EvaluationError::WrongClassRule {
                rule: result.rule,
                class: self.action_class,
            });
        }
        Ok(())
    }
}

/// Evaluate one action: run every applicable rule in the fixed order, with no short-circuit, so
/// every failing rule is listed. The verdict is approved if and only if every result passes.
/// Equal inputs give byte-identical output.
pub fn evaluate(input: &EvaluationInput) -> PolicyEvaluation {
    evaluate_indexed(input, 0)
}

/// [`evaluate`] with an explicit evaluation index: the evaluation id is `<cycle_id>:<index>`. The
/// first pass of a cycle is index 0; a re-check on approval takes the next free index of the
/// request's own cycle (feature 009, research R3). The phase is the one in `input`.
pub fn evaluate_indexed(input: &EvaluationInput, index: u32) -> PolicyEvaluation {
    let class = input.action.class();
    let input = &with_exit_quantity(input);
    let applicable: &[RuleId] = match class {
        ActionClass::Entry => rules::entry_rules(),
        ActionClass::Reducing => rules::reducing_rules_for(&input.action.action_type),
    };
    let results: Vec<RuleResult> = applicable
        .iter()
        .filter_map(|rule| rules::check(*rule, input))
        .collect();
    PolicyEvaluation {
        evaluation_id: format!("{}:{index}", input.cycle_id),
        cycle_id: input.cycle_id,
        phase: input.phase,
        action: input.action.clone(),
        action_digest: approval::action_digest(&input.action),
        action_class: class,
        verdict: PolicyEvaluation::verdict_for(&results),
        results,
        limits: input.limits.limits_map(),
        note: (class == ActionClass::Reducing).then(|| REDUCING_NOTE.to_owned()),
        evaluated_at: input.evaluated_at,
    }
}

/// `PolicyEvaluation.note` of an evaluation of an action that only reduces exposure.
pub const REDUCING_NOTE: &str = "entry-only conditions do not apply";

/// A full exit that names no quantity sells the whole holding: the quantity in force is the held
/// one, so the evaluation records it and the action digest covers it. Any other input is unchanged.
fn with_exit_quantity(input: &EvaluationInput) -> EvaluationInput {
    let mut input = input.clone();
    if matches!(
        input.action.action_type,
        input::ActionType::FullExit | input::ActionType::ManualClose | input::ActionType::KillSell
    ) && input.action.quantity.is_none()
        && let Some(position) = &input.risk.position
    {
        input.action.quantity = Some(position.quantity);
    }
    input
}

#[cfg(test)]
mod tests {
    use super::*;
    use input::ActionType;
    use time::macros::datetime;

    fn result(rule: RuleId, kind: ResultKind) -> RuleResult {
        RuleResult {
            rule,
            result: kind,
            measured: BTreeMap::new(),
            limit: String::new(),
            unavailable: None,
            note: None,
            explanation: String::new(),
        }
    }

    fn evaluation(
        class: ActionClass,
        action_type: ActionType,
        results: Vec<RuleResult>,
    ) -> PolicyEvaluation {
        let verdict = PolicyEvaluation::verdict_for(&results);
        PolicyEvaluation {
            evaluation_id: "c:0".to_owned(),
            cycle_id: Uuid::nil(),
            phase: Phase::Initial,
            action: Action {
                action_type,
                method: None,
                reference_price: None,
                stop_price: None,
                target_price: None,
                tolerance: None,
                quantity: None,
                proposal_figures: None,
            },
            action_digest: String::new(),
            action_class: class,
            verdict,
            results,
            limits: BTreeMap::new(),
            note: None,
            evaluated_at: datetime!(2026-06-01 12:00:00 UTC),
        }
    }

    #[test]
    fn verdict_is_approved_only_when_every_result_passes() {
        let all_pass = vec![
            result(RuleId::StopPresent, ResultKind::Pass),
            result(RuleId::Spread, ResultKind::Pass),
        ];
        assert_eq!(PolicyEvaluation::verdict_for(&all_pass), Verdict::Approved);
        let one_fail = vec![
            result(RuleId::StopPresent, ResultKind::Pass),
            result(RuleId::Spread, ResultKind::Fail),
        ];
        assert_eq!(PolicyEvaluation::verdict_for(&one_fail), Verdict::Rejected);
    }

    #[test]
    fn validate_accepts_a_consistent_entry_evaluation() {
        let e = evaluation(
            ActionClass::Entry,
            ActionType::Entry,
            vec![result(RuleId::StopPresent, ResultKind::Pass)],
        );
        assert_eq!(e.validate(), Ok(()));
    }

    #[test]
    fn validate_rejects_empty_results_a_wrong_verdict_and_a_wrong_class_rule() {
        let empty = evaluation(ActionClass::Entry, ActionType::Entry, vec![]);
        assert_eq!(empty.validate(), Err(EvaluationError::NoResults));

        let mut wrong = evaluation(
            ActionClass::Entry,
            ActionType::Entry,
            vec![result(RuleId::Spread, ResultKind::Fail)],
        );
        wrong.verdict = Verdict::Approved;
        assert!(matches!(
            wrong.validate(),
            Err(EvaluationError::VerdictMismatch { .. })
        ));

        let reducing_with_entry_rule = evaluation(
            ActionClass::Reducing,
            ActionType::FullExit,
            vec![result(RuleId::Spread, ResultKind::Pass)],
        );
        assert!(matches!(
            reducing_with_entry_rule.validate(),
            Err(EvaluationError::WrongClassRule { .. })
        ));

        let class_mismatch = evaluation(
            ActionClass::Reducing,
            ActionType::Entry,
            vec![result(RuleId::ExitMinValue, ResultKind::Pass)],
        );
        assert_eq!(
            class_mismatch.validate(),
            Err(EvaluationError::ClassMismatch)
        );
    }

    #[test]
    fn serialization_is_byte_identical_and_round_trips() {
        let e = evaluation(
            ActionClass::Entry,
            ActionType::Entry,
            vec![result(RuleId::StopPresent, ResultKind::Pass)],
        );
        let first = serde_json::to_string(&e).unwrap();
        assert_eq!(first, serde_json::to_string(&e.clone()).unwrap());
        let back: PolicyEvaluation = serde_json::from_str(&first).unwrap();
        assert_eq!(back, e);
    }
}

/// Engine-level tests: every rule runs, the verdict follows the results, the output is repeatable.
#[cfg(test)]
mod engine_tests {
    use super::*;
    use crate::domain::interval::Interval;
    use input::{
        ActionType, ExchangeRules, HealthInputs, OrderMethod, PolicyLimits, ProposalFigures,
    };
    use risk_state::InstanceRiskState;
    use rust_decimal::Decimal;
    use time::macros::datetime;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// An entry inside the rules checked so far: stop 98 on an entry of 100 with ATR14 1. Risk per
    /// trade is the lowest allowed, 0.1 %, so even the tight 99.7 stop sizes to a position inside
    /// the value cap and only the stop band is in question.
    pub(super) fn input_with(stop: &str, atr14: Option<&str>) -> EvaluationInput {
        let limits = PolicyLimits {
            risk_per_trade: dec("0.1"),
            position_value_cap: dec("100"),
            min_reward_to_risk: dec("1.5"),
            liquidity_fraction: dec("1"),
            entries_per_day: 3,
            instance_daily_loss: dec("3"),
            instance_drawdown: dec("10"),
            spread_limit: dec("0.2"),
        };
        let rules = ExchangeRules {
            min_quantity: dec("0.001"),
            quantity_increment: dec("0.001"),
            min_order_value: dec("10"),
            taker_fee: dec("0.001"),
        };
        let now = datetime!(2026-06-01 12:00:00 UTC);
        let mut action = Action {
            action_type: ActionType::Entry,
            method: Some(OrderMethod::Limit),
            reference_price: Some(dec("100")),
            stop_price: Some(dec(stop)),
            target_price: Some(dec("110")),
            tolerance: Some(dec("0.003")),
            quantity: Some(dec("1")),
            proposal_figures: None,
        };
        let figures = figures::recompute(&action, &limits, &rules, Some(dec("1000"))).unwrap();
        action.quantity = Some(figures.quantity);
        action.proposal_figures = Some(ProposalFigures {
            per_unit_risk: figures.per_unit_risk,
            max_loss: figures.max_loss,
            order_value: figures.order_value,
            reward_to_risk: figures.reward_to_risk,
            quantity: figures.quantity,
        });
        EvaluationInput {
            cycle_id: Uuid::from_u128(7),
            phase: Phase::Initial,
            evaluated_at: now,
            action,
            limits,
            rules,
            health: HealthInputs {
                best_bid: Some(dec("99.99")),
                best_ask: Some(dec("100.01")),
                spread: Some(dec("0.0002")),
                book_age: Some(std::time::Duration::from_secs(1)),
                candle_missed: Some(false),
                clock_offset_ms: Some(10),
                pair_trading: Some(true),
                atr14: atr14.map(dec),
                latest_true_range: Some(dec("1")),
                atr14_prior: Some(dec("1")),
                avg_traded_value_20: Some(dec("1000000")),
                records_writable: Some(true),
            },
            risk: InstanceRiskState::fresh(Some(dec("1000")), now),
            interval: Interval::H1,
        }
    }

    #[test]
    fn an_entry_inside_every_checked_rule_is_approved_with_each_rule_listed() {
        let evaluation = evaluate(&input_with("98", Some("1")));
        assert_eq!(evaluation.verdict, Verdict::Approved);
        let ids: Vec<RuleId> = evaluation.results.iter().map(|r| r.rule).collect();
        assert_eq!(
            ids,
            [
                RuleId::ActionTypeKnown,
                RuleId::NoActiveHalt,
                RuleId::StopPresent,
                RuleId::FiguresConsistent,
                RuleId::RiskPerTrade,
                RuleId::PositionValue,
                RuleId::RewardToRisk,
                RuleId::FeeViability,
                RuleId::Liquidity,
                RuleId::StopDistance,
                RuleId::OnePosition,
                RuleId::EntriesPerDay,
                RuleId::ExitGap,
                RuleId::LossCooldown,
                RuleId::MarketEntrySlippage,
                RuleId::DataFresh,
                RuleId::Spread,
                RuleId::ClockOffset,
                RuleId::AiHealthy,
                RuleId::Volatility,
                RuleId::PriceMove,
                RuleId::PairTrading,
                RuleId::RecordsWritable
            ]
        );
        assert_eq!(
            evaluation.evaluation_id,
            format!("{}:0", Uuid::from_u128(7))
        );
        assert_eq!(evaluation.validate(), Ok(()));
    }

    #[test]
    fn a_stop_at_point_three_atr_is_rejected_by_stop_distance_alone() {
        let evaluation = evaluate(&input_with("99.7", Some("1")));
        assert_eq!(evaluation.verdict, Verdict::Rejected);
        let failed: Vec<RuleId> = evaluation
            .results
            .iter()
            .filter(|r| r.result == ResultKind::Fail)
            .map(|r| r.rule)
            .collect();
        assert_eq!(failed, [RuleId::StopDistance]);
    }

    #[test]
    fn two_simultaneous_failures_are_both_listed() {
        let mut input = input_with("99.7", None);
        input.action.proposal_figures.as_mut().unwrap().max_loss += dec("1");
        let evaluation = evaluate(&input);
        let failed: Vec<RuleId> = evaluation
            .results
            .iter()
            .filter(|r| r.result == ResultKind::Fail)
            .map(|r| r.rule)
            .collect();
        assert_eq!(failed, [RuleId::FiguresConsistent, RuleId::StopDistance]);
        assert_eq!(evaluation.verdict, Verdict::Rejected);
    }

    #[test]
    fn evaluating_twice_is_byte_identical() {
        let input = input_with("99.7", Some("1"));
        let first = serde_json::to_string(&evaluate(&input)).unwrap();
        let second = serde_json::to_string(&evaluate(&input.clone())).unwrap();
        assert_eq!(first, second);
        assert!(
            first.contains("\"limits\":{\"entries_per_day\":\"3\""),
            "{first}"
        );
    }

    #[test]
    fn the_evaluation_copies_the_injected_time_and_the_limits_in_force() {
        let input = input_with("98", Some("1"));
        let evaluation = evaluate(&input);
        assert_eq!(evaluation.evaluated_at, input.evaluated_at);
        assert_eq!(evaluation.limits, input.limits.limits_map());
        assert_eq!(
            evaluation.action_digest,
            approval::action_digest(&input.action)
        );
    }
}

/// Property tests of the engine's contract: the verdict, the order and repeatability.
#[cfg(test)]
mod proptests {
    use super::engine_tests::input_with;
    use super::*;
    use proptest::prelude::*;
    use rust_decimal::Decimal;

    /// A reducing action on a held position of 2 units with its stop at 98 and a bid of 99.99,
    /// every other reading unavailable or unhealthy and a halt active.
    fn reducing_input(
        kind: input::ActionType,
        quantity_thousandths: u32,
        stop_cents: u32,
        unhealthy: bool,
    ) -> EvaluationInput {
        use risk_state::{Halt, HaltRule, OpenPosition, ResumeCondition};
        let mut input = input_with("98", Some("1"));
        input.action.action_type = kind;
        input.action.proposal_figures = None;
        input.action.quantity = Some(Decimal::new(i64::from(quantity_thousandths), 3));
        input.action.stop_price = Some(Decimal::new(i64::from(stop_cents), 2));
        input.risk.position = Some(OpenPosition {
            quantity: Decimal::from(2),
            cost_basis: Decimal::from(200),
            stop_price: Decimal::from(98),
            ..OpenPosition::default()
        });
        input.health = input::HealthInputs {
            best_bid: Some(Decimal::new(9999, 2)),
            spread: unhealthy.then(|| Decimal::from(1)),
            book_age: unhealthy.then(|| std::time::Duration::from_secs(3600)),
            candle_missed: unhealthy.then_some(true),
            clock_offset_ms: unhealthy.then_some(90_000),
            pair_trading: unhealthy.then_some(false),
            records_writable: unhealthy.then_some(false),
            ..input::HealthInputs::default()
        };
        input.risk.active_halts.push(Halt {
            rule: HaltRule::InstanceDrawdown,
            measured: "12".to_owned(),
            limit: "10".to_owned(),
            since: input.evaluated_at,
            resume: ResumeCondition::Operator,
        });
        input
    }

    fn reducing_kind() -> impl Strategy<Value = input::ActionType> {
        prop_oneof![
            Just(input::ActionType::PartialExit),
            Just(input::ActionType::FullExit),
            Just(input::ActionType::StopAdjust),
        ]
    }

    proptest! {
        #[test]
        fn reducing_actions_never_hold_or_fail_an_entry_only_rule(
            kind in reducing_kind(),
            quantity in 0u32..4000,
            stop_cents in 9000u32..10_100,
            unhealthy in any::<bool>(),
        ) {
            let evaluation = evaluate(&reducing_input(kind, quantity, stop_cents, unhealthy));
            prop_assert_eq!(evaluation.action_class, input::ActionClass::Reducing);
            prop_assert!(!evaluation.results.is_empty());
            prop_assert!(evaluation.results.iter().all(|r| rules::reducing_rules().contains(&r.rule)));
            prop_assert!(evaluation.validate().is_ok());
        }

        #[test]
        fn a_reducing_action_is_approved_whenever_the_exchange_order_rules_pass(
            kind in reducing_kind(),
            quantity in 0u32..4000,
            stop_cents in 9000u32..10_100,
            unhealthy in any::<bool>(),
        ) {
            let input = reducing_input(kind.clone(), quantity, stop_cents, unhealthy);
            let evaluation = evaluate(&input);
            // An active halt changes no result of a reducing action.
            let mut bare = input.clone();
            bare.risk.active_halts.clear();
            prop_assert_eq!(&evaluation.results, &evaluate(&bare).results);
            // Approved exactly when every rule that applies passes; no health rule is among them.
            let exchange_rules_pass = evaluation.results.iter().all(|r| r.result == ResultKind::Pass);
            prop_assert_eq!(evaluation.verdict == Verdict::Approved, exchange_rules_pass);
            // Within the held quantity, on the increment, above the minimums: always approved.
            if kind != input::ActionType::StopAdjust && (1000..=2000).contains(&quantity) {
                prop_assert_eq!(evaluation.verdict, Verdict::Approved);
            }
            if kind == input::ActionType::StopAdjust && (9800..9999).contains(&stop_cents) {
                prop_assert_eq!(evaluation.verdict, Verdict::Approved);
            }
        }
    }

    proptest! {
        #[test]
        fn verdict_is_approved_iff_every_result_passes(
            stop_cents in 5000u32..9999,
            atr_tenths in proptest::option::of(1u32..50),
        ) {
            let stop = format!("{}.{:02}", stop_cents / 100, stop_cents % 100);
            let atr = atr_tenths.map(|t| format!("{}.{}", t / 10, t % 10));
            let input = input_with(&stop, atr.as_deref());
            let evaluation = evaluate(&input);
            let all_pass = evaluation.results.iter().all(|r| r.result == ResultKind::Pass);
            prop_assert_eq!(evaluation.verdict == Verdict::Approved, all_pass);
            prop_assert!(evaluation.validate().is_ok());
        }

        #[test]
        fn results_follow_the_fixed_rule_order_and_repeat_byte_for_byte(
            stop_cents in 5000u32..9999,
            atr_tenths in proptest::option::of(1u32..50),
        ) {
            let stop = format!("{}.{:02}", stop_cents / 100, stop_cents % 100);
            let atr = atr_tenths.map(|t| format!("{}.{}", t / 10, t % 10));
            let input = input_with(&stop, atr.as_deref());
            let first = evaluate(&input);
            let ids: Vec<RuleId> = first.results.iter().map(|r| r.rule).collect();
            let mut sorted = ids.clone();
            sorted.sort();
            prop_assert_eq!(&ids, &sorted);
            prop_assert!(ids.iter().all(|r| rules::entry_rules().contains(r)));
            let again = evaluate(&input);
            prop_assert_eq!(
                serde_json::to_string(&first).unwrap(),
                serde_json::to_string(&again).unwrap()
            );
        }
    }
}
