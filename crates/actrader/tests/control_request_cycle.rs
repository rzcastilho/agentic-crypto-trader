//! Request a cycle (feature 010, user story 4): recorded as an Operator Action, handed to the
//! cycle runner once, and refused while a cycle runs or when the state cannot use one. Hermetic.
mod common;

use std::sync::atomic::Ordering;

use actrader::control::desk::ControlEnv;
use actrader::control::request::{ControlAction, Outcome};
use actrader::domain::state::InstanceState;
use common::control::{DeskRig, open_position};
use common::execution::ExecRig;

#[tokio::test(start_paused = true)]
async fn a_running_instance_asks_the_runner_for_one_cycle_and_records_the_request() {
    let rig = DeskRig::start(ExecRig::start(), 0);

    let answer = rig.submit(rig.request(ControlAction::RequestCycle)).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(rig.env.cycle_requests.load(Ordering::SeqCst), 1);
    let (_, action) = rig
        .trail_entries()
        .into_iter()
        .find(|(k, _)| k == "operator_action")
        .expect("recorded");
    assert_eq!(action["action_type"], "request_cycle");
    assert_eq!(action["outcome"], "done");
}

#[tokio::test(start_paused = true)]
async fn a_cycle_that_runs_refuses_the_request_and_asks_for_nothing() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    rig.env.cycle_running.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(ControlAction::RequestCycle)).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert!(
        answer
            .reason
            .expect("reason")
            .what
            .contains("already running")
    );
    assert_eq!(rig.env.cycle_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn halted_with_a_position_is_allowed_and_halted_flat_is_refused() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.env.transition(InstanceState::Halted, "daily loss halt");

    let with_position = rig.submit(rig.request(ControlAction::RequestCycle)).await;
    assert_eq!(with_position.outcome, Outcome::Done, "{with_position:?}");

    let flat = DeskRig::start(ExecRig::start(), 0);
    flat.env
        .transition(InstanceState::Halted, "daily loss halt");
    let refused = flat.submit(flat.request(ControlAction::RequestCycle)).await;
    assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
    assert_eq!(flat.env.cycle_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_killed_instance_refuses_the_request() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    rig.env.transition(InstanceState::Killed, "killed");

    let answer = rig.submit(rig.request(ControlAction::RequestCycle)).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(rig.env.cycle_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn an_instance_without_a_cycle_runner_refuses_the_request() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    rig.env.no_cycle_runner.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(ControlAction::RequestCycle)).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert_eq!(reason.rule, "control-not-available");
    for text in [&reason.what, &reason.did, &reason.next] {
        assert!(!text.is_empty(), "{reason:?}");
    }
    // The request is written before the runner is asked (write-ahead), so the entry exists once;
    // the answer carries the refusal.
    let recorded = rig
        .trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .count();
    assert_eq!(recorded, 1);
}
