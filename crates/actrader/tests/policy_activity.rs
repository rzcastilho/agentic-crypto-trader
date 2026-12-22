//! Rule tests for the activity checks: `no-active-halt`, `one-position`, `entries-per-day`,
//! `exit-gap` and `loss-cooldown` (feature 005, FR-037, US3).

mod common;

use actrader::policy::risk_state::{Halt, HaltRule, OpenPosition, ResumeCondition};
use actrader::policy::rules::{RuleId, check};
use actrader::policy::{ResultKind, RuleResult};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use time::Duration;

fn run(rule: RuleId, input: &PolicyInput) -> RuleResult {
    check(rule, &input.build()).expect("the rule is implemented")
}

fn halt(rule: HaltRule, resume: ResumeCondition) -> Halt {
    Halt {
        rule,
        measured: "3.1".to_owned(),
        limit: "3".to_owned(),
        since: T0,
        resume,
    }
}

#[test]
fn an_entry_passes_with_no_halt_and_fails_with_any_halt() {
    let clear = run(RuleId::NoActiveHalt, &PolicyInput::new());
    assert_eq!(clear.result, ResultKind::Pass);
    for (rule, resume) in [
        (HaltRule::InstanceDailyLoss, ResumeCondition::DailyReset),
        (HaltRule::InstanceDrawdown, ResumeCondition::Operator),
    ] {
        let halted = run(
            RuleId::NoActiveHalt,
            &PolicyInput::new().risk(|r| r.active_halts.push(halt(rule, resume))),
        );
        assert_eq!(halted.result, ResultKind::Fail);
        assert_eq!(halted.measured["active_halts"], "1");
        assert!(halted.explanation.contains("no-active-halt"));
    }
}

#[test]
fn one_position_fails_for_an_open_position_and_for_a_pending_entry() {
    assert_eq!(
        run(RuleId::OnePosition, &PolicyInput::new()).result,
        ResultKind::Pass
    );
    let open = run(
        RuleId::OnePosition,
        &PolicyInput::new().risk(|r| {
            r.position = Some(OpenPosition {
                quantity: Decimal::ONE,
                cost_basis: Decimal::from(100),
                stop_price: Decimal::from(95),
                ..OpenPosition::default()
            });
        }),
    );
    assert_eq!(open.result, ResultKind::Fail);
    assert_eq!(open.measured["open_position"], "true");
    let pending = run(
        RuleId::OnePosition,
        &PolicyInput::new().risk(|r| r.pending_entry = true),
    );
    assert_eq!(pending.result, ResultKind::Fail);
    assert_eq!(pending.measured["pending_entry"], "true");
}

#[test]
fn the_fifth_entry_of_the_day_is_rejected_at_the_default_limit() {
    let fourth = run(
        RuleId::EntriesPerDay,
        &PolicyInput::new()
            .limits(|l| l.entries_per_day = 4)
            .risk(|r| r.entries_today = 3),
    );
    assert_eq!(fourth.result, ResultKind::Pass);
    let fifth = run(
        RuleId::EntriesPerDay,
        &PolicyInput::new()
            .limits(|l| l.entries_per_day = 4)
            .risk(|r| r.entries_today = 4),
    );
    assert_eq!(fifth.result, ResultKind::Fail);
    assert_eq!(fifth.measured["entries_today"], "4");
    assert_eq!(fifth.measured["limit"], "4");
}

#[test]
fn the_entries_limit_follows_the_configured_value() {
    for (limit, today, expected) in [
        (1, 0, ResultKind::Pass),
        (1, 1, ResultKind::Fail),
        (10, 9, ResultKind::Pass),
        (10, 10, ResultKind::Fail),
        (0, 0, ResultKind::Fail),
    ] {
        let input = PolicyInput::new()
            .limits(|l| l.entries_per_day = limit)
            .risk(|r| r.entries_today = today);
        assert_eq!(
            run(RuleId::EntriesPerDay, &input).result,
            expected,
            "limit {limit}, today {today}"
        );
    }
}

#[test]
fn the_exit_gap_is_one_interval_and_exactly_one_passes() {
    // The builder's interval is one hour.
    let at = |ago: Duration| {
        let last = T0 - ago;
        run(
            RuleId::ExitGap,
            &PolicyInput::new().risk(|r| r.last_exit_fill_at = Some(last)),
        )
    };
    assert_eq!(at(Duration::hours(1)).result, ResultKind::Pass);
    assert_eq!(at(Duration::hours(3)).result, ResultKind::Pass);
    let too_soon = at(Duration::minutes(59));
    assert_eq!(too_soon.result, ResultKind::Fail);
    assert!(too_soon.measured.contains_key("earliest_entry"));
    // No exit yet: nothing to wait for.
    assert_eq!(
        run(RuleId::ExitGap, &PolicyInput::new()).result,
        ResultKind::Pass
    );
}

#[test]
fn the_cooldown_states_the_earliest_allowed_time_and_ends_exactly_at_it() {
    let until = T0 + Duration::hours(5);
    let at = |now_offset: Duration| {
        let mut input = PolicyInput::new()
            .risk(|r| {
                r.consecutive_losses = 3;
                r.cooldown_until = Some(until);
            })
            .build();
        input.evaluated_at = until + now_offset;
        check(RuleId::LossCooldown, &input).unwrap()
    };
    let during = at(Duration::seconds(-1));
    assert_eq!(during.result, ResultKind::Fail);
    assert_eq!(during.measured["earliest_entry"], "2026-06-01T17:00:00Z");
    assert!(during.explanation.contains("2026-06-01T17:00:00Z"));
    assert_eq!(
        at(Duration::ZERO).result,
        ResultKind::Pass,
        "now == cooldown_until passes"
    );
    assert_eq!(at(Duration::hours(1)).result, ResultKind::Pass);
    // No cooldown set: nothing to wait for.
    assert_eq!(
        run(RuleId::LossCooldown, &PolicyInput::new()).result,
        ResultKind::Pass
    );
}

#[test]
fn a_reducing_action_never_meets_the_activity_rules() {
    use actrader::policy::input::{ActionClass, ActionType};
    let input = PolicyInput::new()
        .action_type(ActionType::FullExit)
        .risk(|r| {
            r.active_halts
                .push(halt(HaltRule::InstanceDrawdown, ResumeCondition::Operator))
        })
        .build();
    assert_eq!(input.action.class(), ActionClass::Reducing);
    let evaluation = actrader::policy::evaluate(&input);
    assert!(evaluation.results.iter().all(|r| !matches!(
        r.rule,
        RuleId::NoActiveHalt
            | RuleId::OnePosition
            | RuleId::EntriesPerDay
            | RuleId::ExitGap
            | RuleId::LossCooldown
    )));
}
