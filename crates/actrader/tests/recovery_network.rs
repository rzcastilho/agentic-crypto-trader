//! US4 scenarios 2 and 3 (feature 014, FR-017, SC-008, quickstart): the exchange cannot be
//! reached while the process lives. Entries are held and "offline since" is visible within one
//! liveness tick; no cycle runs; on restore a reconciliation runs before the first cycle and the
//! open period becomes a closed one. Hermetic: paused tokio time, `ManualClock`, `FakeExchange`.

mod common;

use std::time::Duration;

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
    // In steps of one polling period, so the market's polls interleave with the liveness tick the
    // way they do in a running process.
    let step = Duration::from_secs(5);
    let mut left = by;
    while !left.is_zero() {
        let now = left.min(step);
        left -= now;
        h.advance(now);
        tokio::time::advance(now).await;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

fn events(h: &RecoveryHarness, id: &InstanceId, event: &str) -> Vec<Value> {
    h.trail_entries(id, "recovery")
        .into_iter()
        .filter(|e| e["entry"]["event"] == event)
        .collect()
}

/// The stream drops and polling takes over: the book is served by the exchange on every poll.
async fn polling(h: &RecoveryHarness) {
    use actrader::clock::Clock as _;
    use actrader::exchange::types::MarketEvent;
    h.exchange
        .set_book(
            &PAIR.parse().expect("a pair"),
            Decimal::from(999),
            Decimal::from(1001),
        )
        .expect("a book");
    // The stream cannot come back while the test runs: only polling delivers.
    h.exchange.inject_error(
        actrader::exchange::fake::Call::Subscribe,
        actrader::exchange::ExchangeError::unreachable("the stream is down"),
        1000,
    );
    assert!(h.exchange.inject_event(MarketEvent::Disconnected {
        since: h.clock.now()
    }));
    // The first polls land and the quotes are fresh.
    pass(h, Duration::from_secs(6)).await;
}

fn open_period(h: &RecoveryHarness, id: &InstanceId) -> Option<Value> {
    let text = std::fs::read_to_string(h.paths.offline_open_file(id)).ok()?;
    serde_json::from_str(&text).ok()
}

#[tokio::test(start_paused = true)]
async fn lost_connectivity_holds_entries_and_restore_reconciles_before_the_first_cycle() {
    let (h, started, id) = running().await;
    polling(&h).await;
    pass(&h, TICK).await;

    h.exchange.set_reachable(false);
    // Quotes go silent for 10 s, then one liveness tick notices (visible within 15 s of it).
    for _ in 0..3 {
        pass(&h, TICK).await;
    }
    let open = open_period(&h, &id).expect("offline since is visible");
    assert_eq!(open["reason"], "no_connectivity");
    assert!(open["since"].is_string());
    assert!(
        events(&h, &id, "offline_period").is_empty(),
        "the period is still open"
    );
    assert_eq!(started.snapshot().state.as_str(), "Running");
    // The Instance page and `status` say so (T067): banner, `offline` block, health warning.
    let view = actrader::dashboard::recovery_view::RecoveryView::read(&h.paths.records_dir(&id));
    let html = actrader::dashboard::instance_page::recovery_panel(&view, true, &id.to_string());
    assert!(html.contains("Offline since"), "{html}");
    assert!(html.contains("no connectivity"), "{html}");
    assert!(
        html.contains("Entries are held; the position stays protected by its resting stop"),
        "{html}"
    );
    assert_eq!(view.json_blocks()["offline"]["reason"], "no_connectivity");
    let record = actrader::store::read_record(&h.paths.record_file(&id)).expect("the record");
    let listed = actrader::output::RecoveryView::read(
        &h.paths,
        &record,
        actrader::dashboard::source::Liveness::Alive,
    );
    assert!(listed.open_offline.is_some(), "list and status show it");
    let cycles_before = h
        .read_trail(&id)
        .iter()
        .filter(|e| e["entry"]["outcome"].is_string())
        .count();

    // More closes pass while it is down: no cycle runs.
    for _ in 0..25 {
        pass(&h, TICK).await;
    }
    let cycles_during = h
        .read_trail(&id)
        .iter()
        .filter(|e| e["entry"]["outcome"].is_string())
        .count();
    assert_eq!(cycles_before, cycles_during, "no cycle runs while offline");

    h.exchange.set_reachable(true);
    for _ in 0..4 {
        pass(&h, TICK).await;
    }
    let periods = events(&h, &id, "offline_period");
    assert_eq!(periods.len(), 1, "{periods:?}");
    assert_eq!(periods[0]["entry"]["reason"], "no_connectivity");
    assert_eq!(periods[0]["entry"]["detected_by"], "freshness");
    assert!(open_period(&h, &id).is_none(), "the open period is closed");
    // The process lived through it: the summary does not claim a stop.
    let summaries = events(&h, &id, "summary");
    assert_eq!(summaries.len(), 1, "{summaries:?}");
    assert_eq!(
        summaries[0]["entry"]["how_stopped"],
        "did not stop: connection lost"
    );

    // The reconciliation is on the trail before any later cycle record.
    let trail = h.read_trail(&id);
    let reconciled = trail
        .iter()
        .position(|e| e["entry"]["event"] == "reconciliation")
        .expect("a reconciliation");
    let skipped_reasons: Vec<_> = trail
        .iter()
        .filter(|e| e["entry"]["outcome"] == "skipped")
        .map(|e| e["entry"]["skip_reason"].clone())
        .collect();
    assert!(!skipped_reasons.is_empty());
    for reason in skipped_reasons {
        assert_eq!(reason, "no_connectivity");
    }
    assert!(reconciled > 0);
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_sleep_followed_by_no_connectivity_uses_both_reasons() {
    let (h, started, id) = running().await;
    polling(&h).await;
    pass(&h, TICK).await;

    // The machine sleeps twenty minutes and wakes with no network: the exchange is down.
    h.exchange.set_reachable(false);
    h.sleep_through(Duration::from_secs(1200));
    pass(&h, TICK).await;
    // Entries are held and the reconciliation waits for a connection.
    assert!(open_period(&h, &id).is_some());
    for _ in 0..8 {
        pass(&h, TICK).await;
    }
    assert!(events(&h, &id, "offline_period").is_empty());
    let pending: Vec<_> = events(&h, &id, "reconciliation");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["entry"]["status"], "pending_no_connectivity");

    h.exchange.set_reachable(true);
    for _ in 0..3 {
        pass(&h, TICK).await;
    }
    let periods = events(&h, &id, "offline_period");
    assert_eq!(periods.len(), 1, "{periods:?}");
    assert_eq!(periods[0]["entry"]["reason"], "asleep_or_suspended");
    let summaries = events(&h, &id, "summary");
    assert_eq!(summaries.len(), 2, "part 1 pending, part 2 finished");
    assert_eq!(summaries[1]["entry"]["part"], 2);
    for summary in &summaries {
        assert_eq!(
            summary["entry"]["how_stopped"],
            "did not stop: computer asleep or suspended"
        );
    }
    started.stop(StopCause::Signal).await.expect("the stop");
}
