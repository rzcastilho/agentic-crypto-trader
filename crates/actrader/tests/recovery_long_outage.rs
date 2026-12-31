//! FR-016 (feature 014): a seven-day outage on a five-minute interval is 288 individual skipped
//! records and one aggregate, with the exact total in the summary.

mod common;

use std::time::Duration;

use actrader::instance::StopCause;
use common::recovery::RecoveryHarness;

#[tokio::test(start_paused = true)]
async fn seven_days_on_five_minutes_is_288_records_and_one_aggregate() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    let week = 7 * 24 * 60 * 60;
    h.serve_history(7 * 24 * 12);
    h.advance(Duration::from_secs(week + 60));
    tokio::time::advance(Duration::from_secs(week + 60)).await;
    let second = h.restart().await.expect("resumed");

    let total = 7 * 24 * 12;
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.skipped.total, total);
    assert_eq!(recovered.summary.skipped.individually_recorded, 288);

    let trail = h.read_trail(&id);
    let skipped = trail
        .iter()
        .filter(|e| e["entry"]["outcome"] == "skipped")
        .count();
    assert_eq!(skipped, 288);
    let aggregates: Vec<_> = h
        .trail_entries(&id, "recovery")
        .into_iter()
        .filter(|e| e["entry"]["event"] == "skipped_aggregate")
        .collect();
    assert_eq!(aggregates.len(), 1);
    assert_eq!(aggregates[0]["entry"]["count"], total - 288);
    second.stop(StopCause::Signal).await.expect("the stop");
}
