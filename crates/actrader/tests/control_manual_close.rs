//! Manual close (feature 010, user story 4): the sale at market under the Operator's control cycle,
//! the protection put back when it fails, the retries on the flatten schedule, and the refusals.
//! Hermetic: manual clock, paused tokio time, `FakeExchange`, paper venue with scripted rejections.
mod common;

use std::time::Duration;

use actrader::control::desk::ControlEnv;
use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use actrader::execution::{FaultPlan, OrderPurpose};
use common::control::{DeskRig, open_position};
use common::execution::ExecRig;
use serde_json::Value;

async fn rig_failing_sales(times: u32) -> DeskRig {
    let rig = ExecRig::start_with_faults(FaultPlan::none().reject(OrderPurpose::Exit, times));
    open_position(&rig).await;
    DeskRig::start(rig, 0)
}

async fn idle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

fn events(rig: &DeskRig, name: &str) -> Vec<Value> {
    rig.rig
        .execution_entries()
        .into_iter()
        .filter(|e| e["event"] == name)
        .collect()
}

fn operator_actions(rig: &DeskRig) -> Vec<Value> {
    rig.trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .map(|(_, v)| v)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_close_sells_the_position_and_records_an_operator_action_with_its_evaluation() {
    let rig = rig_failing_sales(0).await;

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert!(rig.rig.handle.snapshot().await.position.is_none());
    assert_eq!(rig.order_requests("exit"), 1, "one market sale");
    let actions = operator_actions(&rig);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action_type"], "close_position");
    assert_eq!(actions[0]["outcome"], "done");
    assert_eq!(actions[0]["origin"]["kind"], "dashboard");
    assert_eq!(actions[0]["evaluation"]["phase"], "operator_action");
    assert!(
        actions[0]["evaluation"]["action"]
            .to_string()
            .contains("manual_close"),
        "{}",
        actions[0]["evaluation"]["action"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_close_works_while_the_instance_is_halted() {
    let rig = rig_failing_sales(0).await;
    rig.env.transition(InstanceState::Halted, "daily loss halt");

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert!(rig.rig.handle.snapshot().await.position.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_failed_sale_puts_stop_and_target_back_and_is_retried_with_a_fresh_approval() {
    let rig = rig_failing_sales(1).await;

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let held = rig.rig.handle.snapshot().await;
    let position = held.position.expect("still held, the sale failed");
    assert!(position.target_price.is_some(), "stop and target in force");
    assert_eq!(events(&rig, "protection_restored").len(), 1);
    let attempts = events(&rig, "flatten_attempt");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["outcome"], "failed");

    rig.rig.harness.advance_all(Duration::from_secs(1)).await;
    idle().await;

    assert!(rig.rig.handle.snapshot().await.position.is_none());
    assert_eq!(events(&rig, "flatten_attempt").len(), 2);
    assert_eq!(rig.order_requests("exit"), 2, "one request per attempt");
    // The retry is not a second Operator Action: the one control was recorded once.
    assert_eq!(operator_actions(&rig).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_close_under_way_refuses_a_second_one() {
    let rig = rig_failing_sales(3).await;
    rig.submit(rig.request(ControlAction::ClosePosition)).await;

    let again = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(again.outcome, Outcome::Refused, "{again:?}");
    let reason = again.reason.expect("the reason");
    assert!(reason.what.contains("Close under way"), "{}", reason.what);
    assert_eq!(rig.order_requests("exit"), 1, "no second sale was placed");
}

#[tokio::test(start_paused = true)]
async fn a_repeated_request_places_at_most_one_order() {
    let rig = rig_failing_sales(0).await;
    let request = rig.request(ControlAction::ClosePosition);

    let first = rig.submit(request.clone()).await;
    let second = rig.submit(request).await;

    assert_eq!(first.outcome, Outcome::Done);
    assert_eq!(second.outcome, Outcome::Done, "the remembered answer");
    assert_eq!(rig.order_requests("exit"), 1);
    assert_eq!(operator_actions(&rig).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn closing_an_already_closed_position_is_refused_and_recorded() {
    let rig = rig_failing_sales(0).await;
    rig.submit(rig.request(ControlAction::ClosePosition)).await;

    let again = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(again.outcome, Outcome::Refused, "{again:?}");
    assert_eq!(rig.order_requests("exit"), 1);
    let actions = operator_actions(&rig);
    assert_eq!(actions.len(), 2, "the refusal is recorded");
    assert_eq!(actions[1]["outcome"], "refused");
}

#[tokio::test(start_paused = true)]
async fn a_flatten_under_way_refuses_a_close() {
    let rig = rig_failing_sales(0).await;
    rig.env
        .flatten_unconfirmed
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert!(
        answer
            .reason
            .expect("reason")
            .what
            .contains("Flatten under way")
    );
    assert_eq!(rig.order_requests("exit"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_kill_that_keeps_positions_ends_a_close_under_way() {
    let rig = rig_failing_sales(3).await;
    rig.submit(rig.request(ControlAction::ClosePosition)).await;
    rig.submit(rig.request(ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }))
    .await;

    rig.rig.harness.advance_all(Duration::from_secs(2)).await;
    idle().await;

    assert!(rig.rig.handle.snapshot().await.position.is_some());
    assert_eq!(
        events(&rig, "flatten_attempt").len(),
        1,
        "no retry after the kill"
    );
}
