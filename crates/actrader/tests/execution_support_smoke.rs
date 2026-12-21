//! Smoke test for the shared execution test support (tests/common/execution.rs).
mod common;

use actrader::policy::approval::action_digest;
use common::execution::{Harness, Scripted, approved_entry, book, book_at, closed_run, px};
use common::policy::T0;
use std::time::Duration;

#[test]
fn an_approved_entry_is_bound_to_its_action_and_cycle() {
    let (action, approval, cycle) = approved_entry();
    assert_eq!(approval.accepts(&action, cycle), Ok(()));
    assert_eq!(approval.action_digest(), action_digest(&action));
}

#[test]
fn scripted_candles_are_consecutive_and_closed() {
    let run = closed_run(
        T0,
        &[
            ["100", "101", "99", "100.5"],
            ["100.5", "102", "100", "101"],
        ],
        "10",
    );
    assert_eq!(run.len(), 2);
    assert!(run.iter().all(|c| c.closed));
    assert_eq!(run[0].close_time, run[1].open_time);
    assert_eq!(run[1].high, px("102"));
}

#[test]
fn scripted_books_follow_the_given_times() {
    let ticks = book_at("99.9", "100.1", &[T0, T0 + time::Duration::seconds(1)]);
    assert_eq!(ticks.len(), 2);
    assert_eq!(ticks[0], Scripted::Book(book("99.9", "100.1", T0)));
}

#[tokio::test(start_paused = true)]
async fn the_harness_moves_the_manual_and_the_tokio_clock_together() {
    use actrader::clock::Clock;
    let harness = Harness::new();
    let before = tokio::time::Instant::now();
    harness.advance_all(Duration::from_secs(30)).await;
    assert_eq!(harness.clock.now(), T0 + time::Duration::seconds(30));
    assert_eq!(
        tokio::time::Instant::now() - before,
        Duration::from_secs(30)
    );
}
