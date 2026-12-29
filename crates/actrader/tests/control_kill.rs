//! The kill switch (feature 010, user story 1): keep-positions and flatten end states, a partly
//! filled entry, a repeated kill, a dismissed dialog, and no entry after the acknowledgement.
//! Hermetic: manual clock, paused tokio time, `FakeExchange`, paper venue.
mod common;

use std::time::Duration;

use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use actrader::execution::executor::RefuseReason;
use actrader::execution::task::ExecutionReport;
use common::control::{DeskRig, open_partial_fill, open_position, place_resting_entry};
use common::execution::{ExecRig, entry_action};

fn kill(choice: KillChoice) -> ControlAction {
    ControlAction::Kill { choice }
}

fn count(rig: &DeskRig, kind: &str) -> usize {
    rig.trail_entries()
        .iter()
        .filter(|(k, _)| k == kind)
        .count()
}

#[tokio::test(start_paused = true)]
async fn kill_keeping_positions_cancels_the_entry_and_leaves_stop_and_target_at_full_quantity() {
    let rig = ExecRig::start();
    open_partial_fill(&rig).await;
    let rig = DeskRig::start(rig, 0);
    let held = rig.rig.handle.snapshot().await;
    assert!(held.pending_entry, "the rest of the entry still rests");
    let quantity = held.position.as_ref().expect("a partial position").quantity;

    let answer = rig
        .submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Killed);
    let after = rig.rig.handle.snapshot().await;
    assert!(!after.pending_entry, "the pending entry is cancelled");
    assert_eq!(after.position.expect("kept").quantity, quantity);
    assert_eq!(rig.order_requests("exit"), 0, "nothing is sold");
    let (_, action) = rig
        .trail_entries()
        .into_iter()
        .find(|(k, _)| k == "operator_action")
        .expect("the kill is recorded");
    assert_eq!(action["outcome"], "done");
    assert_eq!(action["evaluation"]["phase"], "kill_switch");
    assert_eq!(action["after"]["state"], "Killed");
}

#[tokio::test(start_paused = true)]
async fn a_pending_entry_without_a_position_is_cancelled_by_the_kill() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, 0);

    let answer = rig
        .submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let after = rig.rig.handle.snapshot().await;
    assert!(!after.pending_entry);
    assert!(after.position.is_none());
}

#[tokio::test(start_paused = true)]
async fn kill_with_flatten_sells_the_position_and_ends_killed_and_flat() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);

    let answer = rig.submit(rig.request(kill(KillChoice::Flatten))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Killed);
    assert!(rig.rig.handle.snapshot().await.position.is_none());
    assert_eq!(rig.order_requests("exit"), 1, "one market sale");
    let (_, action) = rig
        .trail_entries()
        .into_iter()
        .find(|(k, _)| k == "operator_action")
        .expect("the kill is recorded");
    assert_eq!(action["kill"]["choice"], "flatten");
    assert_eq!(action["evaluation"]["phase"], "kill_switch");
}

#[tokio::test(start_paused = true)]
async fn a_second_kill_is_no_change_and_places_no_order() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    let orders = rig.rig.execution_entries().len();

    let again = rig.submit(rig.request(kill(KillChoice::Flatten))).await;

    assert_eq!(again.outcome, Outcome::NoChange, "{again:?}");
    assert_eq!(rig.rig.execution_entries().len(), orders, "no order");
    assert_eq!(count(&rig, "operator_action"), 2, "the repeat is recorded");
    assert!(rig.rig.handle.snapshot().await.position.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_dismissed_dialog_records_nothing() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    let mut request = rig.request(kill(KillChoice::Flatten));
    request.confirmed = false;

    let answer = rig.submit(request).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(count(&rig, "operator_action"), 0, "nothing on the trail");
    assert_eq!(rig.env.transitions.lock().unwrap().len(), 0);
    assert!(rig.rig.handle.snapshot().await.position.is_some());
}

#[tokio::test(start_paused = true)]
async fn no_entry_is_placed_after_the_kill_is_acknowledged() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    let requests = rig.order_requests("entry");

    let report = rig.rig.handle.execute(entry_action()).await;

    assert_eq!(report, ExecutionReport::Refused(RefuseReason::Killed));
    assert_eq!(rig.order_requests("entry"), requests, "no order request");
}

