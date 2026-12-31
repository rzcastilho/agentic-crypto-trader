//! US5 5 (feature 014; FR-002): a start that matches a running Instance changes nothing and exits
//! 1 naming it and its dashboard address; two simultaneous starts have exactly one owner; `--fresh`
//! can start a second Instance while the first runs (quickstart `recovery_running_conflict.rs`).
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use actrader::instance::StopCause;
use common::recovery::RecoveryHarness;

#[tokio::test(start_paused = true)]
async fn a_start_matching_a_running_instance_changes_nothing_and_exits_one() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&[], "").await;
    let first = first.expect("starts");
    let id = first.snapshot().id;
    let address = first.address();
    let record_before = std::fs::read(h.paths.record_file(&id)).unwrap();
    let trail_before = h.read_trail(&id).len();

    let (second, _) = h.start_with(&[], "").await;
    let error = second.err().expect("refused");
    assert_eq!(error.exit_code(), 1);
    let text = error.render();
    assert!(text.contains(&id.to_string()), "{text}");
    assert!(text.contains(&address.to_string()), "{text}");
    assert!(text.contains("--fresh"), "{text}");
    assert_eq!(h.read_trail(&id).len(), trail_before, "nothing written");
    assert_eq!(h.instance_ids().len(), 1, "no Instance was created");
    // Its record is as it was (no resume, no new owner).
    assert_eq!(
        std::fs::read(h.paths.record_file(&id)).unwrap(),
        record_before
    );
    first.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_fresh_start_runs_a_second_instance_beside_the_first() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&[], "").await;
    let first = first.expect("starts");
    let id = first.snapshot().id;

    let (second, _) = h.start_with(&["--fresh"], "").await;
    let second = second.expect("a separate Instance");
    assert_ne!(second.snapshot().id, id);
    assert!(
        second.left_behind().is_none(),
        "the running one is left alone"
    );
    assert!(
        actrader::store::read_record(&h.paths.record_file(&id))
            .unwrap()
            .superseded_by
            .is_none(),
        "a running Instance is not superseded"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
    first.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn two_simultaneous_starts_have_exactly_one_owner() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (a, b) = tokio::join!(h.start_with(&[], ""), h.start_with(&[], ""));
    let results = [a.0, b.0];
    let started: Vec<_> = results.iter().filter(|r| r.is_ok()).collect();
    assert_eq!(started.len(), 1, "exactly one owner");
    let refused = results
        .iter()
        .find_map(|r| r.as_ref().err())
        .expect("one refused");
    assert_eq!(refused.exit_code(), 1);
    assert_eq!(h.instance_ids().len(), 1, "one Instance");
    for started in results.into_iter().flatten() {
        started.stop(StopCause::Signal).await.expect("the stop");
    }
}
