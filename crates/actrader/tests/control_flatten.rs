//! The flatten of a kill (feature 010, user story 1): the sale, the re-protection when it fails,
//! and the 1/2/4/8/16 s then 30 s backoff on the fake clock. Hermetic: manual clock, paused tokio
//! time, `FakeExchange`, paper venue with scripted rejections.
mod common;

use std::time::Duration;

use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::execution::{FaultPlan, OrderPurpose};
use common::control::{DeskRig, open_position};
use common::execution::ExecRig;
use serde_json::Value;

fn flatten() -> ControlAction {
    ControlAction::Kill {
        choice: KillChoice::Flatten,
    }
}

async fn rig_failing_sales(times: u32) -> DeskRig {
    let rig = ExecRig::start_with_faults(FaultPlan::none().reject(OrderPurpose::Exit, times));
    open_position(&rig).await;
    DeskRig::start(rig, 0)
}

/// Lets the desk and the execution task run until both wait, without moving any clock (`settle`
/// sleeps one paused millisecond, which would drift the tokio clock from the manual one).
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

#[tokio::test(start_paused = true)]
async fn a_sale_that_fills_confirms_the_flatten_at_zero() {
    let rig = rig_failing_sales(0).await;

    let answer = rig.submit(rig.request(flatten())).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert!(rig.rig.handle.snapshot().await.position.is_none());
    let attempts = events(&rig, "flatten_attempt");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["attempt"], 1);
    assert_eq!(attempts[0]["outcome"], "placed");
    assert!(events(&rig, "residual").is_empty(), "nothing was left");
    assert!(events(&rig, "protection_restored").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_sale_puts_stop_and_target_back_and_is_retried_after_one_second() {
    let rig = rig_failing_sales(1).await;

    let answer = rig.submit(rig.request(flatten())).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let held = rig.rig.handle.snapshot().await;
    let position = held.position.expect("still held, the sale failed");
    assert!(position.target_price.is_some(), "stop and target in force");
    let restored = events(&rig, "protection_restored");
    assert_eq!(restored.len(), 1, "{restored:?}");
    assert_eq!(restored[0]["quantity"], position.quantity.to_string());
    let attempts = events(&rig, "flatten_attempt");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["outcome"], "failed");
    assert!(attempts[0]["next_at"].is_string(), "the next try is due");

    rig.rig.harness.advance_all(Duration::from_secs(1)).await;
    idle().await;

    assert!(rig.rig.handle.snapshot().await.position.is_none());
    let attempts = events(&rig, "flatten_attempt");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1]["attempt"], 2);
    assert_eq!(attempts[1]["outcome"], "placed");
}

#[tokio::test(start_paused = true)]
async fn the_backoff_is_one_two_four_eight_sixteen_then_thirty_seconds() {
    let rig = rig_failing_sales(7).await;
    rig.submit(rig.request(flatten())).await;
    assert_eq!(events(&rig, "flatten_attempt").len(), 1);

    let mut expected = 1;
    for wait in [1u64, 2, 4, 8, 16, 30] {
        // Just short of the wait: no new attempt.
        rig.rig
            .harness
            .advance_all(Duration::from_millis(wait * 1000 - 1))
            .await;
        idle().await;
        assert_eq!(events(&rig, "flatten_attempt").len(), expected, "{wait} s");
        rig.rig.harness.advance_all(Duration::from_millis(1)).await;
        idle().await;
        expected += 1;
        assert_eq!(events(&rig, "flatten_attempt").len(), expected, "{wait} s");
    }
    assert_eq!(expected, 7);
    assert!(
        rig.rig.handle.snapshot().await.position.is_some(),
        "the seventh sale was still rejected"
    );

    // The eighth sale goes through after another thirty seconds.
    rig.rig.harness.advance_all(Duration::from_secs(30)).await;
    idle().await;
    assert!(rig.rig.handle.snapshot().await.position.is_none());
    assert_eq!(events(&rig, "flatten_attempt").len(), 8);
}

#[tokio::test(start_paused = true)]
async fn every_retried_sale_and_re_protection_is_approved_on_its_own() {
    let rig = rig_failing_sales(2).await;
    rig.submit(rig.request(flatten())).await;
    rig.rig.harness.advance_all(Duration::from_secs(1)).await;
    idle().await;
    rig.rig.harness.advance_all(Duration::from_secs(2)).await;
    idle().await;

    assert!(rig.rig.handle.snapshot().await.position.is_none());
    // One Approval per order command: three sale requests, two re-protections, each under the
    // kill's one control cycle id.
    let restored = events(&rig, "protection_restored");
    assert_eq!(restored.len(), 2);
    let sells: Vec<Value> = events(&rig, "order_request")
        .into_iter()
        .filter(|e| e["order"]["purpose"] == "exit")
        .collect();
    assert_eq!(sells.len(), 3, "{sells:?}");
    let cycles: std::collections::BTreeSet<String> = sells
        .iter()
        .filter_map(|e| e["cycle_id"].as_str().map(str::to_owned))
        .collect();
    assert!(cycles.len() <= 1, "one control cycle: {cycles:?}");
}