#[tokio::test(start_paused = true)]
async fn the_kill_cancels_within_two_seconds_without_waiting_for_a_candle() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, 0);
    let started = tokio::time::Instant::now();

    let answer = rig.submit(rig.request(kill(KillChoice::Flatten))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert!(started.elapsed() < Duration::from_secs(2), "SC-003");
    assert!(!rig.rig.handle.snapshot().await.pending_entry);
}

#[tokio::test(start_paused = true)]
async fn the_kill_is_decided_by_the_exit_path_whatever_the_autonomy_threshold() {
    // The test env evaluates with the default input; the exit path passes the kill phases under
    // halt, threshold 0 and exhausted limits (policy_operator_actions.rs holds those inputs).
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);

    let answer = rig.submit(rig.request(kill(KillChoice::Flatten))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let evaluation = rig
        .trail_entries()
        .into_iter()
        .find(|(k, _)| k == "operator_action")
        .map(|(_, e)| e["evaluation"].clone())
        .expect("recorded");
    assert_eq!(evaluation["verdict"], "approved");
}

#[tokio::test(start_paused = true)]
async fn a_kill_cancels_the_pending_approval_request_and_takes_no_approval_after() {
    use actrader::approval::decision::{OperatorAction, OperatorDecision};
    use actrader::approval::desk::{DeskError, DeskReply};
    use actrader::approval::threshold::AutonomyThreshold;
    use common::gated::{GatedRig, dec, entry_of_quantity};

    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");

    assert_eq!(rig.desk.cancel_for_kill().await, Ok(DeskReply::Done));

    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let status = rig
        .bodies("approval")
        .into_iter()
        .find(|e| e["event"] == "status")
        .expect("the cancellation is recorded");
    assert_eq!(status["status"], "cancelled");
    assert_eq!(status["reason"], "kill_switch");
    let late = rig
        .desk
        .decide(
            pending.request_id,
            OperatorAction {
                decision: OperatorDecision::Approve,
                session: "1f2e3d4c5b6a7988".to_owned(),
                received_at: rig.clock_now(),
            },
        )
        .await;
    assert!(late.is_err(), "no approval after the kill: {late:?}");
    // And nothing new is parked while killed.
    rig.script(entry_of_quantity("1"));
    rig.close(2).await;
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let _ = DeskError::Killed;
}

#[tokio::test(start_paused = true)]
async fn a_killed_instance_still_records_the_fill_of_its_stop() {
    use actrader::market::MarketTick;
    use common::execution::forming_candle;
    use common::policy::T0;

    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    assert!(rig.rig.handle.snapshot().await.position.is_some());

    // The market falls through the stop at 98: the monitor still fills it and records it.
    rig.rig
        .feed([MarketTick::Forming(forming_candle(
            T0,
            ["100.4", "100.5", "97", "97.5"],
            "500",
        ))])
        .await;
    rig.rig.settle().await;

    assert!(
        rig.rig.handle.snapshot().await.position.is_none(),
        "the stop filled while killed"
    );
    assert!(
        rig.rig.events().iter().any(|e| e == "position_closed"),
        "{:?}",
        rig.rig.events()
    );
    assert_eq!(rig.order_requests("entry"), 1, "no entry was placed");
}

#[tokio::test(start_paused = true)]
async fn a_cycle_running_at_the_kill_is_abandoned_with_the_kill_as_its_reason() {
    use actrader::agents::protocol::abandoned_by_kill;
    use actrader::audit::cycle::KillSignal;
    use actrader::audit::record::{AbandonReason, Outcome as CycleOutcome, Reason};

    let result = abandoned_by_kill();
    assert_eq!(result.outcome, CycleOutcome::Abandoned);
    let reason = result.reason.expect("a reason");
    assert_eq!(reason.reason, Reason::Abandoned(AbandonReason::Kill));
    assert_eq!(reason.detail, "abandoned by kill");

    // The signal the runner races its cycle against resolves the moment the kill is set, and at
    // once when it was set before.
    let signal = std::sync::Arc::new(KillSignal::default());
    let waiting = {
        let signal = signal.clone();
        tokio::spawn(async move { signal.killed().await })
    };
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    signal.set(true);
    waiting.await.expect("resolved");
    signal.killed().await;
    signal.set(false);
    assert!(!signal.is_killed());
}
