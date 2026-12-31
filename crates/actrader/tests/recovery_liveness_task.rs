//! The liveness task of a running Instance (feature 014, FR-017, research R3): one line per 15 s
//! tick, one per state change, no burst for ticks missed while time is paused, and the newest
//! state-change time mirrored into `Record.last_liveness_at`. Hermetic: paused tokio time, a
//! `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::exchange::Candle;
use actrader::exchange::types::RawCandle;
use actrader::ids::InstanceId;
use actrader::instance::{Started, StopCause};
use actrader::store::{Record, read_record};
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
    // Let the timer driver wake what is due and the woken tasks run.
    tokio::time::sleep(Duration::from_millis(1)).await;
}

fn of_kind(lines: &[Value], kind: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| l["kind"] == kind)
        .cloned()
        .collect()
}

fn on_disk(h: &RecoveryHarness, id: &InstanceId) -> Record {
    read_record(&h.paths.record_file(id)).expect("the record")
}

#[tokio::test(start_paused = true)]
async fn a_running_instance_appends_one_line_per_15_second_tick() {
    let (h, started, id) = running().await;
    assert!(
        of_kind(&h.read_liveness(&id), "tick").is_empty(),
        "no tick before the first period has passed"
    );

    pass(&h, TICK - Duration::from_secs(1)).await;
    assert!(
        of_kind(&h.read_liveness(&id), "tick").is_empty(),
        "14 s is not a tick"
    );
    pass(&h, Duration::from_secs(1)).await;
    for _ in 0..2 {
        pass(&h, TICK).await;
    }

    let ticks = of_kind(&h.read_liveness(&id), "tick");
    assert_eq!(ticks.len(), 3, "{ticks:?}");
    for tick in &ticks {
        assert_eq!(tick["state"], "Running");
    }
    for pair in ticks.windows(2) {
        assert_eq!(
            pair[1]["seq"].as_u64().unwrap(),
            pair[0]["seq"].as_u64().unwrap() + 1
        );
        assert_eq!(
            pair[1]["mono_ms"].as_u64().unwrap() - pair[0]["mono_ms"].as_u64().unwrap(),
            15_000
        );
        assert_eq!(pair[1]["prev"], pair[0]["hash"], "one chain");
        assert_eq!(pair[1]["run_id"], pair[0]["run_id"]);
    }
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn ticks_missed_while_time_is_paused_are_skipped_not_burst() {
    let (h, started, id) = running().await;
    pass(&h, TICK).await;
    let before = h.read_liveness(&id).len();

    // The machine was suspended for ten minutes: forty periods in one jump.
    pass(&h, Duration::from_secs(600)).await;
    assert_eq!(
        h.read_liveness(&id).len(),
        before + 1,
        "one line, not forty"
    );

    // The cadence continues from there.
    pass(&h, TICK).await;
    assert_eq!(h.read_liveness(&id).len(), before + 2);
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn every_state_change_appends_a_line_and_the_record_mirrors_its_time() {
    let (h, started, id) = running().await;
    let lines = h.read_liveness(&id);
    let changes = of_kind(&lines, "state_change");
    let states: Vec<_> = changes.iter().map(|l| l["state"].clone()).collect();
    assert_eq!(states, ["Starting", "Running"]);
    assert_eq!(
        on_disk(&h, &id).last_liveness_at.as_deref(),
        changes.last().unwrap()["at"].as_str(),
        "the record carries the newest state change"
    );

    // Ticks live in the log only; the record is not rewritten for them.
    pass(&h, TICK).await;
    pass(&h, TICK).await;
    let lines = h.read_liveness(&id);
    assert_ne!(
        on_disk(&h, &id).last_liveness_at.as_deref(),
        lines.last().unwrap()["at"].as_str()
    );

    started.stop(StopCause::Signal).await.expect("the stop");
    let lines = h.read_liveness(&id);
    let states: Vec<_> = of_kind(&lines, "state_change")
        .iter()
        .map(|l| l["state"].clone())
        .collect();
    assert_eq!(states, ["Starting", "Running", "Stopping", "Stopped"]);
    let newest = lines.last().unwrap();
    assert_eq!(newest["kind"], "state_change");
    assert_eq!(newest["state"], "Stopped");
    assert_eq!(
        on_disk(&h, &id).last_liveness_at.as_deref(),
        newest["at"].as_str(),
        "after each state change the record equals the newest line"
    );
}

#[tokio::test(start_paused = true)]
async fn no_tick_is_written_once_the_instance_has_stopped() {
    let (h, started, id) = running().await;
    started.stop(StopCause::Signal).await.expect("the stop");
    let after_stop = h.read_liveness(&id).len();
    pass(&h, TICK * 4).await;
    assert_eq!(h.read_liveness(&id).len(), after_stop);
}
