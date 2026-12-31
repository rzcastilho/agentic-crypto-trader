//! US1 6 (feature 014, quickstart; FR-014): the approvals pending when the Instance died do not
//! survive the restart. A request past its stored expiry is Expired at that time, any other is
//! Cancelled `instance_restarted`, and an approval of either is refused. A cycle that had started
//! and left no closing record is recorded `abandoned / interrupted`, once, never replayed, and
//! its close is not also counted as skipped.
//!
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::desk::DeskError;
use actrader::approval::fold::fold_trail;
use actrader::approval::request::{RequestId, Status};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{ApprovalEntry, ApprovalEvent};
use actrader::audit::trail::TrailWriter;
use actrader::clock::Clock;
use actrader::domain::mode::Mode;
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::instance::StopCause;
use common::approval::sample_request;
use common::recovery::{RecoveryHarness, START};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

/// Store a pending request created at `created_at` on the trail of the dead Instance `id`.
fn store_pending(
    h: &RecoveryHarness,
    id: InstanceId,
    created_at: time::OffsetDateTime,
) -> RequestId {
    let trail = h.paths.trail_file(&id);
    let checkpoint = h.paths.checkpoint_file(&id);
    if !checkpoint.exists() {
        Checkpoint::create_empty(&checkpoint, h.clock.as_ref()).expect("checkpoint");
    }
    let mut writer = TrailWriter::open(&trail, &checkpoint, h.clock.clone()).expect("the trail");
    let cycle = Uuid::new_v4();
    let request = sample_request(h.ids.as_ref(), id, cycle, cycle, created_at);
    let request_id = request.request_id;
    let entry = ApprovalEntry::new(
        h.ids.next_id(),
        id,
        created_at,
        ApprovalEvent::Created(Box::new(request)),
    );
    writer
        .append_approval(&entry)
        .expect("the request is stored");
    request_id
}

fn abandoned(entries: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e["entry"]["outcome"] == "abandoned")
        .cloned()
        .collect()
}

#[tokio::test(start_paused = true)]
async fn pending_approvals_do_not_survive_a_restart_and_cannot_be_approved() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    // One request that ran out of time while down, one still inside its 30-minute window.
    let stale_created = START - time::Duration::minutes(40);
    let stale = store_pending(&h, id, stale_created);
    let live = store_pending(&h, id, START);

    h.serve_history(2);
    h.advance(Duration::from_secs(11 * 60));
    tokio::time::advance(Duration::from_secs(11 * 60)).await;
    let second = h.restart().await.expect("resumed");
    assert_eq!(second.snapshot().state, InstanceState::Running);

    let fold = fold_trail(&h.paths.trail_file(&id), Mode::Paper).expect("the approvals");
    let expired = fold
        .outcomes
        .iter()
        .find(|o| o.request.request_id == stale)
        .expect("the stale request");
    assert_eq!(expired.status, Status::Expired);
    assert_eq!(
        expired.resolved_at,
        Some(expired.request.expires_at),
        "expired at its stored time"
    );
    let cancelled = fold
        .outcomes
        .iter()
        .find(|o| o.request.request_id == live)
        .expect("the live request");
    assert_eq!(cancelled.status, Status::Cancelled);
    let reason = h
        .trail_entries(&id, "approval")
        .into_iter()
        .find_map(|e| {
            (e["entry"]["event"] == "status" && e["entry"]["status"] == "cancelled")
                .then(|| e["entry"]["reason"].clone())
        })
        .expect("a cancellation entry");
    assert_eq!(reason, "instance_restarted");
    assert!(fold.pending().is_none());

    // The Operator can no longer approve either.
    let desk = second.desk().expect("the approval desk");
    for request in [stale, live] {
        let action = OperatorAction {
            decision: OperatorDecision::Approve,
            session: "s".to_owned(),
            received_at: h.clock.now(),
        };
        let refused = desk.decide(request, action).await;
        assert!(
            matches!(
                refused,
                Err(DeskError::UnknownRequest
                    | DeskError::AlreadyResolved(_)
                    | DeskError::Expired { .. })
            ),
            "{refused:?}"
        );
    }
    // The summary counts them.
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.approvals.expired.len(), 1);
    assert_eq!(recovered.summary.approvals.cancelled.len(), 1);
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_cycle_with_a_start_and_no_closing_record_is_abandoned_not_replayed_or_skipped() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    // The cycle for the close at +5 min had started when the process died.
    let in_flight = START + time::Duration::minutes(5);
    std::fs::write(
        h.paths.cycle_in_flight_file(&id),
        in_flight.format(&Rfc3339).unwrap(),
    )
    .expect("the marker");

    h.serve_history(3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;
    let second = h.restart().await.expect("resumed");
    let trail = h.read_trail(&id);
    let abandoned = abandoned(&trail);
    assert_eq!(abandoned.len(), 1, "{abandoned:?}");
    assert_eq!(
        abandoned[0]["entry"]["outcome_reason"]["reason"],
        "interrupted"
    );
    let closes: Vec<_> = trail
        .iter()
        .filter(|e| e["kind"] == "decision")
        .map(|e| e["entry"]["candle_close_time"].clone())
        .collect();
    let mut distinct = closes.clone();
    distinct.dedup();
    assert_eq!(closes, distinct, "no close is recorded twice: {closes:?}");
    // Three closes passed: one abandoned, two skipped.
    let skipped = trail
        .iter()
        .filter(|e| e["entry"]["outcome"] == "skipped")
        .count();
    assert_eq!(skipped, 2, "{trail:?}");
    assert_eq!(second.recovery().unwrap().summary.skipped.total, 2);
    assert!(
        !h.paths.cycle_in_flight_file(&id).exists(),
        "the marker is cleared"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
