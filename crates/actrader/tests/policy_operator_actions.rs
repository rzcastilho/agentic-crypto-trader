//! Feature 010 (research R3): Operator and kill-switch actions go through the one Policy Engine
//! exit path. The phases `operator_action` and `kill_switch` exist; close, cancel, kill cancel,
//! kill sell and `restore_protection` are never blocked by a halt, a zero autonomy threshold or
//! exhausted activity limits (RP-6.5, RP-1.4); tighten stop keeps RP-3.4 and the 005 best-bid
//! rule; `restore_protection` refuses a quantity above the remaining position.

mod common;

use actrader::policy::input::{ActionClass, ActionType, EvaluationInput, Phase};
use actrader::policy::risk_state::{Halt, HaltRule, OpenPosition, ResumeCondition};
use actrader::policy::rules::RuleId;
use actrader::policy::{ResultKind, Verdict, evaluate};
use common::policy::{PolicyInput, T0, dec};

const NEW_ACTIONS: [ActionType; 6] = [
    ActionType::ManualClose,
    ActionType::CancelEntry,
    ActionType::TightenStop,
    ActionType::KillCancel,
    ActionType::KillSell,
    ActionType::RestoreProtection,
];

/// A position of 2 units with its stop at 98 and a healthy market (bid 99.99).
fn held() -> OpenPosition {
    OpenPosition {
        quantity: dec("2"),
        cost_basis: dec("200"),
        stop_price: dec("98"),
        ..OpenPosition::default()
    }
}

fn action(kind: ActionType, phase: Phase) -> EvaluationInput {
    let mut input = PolicyInput::new()
        .action_type(kind)
        .risk(|r| r.position = Some(held()))
        .build();
    input.phase = phase;
    input.action.method = None;
    input.action.reference_price = None;
    input.action.stop_price = None;
    input.action.target_price = None;
    input.action.tolerance = None;
    input.action.quantity = None;
    input.action.proposal_figures = None;
    input
}

fn tighten(new_stop: &str) -> EvaluationInput {
    let mut input = action(ActionType::TightenStop, Phase::OperatorAction);
    input.action.stop_price = Some(dec(new_stop));
    input
}

fn restore(quantity: &str) -> EvaluationInput {
    let mut input = action(ActionType::RestoreProtection, Phase::KillSwitch);
    input.action.stop_price = Some(dec("98"));
    input.action.target_price = Some(dec("104"));
    input.action.quantity = Some(dec(quantity));
    input
}

/// A halt, every health reading bad or missing, and every activity limit exhausted.
fn hostile(mut input: EvaluationInput) -> EvaluationInput {
    input.health = actrader::policy::input::HealthInputs {
        best_bid: input.health.best_bid,
        spread: Some(dec("0.5")),
        book_age: Some(std::time::Duration::from_secs(600)),
        candle_missed: Some(true),
        clock_offset_ms: Some(60_000),
        pair_trading: Some(false),
        records_writable: Some(false),
        ..Default::default()
    };
    input.limits.entries_per_day = 0;
    input.limits.risk_per_trade = dec("0");
    input.limits.instance_daily_loss = dec("0");
    input.limits.instance_drawdown = dec("0");
    input.risk.active_halts.push(Halt {
        rule: HaltRule::InstanceDrawdown,
        measured: "12".to_owned(),
        limit: "10".to_owned(),
        since: T0,
        resume: ResumeCondition::Operator,
    });
    input
}

#[test]
fn the_new_phases_and_actions_have_stable_names() {
    for (phase, name) in [
        (Phase::OperatorAction, "operator_action"),
        (Phase::KillSwitch, "kill_switch"),
    ] {
        assert_eq!(
            serde_json::to_string(&phase).unwrap(),
            format!("\"{name}\"")
        );
    }
    for (kind, name) in NEW_ACTIONS.iter().zip([
        "manual_close",
        "cancel_entry",
        "tighten_stop",
        "kill_cancel",
        "kill_sell",
        "restore_protection",
    ]) {
        assert_eq!(kind.as_str(), name);
        assert_eq!(ActionType::from(name.to_owned()), *kind);
        assert_eq!(kind.class(), ActionClass::Reducing, "{name} only reduces");
    }
    assert!(matches!(
        ActionType::from("kill_everything".to_owned()),
        ActionType::Unknown(_)
    ));
}

#[test]
fn every_new_action_is_approved_on_the_exit_path_in_a_healthy_state() {
    for (kind, phase) in [
        (ActionType::ManualClose, Phase::OperatorAction),
        (ActionType::CancelEntry, Phase::OperatorAction),
        (ActionType::KillCancel, Phase::KillSwitch),
        (ActionType::KillSell, Phase::KillSwitch),
    ] {
        let evaluation = evaluate(&action(kind.clone(), phase));
        assert_eq!(
            evaluation.verdict,
            Verdict::Approved,
            "{kind:?}: {evaluation:#?}"
        );
        assert_eq!(evaluation.phase, phase);
        assert_eq!(evaluation.validate(), Ok(()));
        assert!(
            evaluation
                .results
                .iter()
                .all(|r| r.rule.class() == ActionClass::Reducing),
            "{kind:?} runs no entry rule"
        );
    }
    assert_eq!(evaluate(&tighten("98.5")).verdict, Verdict::Approved);
    assert_eq!(evaluate(&restore("2")).verdict, Verdict::Approved);
}

