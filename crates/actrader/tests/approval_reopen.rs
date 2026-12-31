//! User Story 4 (feature 009), scenarios 4.5, 4.7 and 4.9: a halt or a stop cancels the waiting
//! request before anything else is recorded, a process that ended without a stop reopens read-only
//! as "ended without a decision" with nothing appended, and a resolution that cannot be recorded
//! places no order (FR-022, FR-024, SC-010).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::desk::{DeskError, DeskReply};
use actrader::approval::fold::{ENDED_WITHOUT_DECISION, fold_trail};
use actrader::approval::request::{RequestId, Status};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::dashboard::approval_view::{ENDED_WITHOUT_DECISION_TEXT, history};
use actrader::domain::mode::Mode;
use actrader::output::record_show_approval_text;
use common::gated::{GatedRig, dec, entry_of_quantity};
use serde_json::Value;

const SESSION: &str = "1f2e3d4c5b6a7988";

async fn parked() -> (GatedRig, RequestId) {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    (rig, pending.request_id)
}

fn decision(decision: OperatorDecision, rig: &GatedRig) -> OperatorAction {
    OperatorAction {
        decision,
        session: SESSION.to_owned(),
        received_at: rig.clock_now(),
    }
}

fn entry_orders(rig: &GatedRig) -> usize {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .count()
}

