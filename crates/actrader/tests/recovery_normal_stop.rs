//! US1 4 (feature 014): a normal stop with nothing wrong is resumed by the same path; the summary
//! says "stopped normally" and `orderly_stop` is cleared at `Starting`.

mod common;

use std::time::Duration;

use actrader::domain::state::InstanceState;
use actrader::instance::StopCause;
use actrader::store::read_record;
use common::recovery::RecoveryHarness;

#[tokio::test(start_paused = true)]
async fn a_normal_stop_is_resumed_and_the_summary_says_so() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    first
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    let stopped = read_record(&h.paths.record_file(&id)).expect("the record");
    assert_eq!(stopped.state, InstanceState::Stopped);
    assert!(stopped.orderly_stop.is_some(), "a normal stop is marked");

    h.serve_history(1);
    h.advance(Duration::from_secs(6 * 60));
    tokio::time::advance(Duration::from_secs(6 * 60)).await;
    let second = h.restart().await.expect("the same key resumes it");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(second.snapshot().state, InstanceState::Running);
    assert!(
        second.snapshot().orderly_stop.is_none(),
        "cleared at Starting"
    );
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.how_stopped, "stopped normally");
    assert_eq!(recovered.summary.skipped.total, 1);
    second.stop(StopCause::Signal).await.expect("the stop");
}