#[test]
fn close_and_kill_sell_without_a_quantity_sell_the_held_quantity() {
    for kind in [ActionType::ManualClose, ActionType::KillSell] {
        let evaluation = evaluate(&action(kind, Phase::OperatorAction));
        assert_eq!(evaluation.action.quantity, Some(dec("2")));
        let ids: Vec<RuleId> = evaluation.results.iter().map(|r| r.rule).collect();
        assert_eq!(
            ids,
            [
                RuleId::ExitWithinHeld,
                RuleId::ExitMinQuantity,
                RuleId::ExitMinValue,
                RuleId::ExitQuantityIncrement
            ]
        );
    }
}

#[test]
fn exits_pass_under_halt_bad_data_and_exhausted_activity_limits() {
    for (kind, phase) in [
        (ActionType::ManualClose, Phase::OperatorAction),
        (ActionType::CancelEntry, Phase::OperatorAction),
        (ActionType::KillCancel, Phase::KillSwitch),
        (ActionType::KillSell, Phase::KillSwitch),
    ] {
        let evaluation = evaluate(&hostile(action(kind.clone(), phase)));
        assert_eq!(
            evaluation.verdict,
            Verdict::Approved,
            "{kind:?}: {evaluation:#?}"
        );
    }
    assert_eq!(
        evaluate(&hostile(tighten("98.5"))).verdict,
        Verdict::Approved
    );
    assert_eq!(evaluate(&hostile(restore("2"))).verdict, Verdict::Approved);
}

#[test]
fn a_reducing_evaluation_never_holds_an_entry_only_rule_or_the_halt_rule() {
    for input in [
        action(ActionType::ManualClose, Phase::OperatorAction),
        action(ActionType::CancelEntry, Phase::OperatorAction),
        tighten("98.5"),
        action(ActionType::KillCancel, Phase::KillSwitch),
        action(ActionType::KillSell, Phase::KillSwitch),
        restore("1"),
    ] {
        let evaluation = evaluate(&hostile(input));
        assert!(
            evaluation
                .results
                .iter()
                .all(|r| r.rule != RuleId::NoActiveHalt && r.rule != RuleId::EntriesPerDay),
            "{evaluation:#?}"
        );
        assert!(evaluation.note.is_some(), "reducing note present");
    }
}

#[test]
fn tighten_stop_keeps_the_direction_rule() {
    let loosen = evaluate(&tighten("97.99"));
    assert_eq!(loosen.verdict, Verdict::Rejected);
    let failed: Vec<_> = loosen
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].rule, RuleId::StopTightensOnly);
    assert_eq!(failed[0].measured["current_stop"], "98");
    assert_eq!(failed[0].measured["new_stop"], "97.99");
    assert_eq!(evaluate(&tighten("98.01")).verdict, Verdict::Approved);
}

#[test]
fn tighten_stop_keeps_the_best_bid_rule() {
    for stop in ["99.99", "100.5"] {
        let evaluation = evaluate(&tighten(stop));
        assert_eq!(evaluation.verdict, Verdict::Rejected, "{stop}");
        let failed: Vec<RuleId> = evaluation
            .results
            .iter()
            .filter(|r| r.result == ResultKind::Fail)
            .map(|r| r.rule)
            .collect();
        assert_eq!(failed, [RuleId::StopBelowBid]);
    }
    assert_eq!(evaluate(&tighten("99.98")).verdict, Verdict::Approved);
    // No best bid: an exit-path rule passes on missing data (RP-1.4).
    let mut no_bid = tighten("99.99");
    no_bid.health.best_bid = None;
    assert_eq!(evaluate(&no_bid).verdict, Verdict::Approved);
}

#[test]
fn restore_protection_passes_up_to_the_remaining_position_and_fails_above() {
    for quantity in ["2", "1.5", "0.001"] {
        assert_eq!(
            evaluate(&restore(quantity)).verdict,
            Verdict::Approved,
            "{quantity}"
        );
    }
    let above = evaluate(&restore("2.001"));
    assert_eq!(above.verdict, Verdict::Rejected);
    let failed: Vec<_> = above
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].rule, RuleId::ExitWithinHeld);
    assert_eq!(failed[0].measured["held"], "2");
    // Even in a hostile state the quantity cap still applies.
    assert_eq!(
        evaluate(&hostile(restore("2.001"))).verdict,
        Verdict::Rejected
    );
}

#[test]
fn restore_protection_after_a_partial_sale_is_bounded_by_what_remains() {
    let mut input = restore("1.2");
    input.risk.position.as_mut().unwrap().quantity = dec("1");
    assert_eq!(evaluate(&input).verdict, Verdict::Rejected);
    input.action.quantity = Some(dec("1"));
    assert_eq!(evaluate(&input).verdict, Verdict::Approved);
}

#[test]
fn the_action_digest_tells_the_new_actions_apart() {
    use actrader::policy::approval::action_digest;
    let digests: Vec<String> = [
        action(ActionType::ManualClose, Phase::OperatorAction),
        action(ActionType::KillSell, Phase::KillSwitch),
        action(ActionType::CancelEntry, Phase::OperatorAction),
        action(ActionType::KillCancel, Phase::KillSwitch),
        tighten("98.5"),
        restore("2"),
    ]
    .iter()
    .map(|i| action_digest(&evaluate(i).action))
    .collect();
    for (i, a) in digests.iter().enumerate() {
        for b in &digests[i + 1..] {
            assert_ne!(a, b);
        }
    }
}
