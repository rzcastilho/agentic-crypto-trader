//! User Story 4 (feature 009), scenarios 4.1, 4.2, 4.6, 4.8: a request that is not decided in time
//! expires, is recorded as expired, and never places an order (FR-010, FR-020, FR-021).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use std::time::Duration;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::desk::{DeskError, TICK};
use actrader::approval::fold::fold_trail;
use actrader::approval::request::{RequestId, Status};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::dashboard::approval_view::history;
use actrader::domain::mode::Mode;
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use time::{Duration as TimeDuration, OffsetDateTime};

fn action(decision: OperatorDecision, at: OffsetDateTime) -> OperatorAction {
    OperatorAction {
        decision,
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: at,
    }
}

async fn parked() -> (GatedRig, RequestId, OffsetDateTime) {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    (rig, pending.request_id, pending.expires_at)
}

/// Let `span` of paused time pass in tick-sized steps, giving the desk's task a turn after each.
async fn pass(span: Duration) {
    let mut left = span;
    while !left.is_zero() {
        let step = left.min(TICK);
        tokio::time::advance(step).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        left -= step;
    }
}

fn statuses(rig: &GatedRig) -> Vec<String> {
    rig.bodies("approval")
        .iter()
        .filter(|e| e["event"] == "status")
        .map(|e| e["status"].as_str().unwrap().to_owned())
        .collect()
}

fn entry_orders(rig: &GatedRig) -> usize {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_request_lives_thirty_minutes_and_expires_within_two_seconds_of_its_expiry() {
    let (rig, _, expires_at) = parked().await;
    let created = rig.bodies("approval").remove(0);
    assert_eq!(
        expires_at,
        rig.clock_now() + TimeDuration::minutes(30),
        "{created}"
    );

    // One second early: still waiting.
    rig.clock.set_wall(expires_at - TimeDuration::seconds(1));
    pass(Duration::from_millis(500)).await;
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());

    // At the expiry the next tick records it; the wait is far below the 2 s bound.
    rig.clock.set_wall(expires_at);
    pass(Duration::from_secs(2)).await;
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    assert_eq!(statuses(&rig), ["expired"]);
    assert_eq!(entry_orders(&rig), 0);
}

#[tokio::test(start_paused = true)]
async fn the_page_learns_of_the_expiry_from_the_trail_without_a_reload() {
    let (rig, request_id, expires_at) = parked().await;
    rig.clock.set_wall(expires_at);
    pass(Duration::from_secs(1)).await;
    // The view folds the trail: the request is no longer waiting and the history says why.
    let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
    assert!(fold.pending().is_none());
    let rows = history(&fold, true);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].request_id, request_id.to_string());
    assert_eq!(rows[0].status, "expired");
    assert!(rows[0].detail.starts_with("expired"), "{}", rows[0].detail);
}

#[tokio::test(start_paused = true)]
async fn a_late_approve_or_reject_is_refused_and_the_expiry_is_recorded() {
    for decision in [
        OperatorDecision::Approve,
        OperatorDecision::Reject { note: None },
    ] {
        let (rig, request_id, expires_at) = parked().await;
        // The clock reached the expiry, but no tick has run yet.
        rig.clock.set_wall(expires_at);
        let refused = rig
            .desk
            .decide(request_id, action(decision.clone(), expires_at))
            .await;
        assert_eq!(
            refused,
            Err(DeskError::Expired {
                expired_at: expires_at
            })
        );
        assert_eq!(statuses(&rig), ["expired"]);
        assert_eq!(entry_orders(&rig), 0);
        assert!(rig.desk.snapshot().await.unwrap().pending.is_none());

        // The same answer afterwards, now that the tick would have done it: nothing is appended.
        let again = rig
            .desk
            .decide(request_id, action(decision, expires_at))
            .await;
        assert_eq!(
            again,
            Err(DeskError::Expired {
                expired_at: expires_at
            })
        );
        assert_eq!(rig.bodies("approval").len(), 2, "created + expired only");
    }
}

#[tokio::test(start_paused = true)]
async fn an_approve_just_before_the_expiry_still_counts() {
    let (rig, request_id, expires_at) = parked().await;
    let just_before = expires_at - TimeDuration::milliseconds(1);
    rig.clock.set_wall(just_before);
    rig.desk
        .decide(request_id, action(OperatorDecision::Approve, just_before))
        .await
        .unwrap();
    assert_eq!(entry_orders(&rig), 1);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_ran_out_is_expired_before_the_next_close_is_gated() {
    let (mut rig, first, expires_at) = parked().await;
    // No tick has run (the wall clock moves by hand): the close itself must expire it.
    assert!(expires_at < T0 + TimeDuration::hours(2));
    rig.script(entry_of_quantity("1"));
    rig.close(2).await;

    assert_eq!(statuses(&rig), ["expired"]);
    let created: Vec<_> = rig
        .bodies("approval")
        .into_iter()
        .filter(|e| e["event"] == "created")
        .collect();
    assert_eq!(created.len(), 2, "the new entry was gated normally");
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    assert_ne!(pending.request_id, first);
    // The second record parked; it was not discarded as `approval_request_pending`.
    let record = rig.bodies("decision").remove(1);
    assert_eq!(record["outcome_reason"]["reason"], "awaiting_approval");
    let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
    assert_eq!(fold.outcome(first).unwrap().status, Status::Expired);
}
