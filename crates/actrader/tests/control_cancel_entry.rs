//! Cancel pending entry (feature 010, user story 4): a resting entry order is cancelled; with none
//! resting the message points to Reject; a filled entry is refused; an order the Executor cannot
//! cancel is refused as not carried out. Hermetic.
mod common;

use actrader::control::request::{ControlAction, Outcome};
use common::control::{DeskRig, open_position, place_resting_entry};
use common::execution::ExecRig;

#[tokio::test(start_paused = true)]
async fn a_resting_entry_is_cancelled() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, 0);
    let order_id = *rig
        .rig
        .handle
        .snapshot()
        .await
        .entry_orders
        .first()
        .expect("a resting entry");
    rig.env.resting.lock().unwrap().push(order_id);

    let answer = rig
        .submit(rig.request(ControlAction::CancelEntry { order_id }))
        .await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let after = rig.rig.handle.snapshot().await;
    assert!(!after.pending_entry, "the entry no longer rests");
    let (_, action) = rig
        .trail_entries()
        .into_iter()
        .find(|(k, _)| k == "operator_action")
        .expect("recorded");
    assert_eq!(action["action_type"], "cancel_entry");
    assert_eq!(action["evaluation"]["phase"], "operator_action");
}

#[tokio::test(start_paused = true)]
async fn with_no_entry_resting_the_message_points_to_reject() {
    let rig = ExecRig::start();
    let rig = DeskRig::start(rig, 0);

    let answer = rig
        .submit(rig.request(ControlAction::CancelEntry {
            order_id: uuid::Uuid::now_v7(),
        }))
        .await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert!(answer.reason.expect("reason").what.contains("Reject"));
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_already_filled_is_refused_and_the_position_stays() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);

    let answer = rig
        .submit(rig.request(ControlAction::CancelEntry {
            order_id: uuid::Uuid::now_v7(),
        }))
        .await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert!(rig.rig.handle.snapshot().await.position.is_some());
}

#[tokio::test(start_paused = true)]
async fn an_order_the_executor_cannot_cancel_is_refused_as_not_carried_out() {
    // The Instance's view says an entry rests, but the Executor holds none (it filled or went
    // between the page and the desk): the control is refused, not recorded as done.
    let rig = DeskRig::start(ExecRig::start(), 0);
    let order_id = uuid::Uuid::now_v7();
    rig.env.resting.lock().unwrap().push(order_id);

    let answer = rig
        .submit(rig.request(ControlAction::CancelEntry { order_id }))
        .await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert_eq!(reason.rule, "control-not-carried-out");
    for text in [&reason.what, &reason.did, &reason.next] {
        assert!(!text.is_empty(), "{reason:?}");
    }
    // The Operator Action is written before the order command (the approval needs its receipt),
    // so it is on the trail once; the answer carries the refusal.
    let operator_actions = rig
        .trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .count();
    assert_eq!(operator_actions, 1, "recorded once");
}
