//! User Story 1 (feature 009): an entry above the autonomy threshold waits for the Operator
//! instead of reaching the Executor; at or below it nothing changes (scenarios 1.1, 1.4, 1.5).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use actrader::approval::threshold::AutonomyThreshold;
use actrader::audit::cycle::Handled;
use actrader::audit::record::Outcome;
use common::gated::{GatedRig, dec, entry_of_quantity};
use rust_decimal::Decimal;
use serde_json::Value;

/// Run one entry cycle of `quantity` under `threshold` and return the rig and the record body.
async fn cycle(threshold: Option<AutonomyThreshold>, quantity: &str) -> (GatedRig, Value) {
    let mut rig = GatedRig::start(threshold);
    rig.script(entry_of_quantity(quantity));
    let handled = rig.close(1).await;
    assert!(
        matches!(
            handled,
            Handled::Recorded {
                outcome: Outcome::EntryProposed,
                ..
            }
        ),
        "{handled:?}"
    );
    let record = rig.bodies("decision").remove(0);
    (rig, record)
}

fn order_value_of(record: &Value) -> Decimal {
    dec(
        record["policy_evaluations"][0]["action"]["proposal_figures"]["order_value"]
            .as_str()
            .expect("an order value"),
    )
}

fn orders(rig: &GatedRig) -> usize {
    rig.bodies("execution")
        .iter()
        .filter(|e| e["event"] == "order_request")
        .count()
}

#[tokio::test(start_paused = true)]
async fn an_entry_above_the_threshold_is_parked_with_no_order_and_no_first_pass_approval() {
    let (rig, record) = cycle(Some(AutonomyThreshold::Limit(dec("50"))), "1").await;
    assert!(order_value_of(&record) > dec("50"), "{record}");

    // The cycle ends as "awaiting approval", naming the request.
    assert_eq!(record["outcome"], "entry_proposed");
    assert_eq!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert_eq!(record["versions"]["record_format"], 10);
    let request_id = record["approval_request_id"]
        .as_str()
        .expect("a request id");

    // One pending request, stored before the decision record, with the frozen figures.
    let approvals = rig.bodies("approval");
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0]["event"], "created");
    assert_eq!(approvals[0]["request_id"], request_id);
    assert_eq!(approvals[0]["side"], "buy");
    assert_eq!(
        approvals[0]["first_evaluation_id"],
        format!("{}:0", record["record_id"].as_str().unwrap())
    );
    let snapshot = rig.desk.snapshot().await.unwrap();
    assert_eq!(
        snapshot.pending.as_ref().map(|p| p.request_id.to_string()),
        Some(request_id.to_owned())
    );

    // No order, and no first-pass approval for the Executor to accept.
    assert!(rig.runner.approval().is_none());
    assert_eq!(orders(&rig), 0);
}

#[tokio::test(start_paused = true)]
async fn an_entry_at_the_threshold_executes_and_one_cent_above_parks() {
    let (_, record) = cycle(None, "1").await;
    let value = order_value_of(&record);

    let (rig, record) = cycle(Some(AutonomyThreshold::Limit(value)), "1").await;
    assert_ne!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert!(
        rig.runner.approval().is_some(),
        "an equal value is admitted"
    );
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    assert!(rig.bodies("approval").is_empty(), "no request was made");

    let one_cent_less = value - dec("0.01");
    let (rig, record) = cycle(Some(AutonomyThreshold::Limit(one_cent_less)), "1").await;
    assert_eq!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert!(rig.runner.approval().is_none());
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_zero_threshold_parks_every_entry_and_unlimited_parks_none() {
    let (rig, record) = cycle(Some(AutonomyThreshold::Limit(Decimal::ZERO)), "0.1").await;
    assert_eq!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());

    let (rig, record) = cycle(Some(AutonomyThreshold::Unlimited), "1").await;
    assert_ne!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert!(rig.bodies("approval").is_empty());
    assert!(rig.runner.approval().is_some());
}

// A second entry while one waits used to be discarded at the next close. A request now expires at
// the latest at the next close (FR-010), so that close finds none waiting: the guard that discards
// with `approval_request_pending` is defensive only (see `approval_expiry.rs`, and the route in
// `approval::gate`).
