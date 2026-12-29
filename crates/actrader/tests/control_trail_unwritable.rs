//! Record-before-act (feature 010, FR-010, research R8, Constitution II): with a trail that cannot
//! be written, kill, close, cancel-entry and tighten-stop are each refused after exactly three
//! attempts, no order request reaches the exchange, and the resting stop and target stay in force
//! unchanged. An append that succeeds on the third attempt proceeds. Hermetic.
mod common;

use actrader::control::desk::{APPEND_ATTEMPTS, RULE_TRAIL_UNWRITABLE};
use actrader::control::request::{ControlAction, KillChoice, Outcome};
use common::control::{DeskRig, open_position, place_resting_entry};
use common::execution::{ExecRig, px};
use serde_json::Value;
use uuid::Uuid;

/// The orders on the trail: how many order requests exist, and how many of those are stops.
fn order_state(rig: &DeskRig) -> (usize, usize, usize) {
    let entries = rig.rig.execution_entries();
    let requests = |purpose: &str| {
        entries
            .iter()
            .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == purpose)
            .count()
    };
    (
        entries
            .iter()
            .filter(|e| e["event"] == "order_request")
            .count(),
        requests("protective_stop"),
        requests("profit_target"),
    )
}

async fn with_position(fail_first: u32) -> DeskRig {
    let rig = ExecRig::start();
    open_position(&rig).await;
    DeskRig::start(rig, fail_first)
}

fn resting_entry_id(rig: &DeskRig) -> Uuid {
    let entries = rig.rig.execution_entries();
    let order = entries
        .iter()
        .find(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .expect("an entry order");
    order["order"]["order_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn assert_refused_untouched(rig: &DeskRig, action: ControlAction) {
    let orders = order_state(rig);
    let stop = rig
        .rig
        .handle
        .snapshot()
        .await
        .position
        .map(|p| (p.stop_price, p.target_price));
    let operator_actions = |rig: &DeskRig| {
        rig.trail_entries()
            .iter()
            .filter(|(kind, _)| kind == "operator_action")
            .count()
    };
    let recorded = operator_actions(rig);
    let attempts_before = rig.trail.attempts();

    let answer = rig.submit(rig.request(action.clone())).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{action:?}: {answer:?}");
    assert_eq!(
        answer.reason.as_ref().map(|r| r.rule.as_str()),
        Some(RULE_TRAIL_UNWRITABLE),
        "{action:?}"
    );
    assert_eq!(
        rig.trail.attempts() - attempts_before,
        APPEND_ATTEMPTS,
        "{action:?}"
    );
    assert_eq!(APPEND_ATTEMPTS, 3);
    assert_eq!(
        order_state(rig),
        orders,
        "{action:?}: no order request reached the exchange"
    );
    let after = rig
        .rig
        .handle
        .snapshot()
        .await
        .position
        .map(|p| (p.stop_price, p.target_price));
    assert_eq!(
        after, stop,
        "{action:?}: the stop and target are as they were"
    );
    assert_eq!(operator_actions(rig), recorded, "nothing was recorded");
    assert_eq!(
        rig.env.unwritable.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the Instance is told once, after the last attempt"
    );
    rig.env
        .unwritable
        .store(0, std::sync::atomic::Ordering::SeqCst);
    rig.trail
        .attempts
        .store(0, std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test(start_paused = true)]
async fn kill_close_and_tighten_stop_are_refused_after_three_attempts_and_change_nothing() {
    let rig = with_position(u32::MAX).await;
    for action in [
        ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        },
        ControlAction::ClosePosition,
        ControlAction::TightenStop { new_stop: px("99") },
    ] {
        assert_refused_untouched(&rig, action).await;
    }
    assert!(
        rig.env.transitions.lock().unwrap().is_empty(),
        "the Instance was not moved to Killed"
    );
}

#[tokio::test(start_paused = true)]
async fn cancel_entry_is_refused_after_three_attempts_and_the_entry_keeps_resting() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, u32::MAX);
    let order_id = resting_entry_id(&rig);
    rig.env.resting.lock().unwrap().push(order_id);

    assert_refused_untouched(&rig, ControlAction::CancelEntry { order_id }).await;

    assert!(
        rig.rig.handle.snapshot().await.pending_entry,
        "still resting"
    );
    let cancels = rig
        .rig
        .execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request" && e["operation"] == "cancel")
        .count();
    assert_eq!(cancels, 0);
}

#[tokio::test(start_paused = true)]
async fn an_append_that_succeeds_on_the_third_attempt_proceeds() {
    let rig = with_position(2).await;
    let answer = rig
        .submit(rig.request(ControlAction::TightenStop { new_stop: px("99") }))
        .await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(rig.trail.attempts(), 3);
    assert_eq!(
        rig.env.unwritable.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(
        rig.rig.handle.snapshot().await.position.unwrap().stop_price,
        px("99")
    );
    let recorded: Vec<Value> = rig
        .trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .map(|(_, e)| e)
        .collect();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["outcome"], "done");
}
