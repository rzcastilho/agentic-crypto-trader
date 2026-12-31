//! US6 1, 3 (feature 014, quickstart; FR-020, SC-009): when one Instance of several dies, the
//! others notice. Exactly one Warning names the failed Instance and when it went quiet, however
//! many siblings run, no later than 30 s after the silence threshold; it clears with a recovery
//! notice when the Instance runs again or is superseded; and raising it changes nothing in the
//! failed Instance or in the siblings. Hermetic: paused tokio time, `ManualClock`,
//! `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::exchange::Candle;
use actrader::exchange::types::RawCandle;
use actrader::ids::InstanceId;
use actrader::instance::{Started, StopCause};
use actrader::store::read_record;
use common::recovery::{PAIR, RecoveryHarness, START};
use rust_decimal::Decimal;
use serde_json::Value;

/// Closed candles of `interval` up to `START`.
fn history(interval: Interval) -> Vec<Candle> {
    let step = time::Duration::seconds(i64::try_from(interval.duration().as_secs()).unwrap());
    (-100..=0)
        .map(|n| {
            let open_time = START + step * (n - 1);
            let price = Decimal::from(1000 + n);
            Candle::new(RawCandle {
                interval,
                open_time,
                close_time: open_time + step,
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

fn config(interval: Interval) -> ResolvedConfig {
    ResolvedConfig::with_defaults(PAIR.parse().expect("a pair"), interval)
}

/// One more Instance of the harness data directory, trading `interval`.
async fn start(h: &RecoveryHarness, interval: Interval) -> Started {
    h.exchange
        .set_history(&PAIR.parse().expect("a pair"), interval, history(interval));
    h.restart_with(&config(interval))
        .await
        .expect("the Instance starts")
}

/// Time passes for the wall clock, the monotonic clock and tokio's paused clock alike.
async fn pass(h: &RecoveryHarness, by: Duration) {
    h.advance(by);
    tokio::time::advance(by).await;
    // Let the timers due and the tasks they wake run (the file work is blocking).
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
}

const STOPPED: &str = "instance_stopped_unexpectedly";

fn of_type(entries: Vec<Value>, alert_type: &str) -> Vec<Value> {
    entries
        .into_iter()
        .filter(|e| e["body"]["alert_type"] == alert_type)
        .collect()
}

/// The `alert_raised` entries about a failed Instance, by body.
fn raised(h: &RecoveryHarness) -> Vec<Value> {
    of_type(h.account_entries("alert_raised"), STOPPED)
        .into_iter()
        .map(|e| e["body"].clone())
        .collect()
}

/// The `alert_cleared` entries of every `instance_stopped_unexpectedly` alert.
fn cleared(h: &RecoveryHarness) -> Vec<Value> {
    let ids: Vec<Value> = raised(h).iter().map(|b| b["alert_id"].clone()).collect();
    h.account_entries("alert_cleared")
        .into_iter()
        .map(|e| e["body"].clone())
        .filter(|b| ids.contains(&b["alert_id"]))
        .collect()
}

fn bytes(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn one_warning_names_the_failed_instance_within_thirty_seconds_of_the_threshold() {
    let h = RecoveryHarness::new();
    let a = start(&h, Interval::M5).await;
    let b = start(&h, Interval::M15).await;
    let failing = start(&h, Interval::H1).await;
    let (a_id, b_id) = (a.snapshot().id, b.snapshot().id);
    let failed: InstanceId = h.kill_started(failing).await;
    assert!(
        raised(&h).is_empty(),
        "nothing is wrong while all are alive"
    );

    let record_before = bytes(&h.paths.record_file(&failed));
    let trail_before = bytes(&h.paths.trail_file(&failed));
    let siblings_before = (
        read_record(&h.paths.record_file(&a_id))
            .unwrap()
            .transitions,
        read_record(&h.paths.record_file(&b_id))
            .unwrap()
            .transitions,
    );
    let last_alive = h
        .read_liveness(&failed)
        .last()
        .map(|line| line["at"].as_str().unwrap().to_owned())
        .expect("a liveness line");

    // The silence threshold is 30 s; the Warning follows within 30 s more (SC-009).
    let killed_at = START;
    let mut raised_after = None;
    for step in 1..=18u64 {
        pass(&h, Duration::from_secs(5)).await;
        if raised_after.is_none() && !raised(&h).is_empty() {
            raised_after = Some(5 * step);
        }
    }
    let after = raised_after.expect("the Warning is raised");
    assert!(after > 30, "not before 30 s of silence, was {after} s");
    assert!(
        after <= 60,
        "no later than 30 s after the threshold, was {after} s"
    );
    let _ = killed_at;

    // Three Instances run (two judge the failed one), and one alert exists.
    let found = raised(&h);
    assert_eq!(found.len(), 1, "{found:?}");
    let alert = &found[0];
    assert_eq!(alert["severity"], "warning");
    assert_eq!(alert["scope"], "account");
    assert_eq!(alert["subject"], failed.to_string());
    assert_eq!(alert["description"]["instance"], failed.to_string());
    assert_eq!(alert["description"]["offline_since"], last_alive);
    assert!(
        alert["link"]
            .as_str()
            .is_some_and(|l| l.ends_with(&failed.to_string()))
    );

    // The alert changes nothing in the failed Instance, and no sibling was disturbed.
    assert_eq!(bytes(&h.paths.record_file(&failed)), record_before);
    assert_eq!(bytes(&h.paths.trail_file(&failed)), trail_before);
    assert_eq!(
        siblings_before,
        (
            read_record(&h.paths.record_file(&a_id))
                .unwrap()
                .transitions,
            read_record(&h.paths.record_file(&b_id))
                .unwrap()
                .transitions,
        )
    );
    assert!(cleared(&h).is_empty(), "still stopped, so still raised");

    a.stop(StopCause::Signal).await.expect("the stop");
    b.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn the_warning_clears_when_the_instance_runs_again() {
    let h = RecoveryHarness::new();
    let sibling = start(&h, Interval::M15).await;
    let failing = start(&h, Interval::M5).await;
    let failed = h.kill_started(failing).await;
    for _ in 0..14 {
        pass(&h, Duration::from_secs(5)).await;
    }
    assert_eq!(raised(&h).len(), 1);
    assert!(cleared(&h).is_empty());

    // Start again: the same key resumes the same Instance, so its lock is held again.
    h.exchange
        .set_history(&PAIR.parse().unwrap(), Interval::M5, history(Interval::M5));
    let again = h
        .restart_with(&config(Interval::M5))
        .await
        .expect("it resumes");
    assert_eq!(again.snapshot().id, failed);
    for _ in 0..8 {
        pass(&h, Duration::from_secs(5)).await;
    }
    let ended = cleared(&h);
    assert_eq!(ended.len(), 1, "cleared once: {ended:?}");
    assert_eq!(ended[0]["reason"], "condition_absent");
    assert_eq!(raised(&h).len(), 1, "and not raised again");

    again.stop(StopCause::Signal).await.expect("the stop");
    sibling.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn the_warning_clears_when_the_instance_is_superseded() {
    let h = RecoveryHarness::new();
    let sibling = start(&h, Interval::M15).await;
    let failing = start(&h, Interval::M5).await;
    let failed = h.kill_started(failing).await;
    for _ in 0..14 {
        pass(&h, Duration::from_secs(5)).await;
    }
    assert_eq!(raised(&h).len(), 1);

    h.exchange
        .set_history(&PAIR.parse().unwrap(), Interval::M5, history(Interval::M5));
    let (fresh, _) = h.start_with(&["--fresh"], "").await;
    let fresh = fresh.expect("a fresh start");
    assert_ne!(fresh.snapshot().id, failed);
    assert_eq!(
        read_record(&h.paths.record_file(&failed))
            .unwrap()
            .superseded_by,
        Some(fresh.snapshot().id)
    );
    for _ in 0..8 {
        pass(&h, Duration::from_secs(5)).await;
    }
    assert_eq!(cleared(&h).len(), 1, "cleared when superseded");
    assert_eq!(raised(&h).len(), 1, "and not raised again");

    fresh.stop(StopCause::Signal).await.expect("the stop");
    sibling.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_normal_stop_raises_nothing() {
    let h = RecoveryHarness::new();
    let sibling = start(&h, Interval::M15).await;
    let other = start(&h, Interval::M5).await;
    other
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    for _ in 0..18 {
        pass(&h, Duration::from_secs(5)).await;
    }
    assert!(raised(&h).is_empty(), "{:?}", raised(&h));
    sibling.stop(StopCause::Signal).await.expect("the stop");
}
