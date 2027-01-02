//! US4 scenario 1 (feature 014, FR-017, quickstart): the machine sleeps while the process lives.
//! The wall clock jumps ten minutes while the monotonic clock moves one tick: one offline period
//! `asleep_or_suspended`, the closes that fell inside it skipped and none run late, no restart.
//! A wall clock behind the last liveness time is unsure, not an offline period.
//!
//! Hermetic: paused tokio time, a `ManualClock` whose wall and monotonic readings move apart,
//! `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::clock::Clock as _;
use actrader::exchange::Candle;
use actrader::exchange::types::RawCandle;
use actrader::ids::InstanceId;
use actrader::instance::{Started, StopCause};
use common::recovery::{INTERVAL, PAIR, RecoveryHarness, START};
use rust_decimal::Decimal;
use serde_json::Value;
use time::Duration as TimeDuration;

const TICK: Duration = Duration::from_secs(15);

fn history() -> Vec<Candle> {
    (-100..=0)
        .map(|n| {
            let open_time = START + TimeDuration::minutes(5 * (n - 1));
            let price = Decimal::from(1000 + n);
            Candle::new(RawCandle {
                interval: INTERVAL,
                open_time,
                close_time: open_time + TimeDuration::minutes(5),
                open: price,
                high: price + Decimal::ONE,
                low: price - Decimal::ONE,
                close: price,
                volume: Decimal::from(10),
                closed: true,
            })
            .expect("a candle")
        })
        .collect()
}

async fn running() -> (RecoveryHarness, Started, InstanceId) {
    let h = RecoveryHarness::new();
    h.exchange
        .set_history(&PAIR.parse().expect("a pair"), INTERVAL, history());
    let started = h.restart().await.expect("the Instance starts");
    let id = started.snapshot().id;
    (h, started, id)
}

/// Time passes for the wall clock, the monotonic clock and tokio's paused clock alike.
async fn pass(h: &RecoveryHarness, by: Duration) {
    h.advance(by);
    tokio::time::advance(by).await;
    // Let the timer driver wake what is due, and the woken tasks (the cycle task's recovery)
    // run to the end.
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn events(h: &RecoveryHarness, id: &InstanceId, event: &str) -> Vec<Value> {
    h.trail_entries(id, "recovery")
        .into_iter()
        .filter(|e| e["entry"]["event"] == event)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_ten_minute_sleep_is_one_offline_period_with_its_cycles_skipped() {
    let (h, started, id) = running().await;
    pass(&h, TICK).await;
    assert!(events(&h, &id, "offline_period").is_empty());

    // Ten minutes asleep: the wall clock moves, the monotonic one does not.
    h.sleep_through(Duration::from_secs(600));
    pass(&h, TICK).await;

    let periods = events(&h, &id, "offline_period");
    assert_eq!(periods.len(), 1, "{periods:?}");
    assert_eq!(periods[0]["entry"]["reason"], "asleep_or_suspended");
    assert_eq!(periods[0]["entry"]["detected_by"], "liveness_gap");
    assert!(
        periods[0]["entry"]["duration_s"].as_u64().unwrap() >= 600,
        "{periods:?}"
    );

    let skipped: Vec<_> = h
        .read_trail(&id)
        .into_iter()
        .filter(|e| e["entry"]["outcome"] == "skipped")
        .collect();
    assert!(
        !skipped.is_empty(),
        "the closes inside the gap are recorded"
    );
    assert_eq!(
        periods[0]["entry"]["missed_cycles"].as_u64().unwrap() as usize,
        skipped.len()
    );
    for record in &skipped {
        assert_eq!(record["entry"]["skip_reason"], "asleep_or_suspended");
    }

    // One summary, part 1, and the gate is open again: the Instance never left Running.
    let summaries = events(&h, &id, "summary");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0]["entry"]["part"], 1);
    assert_eq!(
        summaries[0]["entry"]["how_stopped"],
        "did not stop: computer asleep or suspended"
    );
    assert_eq!(started.snapshot().state.as_str(), "Running");
    assert!(
        !h.paths.offline_open_file(&id).exists(),
        "the open period is closed"
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_steady_instance_claims_no_offline_period() {
    let (h, started, id) = running().await;
    for _ in 0..4 {
        pass(&h, TICK).await;
    }
    assert!(events(&h, &id, "offline_period").is_empty());
    assert!(events(&h, &id, "summary").is_empty());
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_wall_clock_behind_the_last_liveness_is_unsure_not_an_offline_period() {
    let (h, started, id) = running().await;
    pass(&h, TICK).await;

    h.clock.set_wall(h.clock.now() - TimeDuration::hours(1));
    pass(&h, TICK).await;

    assert!(events(&h, &id, "offline_period").is_empty());
    assert_eq!(started.snapshot().state.as_str(), "Halted");
    let trail = serde_json::to_string(&h.read_trail(&id)).unwrap();
    assert!(
        trail.contains("clock_backwards"),
        "the halt names its cause"
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}