fn kinds(rig: &GatedRig) -> Vec<String> {
    rig.entries()
        .iter()
        .map(|e| match e["entry"]["status"].as_str() {
            Some(status) => format!("approval:{status}"),
            None => e["kind"].as_str().unwrap().to_owned(),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_halt_cancels_the_waiting_request_and_places_nothing() {
    let (rig, request_id) = parked().await;
    assert_eq!(rig.desk.cancel_for_halt().await, Ok(DeskReply::Done));
    let status = rig.bodies("approval").pop().unwrap();
    assert_eq!(status["status"], "cancelled");
    assert_eq!(status["reason"], "halt");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    assert_eq!(entry_orders(&rig), 0);
    // Nothing is left to approve.
    let late = rig
        .desk
        .decide(request_id, decision(OperatorDecision::Approve, &rig))
        .await;
    assert_eq!(late, Err(DeskError::UnknownRequest));
    // The request is recorded, then the cycle's record, then the cancellation: the cancellation
    // is the last word and nothing follows it (US4.9).
    assert_eq!(
        kinds(&rig),
        ["approval", "decision", "approval:cancelled"],
        "{:?}",
        rig.entries()
    );
    // A second cancellation finds nothing and appends nothing.
    assert_eq!(rig.desk.cancel_for_halt().await, Ok(DeskReply::Done));
    assert_eq!(rig.bodies("approval").len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_stop_cancels_the_waiting_request_with_the_stop_as_its_reason() {
    let (rig, _) = parked().await;
    assert_eq!(rig.desk.cancel_for_stop().await, Ok(DeskReply::Done));
    let status = rig.bodies("approval").pop().unwrap();
    assert_eq!(status["status"], "cancelled");
    assert_eq!(status["reason"], "instance_stopped");
    assert_eq!(entry_orders(&rig), 0);
    let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
    assert_eq!(fold.outcomes[0].status, Status::Cancelled);
    let rows = history(&fold, true);
    assert!(rows[0].detail.contains("stopped"), "{}", rows[0].detail);
}

#[tokio::test(start_paused = true)]
async fn a_process_that_ended_without_a_stop_reopens_read_only_with_nothing_appended() {
    let (rig, request_id) = parked().await;
    let before = std::fs::read_to_string(&rig.trail_path).unwrap();
    // The process is gone: nothing more is written. Reading it again changes nothing.
    let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
    let outcome = fold.outcome(request_id).unwrap();
    assert_eq!(
        outcome.status,
        Status::Pending,
        "stored status stays pending"
    );
    assert_eq!(outcome.display_status(false), ENDED_WITHOUT_DECISION);
    assert_eq!(outcome.display_status(true), "pending");

    let rows = history(&fold, false);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, ENDED_WITHOUT_DECISION);
    assert_eq!(
        rows[0].detail,
        "ended without a decision \u{2014} the Instance stopped running before anyone decided; \
         nothing was placed"
    );
    assert_eq!(rows[0].detail, ENDED_WITHOUT_DECISION_TEXT);
    // No controls: while it runs the request is the waiting one, afterwards it is only history.
    assert!(history(&fold, true).is_empty());
    let text = record_show_approval_text(outcome, false);
    assert!(text.contains("ended without a decision"), "{text}");

    assert_eq!(std::fs::read_to_string(&rig.trail_path).unwrap(), before);
}

/// Run one request to its end in the way `how` says, and return the trail as it was written.
async fn run_to_the_end(how: usize) -> Vec<String> {
    let (rig, request_id) = parked().await;
    match how {
        0 => {
            rig.clock.advance(Duration::from_secs(30));
            rig.desk
                .decide(request_id, decision(OperatorDecision::Approve, &rig))
                .await
                .unwrap();
        }
        1 => {
            rig.desk
                .decide(
                    request_id,
                    decision(OperatorDecision::Reject { note: None }, &rig),
                )
                .await
                .unwrap();
        }
        2 => {
            rig.desk.cancel_for_halt().await.unwrap();
        }
        3 => {
            rig.desk.cancel_for_stop().await.unwrap();
        }
        _ => {
            rig.clock.advance(Duration::from_secs(31 * 60));
            let _ = rig
                .desk
                .decide(request_id, decision(OperatorDecision::Approve, &rig))
                .await;
        }
    }
    std::fs::read_to_string(&rig.trail_path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn killing_the_process_at_any_point_never_leaves_an_order_without_its_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut points = 0;
    for how in 0..5 {
        let lines = run_to_the_end(how).await;
        for cut in 1..=lines.len() {
            points += 1;
            let path = dir.path().join(format!("trail-{how}-{cut}.jsonl"));
            std::fs::write(&path, lines[..cut].join("\n") + "\n").unwrap();
            let prefix: Vec<Value> = lines[..cut]
                .iter()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            let ordered = prefix
                .iter()
                .any(|e| e["kind"] == "execution" && e["entry"]["order"]["purpose"] == "entry");
            let fold = fold_trail(&path, Mode::Paper).unwrap();
            let status = fold.outcomes.first().map(|o| o.status);
            if ordered {
                assert!(
                    matches!(status, Some(Status::Approved | Status::ApprovedReduced)),
                    "scenario {how}, killed after entry {cut}: an order with status {status:?}"
                );
            }
            // Whatever the cut, a request not yet resolved reopens as ended without a decision.
            if let Some(outcome) = fold.outcomes.first() {
                let label = outcome.display_status(false);
                assert_eq!(
                    label == ENDED_WITHOUT_DECISION,
                    outcome.status == Status::Pending,
                    "scenario {how}, cut {cut}"
                );
            }
        }
    }
    assert!(points >= 20, "{points} kill points");
}

#[tokio::test(start_paused = true)]
async fn a_resolution_that_cannot_be_recorded_places_no_order() {
    let (rig, request_id) = parked().await;
    rig.failing.store(true, Ordering::SeqCst);
    rig.clock.advance(Duration::from_secs(30));
    let refused = rig
        .desk
        .decide(request_id, decision(OperatorDecision::Approve, &rig))
        .await;
    assert_eq!(refused, Err(DeskError::NotRecorded));
    assert_eq!(entry_orders(&rig), 0);
    // Nothing was forgotten that was not recorded.
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
    // The same for a rejection and for a cancellation.
    assert_eq!(
        rig.desk
            .decide(
                request_id,
                decision(OperatorDecision::Reject { note: None }, &rig)
            )
            .await,
        Err(DeskError::NotRecorded)
    );
    assert_eq!(
        rig.desk.cancel_for_halt().await,
        Err(DeskError::NotRecorded)
    );
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
    assert_eq!(entry_orders(&rig), 0);
    let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
    assert_eq!(fold.outcomes[0].status, Status::Pending);
}
