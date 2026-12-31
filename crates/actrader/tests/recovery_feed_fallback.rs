//! US4 scenario 5 (feature 014, EC-5.1): the live stream drops while polling still works. The
//! candles are backfilled and no offline period is claimed. Hermetic: paused tokio time,
//! `ManualClock`, `FakeExchange` with a real-time feed that is closed, a tempdir home.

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

#[tokio::test(start_paused = true)]
async fn a_dropped_stream_with_working_polling_claims_no_offline_period() {
    let (h, started, id) = running().await;
    polling(&h).await;
    for _ in 0..12 {
        pass(&h, TICK).await;
    }
    assert!(
        events(&h, &id, "offline_period").is_empty(),
        "no offline period is claimed while polling works: {:?}",
        events(&h, &id, "offline_period")
    );
    assert!(!h.paths.offline_open_file(&id).exists());
    assert_eq!(started.snapshot().state.as_str(), "Running");
    started.stop(StopCause::Signal).await.expect("the stop");
}
