//! User Story 3 (feature 009), scenario 3.3: rejecting a request places nothing, keeps the
//! Operator's note, and a note that is too long changes nothing (FR-016).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use actrader::approval::decision::{DecisionError, OperatorAction, OperatorDecision};
use actrader::approval::desk::{DeskError, DeskReply};
use actrader::approval::request::RequestId;
use actrader::approval::threshold::AutonomyThreshold;
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use serde_json::Value;

fn reject(note: Option<&str>) -> OperatorAction {
    OperatorAction {
        decision: OperatorDecision::Reject {
            note: note.map(str::to_owned),
        },
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: T0,
    }
}

async fn parked() -> (GatedRig, RequestId) {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    (rig, pending.request_id)
}

fn entry_orders(rig: &GatedRig) -> Vec<Value> {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_rejection_with_a_note_records_it_and_places_nothing() {
    let (rig, request_id) = parked().await;
    let reply = rig
        .desk
        .decide(request_id, reject(Some("too large for a Friday")))
        .await
        .unwrap();
    let DeskReply::Rejected { note, .. } = reply else {
        panic!("expected a rejection, got {reply:?}");
    };
    assert_eq!(note.as_deref(), Some("too large for a Friday"));

    let approvals = rig.bodies("approval");
    let names: Vec<_> = approvals
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["created", "operator_action", "status"]);
    assert_eq!(approvals[1]["action"], "reject");
    assert_eq!(approvals[1]["note"], "too large for a Friday");
    assert_eq!(approvals[1]["session"], "1f2e3d4c5b6a7988");
    assert_eq!(approvals[2]["status"], "rejected");
    // No re-check, no order, no longer pending.
    assert!(entry_orders(&rig).is_empty());
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_rejection_without_a_note_stores_none() {
    let (rig, request_id) = parked().await;
    let reply = rig
        .desk
        .decide(request_id, reject(Some("   ")))
        .await
        .unwrap();
    assert!(matches!(reply, DeskReply::Rejected { note: None, .. }));
    let approvals = rig.bodies("approval");
    assert!(approvals[1].get("note").is_none());
    assert_eq!(approvals[2]["status"], "rejected");
}

#[tokio::test(start_paused = true)]
async fn a_note_of_501_characters_is_refused_and_the_request_stays_pending() {
    let (rig, request_id) = parked().await;
    let refused = rig
        .desk
        .decide(request_id, reject(Some(&"x".repeat(501))))
        .await;
    assert_eq!(refused, Err(DeskError::Invalid(DecisionError::NoteTooLong)));
    assert_eq!(rig.bodies("approval").len(), 1, "only `created`");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
    // 500 is accepted.
    let reply = rig
        .desk
        .decide(request_id, reject(Some(&"x".repeat(500))))
        .await
        .unwrap();
    assert!(matches!(reply, DeskReply::Rejected { .. }));
}

#[tokio::test(start_paused = true)]
async fn markup_in_a_note_is_stored_as_plain_text() {
    let (rig, request_id) = parked().await;
    let markup = "<script>alert(1)</script> & \"quotes\"";
    rig.desk
        .decide(request_id, reject(Some(markup)))
        .await
        .unwrap();
    assert_eq!(rig.bodies("approval")[1]["note"], markup);
}

#[tokio::test(start_paused = true)]
async fn a_rejection_of_an_unknown_request_changes_nothing() {
    let (rig, _) = parked().await;
    let other = RequestId::generate(&actrader::ids::SequenceIdGenerator::new());
    assert_eq!(
        rig.desk.decide(other, reject(None)).await,
        Err(DeskError::UnknownRequest)
    );
    assert_eq!(rig.bodies("approval").len(), 1);
}
