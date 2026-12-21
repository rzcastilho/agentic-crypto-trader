//! Performance goals of the Policy Engine (plan, Performance Goals): one `evaluate` over the full
//! rule set under 1 ms, and `actrader risk` under 1 s. The best of several runs is compared so a
//! busy machine does not fail a test about the code's own cost.

mod common;

use std::time::{Duration, Instant};

use actrader::audit::risk_state_file;
use actrader::policy::risk_state::{Halt, HaltRule, InstanceRiskState, ResumeCondition};
use actrader::policy::{Verdict, evaluate};
use common::policy::{PolicyInput, T0};
use common::trail::{prepared_instance, records_path};
use rust_decimal::Decimal;

fn best_of(runs: usize, mut work: impl FnMut()) -> Duration {
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            work();
            started.elapsed()
        })
        .min()
        .expect("at least one run")
}

#[test]
fn one_evaluation_over_every_entry_rule_takes_under_a_millisecond() {
    // The 23 entry rules are the largest set the engine runs; the 100-candle history is reduced
    // to the figures in `HealthInputs` before the engine sees it, so the input is the same size.
    let input = PolicyInput::new().build();
    assert_eq!(evaluate(&input).verdict, Verdict::Approved);
    let best = best_of(200, || {
        std::hint::black_box(evaluate(std::hint::black_box(&input)));
    });
    assert!(
        best < Duration::from_millis(1),
        "an evaluation took {best:?}; the goal is under 1 ms"
    );
}

#[test]
fn the_risk_command_answers_in_under_a_second() {
    let (home, id) = prepared_instance(50);
    let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), T0);
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.1".to_owned(),
        limit: "3".to_owned(),
        since: T0,
        resume: ResumeCondition::DailyReset,
    });
    risk_state_file::write(&records_path(&home, &id), &state).unwrap();
    let best = best_of(3, || {
        let out = home
            .command()
            .args(["risk", &id])
            .output()
            .expect("run actrader");
        assert_eq!(out.status.code(), Some(0));
    });
    assert!(
        best < Duration::from_secs(1),
        "`actrader risk` took {best:?}; the goal is under 1 s"
    );
}
