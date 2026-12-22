//! Neutral exchange contract types (data-model.md §1). Money values are `Decimal`, times are UTC.
//! Nothing here names an exchange symbol, URL, or numeric error code.

use std::collections::BTreeSet;

use rust_decimal::{Decimal, RoundingStrategy};
use time::{Duration, OffsetDateTime};
use tokio::sync::{mpsc, oneshot};

use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
use crate::exchange::error::ExchangeError;

/// A capability whose shape is decided by a later feature (004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotYetProvided;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub exchange: Exchange,
    /// Intervals the exchange offers, restricted to those the product supports.
    pub intervals: BTreeSet<Interval>,
    /// `false` means the engine polls from the start.
    pub realtime: bool,
    pub test_environment: bool,
    pub order_types: NotYetProvided,
    pub stop_semantics: NotYetProvided,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairListing {
    pub pair: Pair,
    pub tradable_spot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeSource {
    ExchangeDefaultTier,
    /// Reserved for feature 004.
    AccountSpecific,
}

impl FeeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExchangeDefaultTier => "exchange default tier",
            Self::AccountSpecific => "account specific",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeSchedule {
    /// Fractions: 0.001 is 0.1 %.
    pub maker: Decimal,
    pub taker: Decimal,
    pub source: FeeSource,
}

/// Cached trading rules are stale after this long (FR-006).
pub const RULES_MAX_AGE: Duration = Duration::hours(24);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradingRules {
    pub pair: Pair,
    pub price_increment: Decimal,
    pub quantity_increment: Decimal,
    pub min_order_size: Decimal,
    pub max_order_size: Decimal,
    /// In quote units.
    pub min_order_value: Decimal,
    pub fees: FeeSchedule,
    /// Wall time of the last successful fetch.
    pub fetched_at: OffsetDateTime,
}

impl TradingRules {
    /// `now − fetched_at`, never negative.
    pub fn age(&self, now: OffsetDateTime) -> Duration {
        (now - self.fetched_at).max(Duration::ZERO)
    }

    /// Older than 24 hours; exactly 24 hours is still fresh.
    pub fn stale(&self, now: OffsetDateTime) -> bool {
        self.age(now) > RULES_MAX_AGE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeTime {
    pub exchange_time: OffsetDateTime,
    /// Local readings from the injected clock around the request.
    pub sent_at: OffsetDateTime,
    pub received_at: OffsetDateTime,
}

/// The fields of a candle as reported, before validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCandle {
    pub interval: Interval,
    pub open_time: OffsetDateTime,
    /// Exclusive end: `open_time + interval`.
    pub close_time: OffsetDateTime,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub closed: bool,
}

/// A validated candle. Only [`Candle::new`] builds one from outside data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candle {
    pub interval: Interval,
    pub open_time: OffsetDateTime,
    pub close_time: OffsetDateTime,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    /// Forming candles never enter indicators.
    pub closed: bool,
}

fn interval_span(interval: Interval) -> Duration {
    Duration::seconds(interval.duration().as_secs() as i64)
}

impl Candle {
    /// Enforce data-model.md `Candle`; a violation is `TemporarilyUnavailable` / `Malformed`.
    pub fn new(raw: RawCandle) -> Result<Self, ExchangeError> {
        let RawCandle {
            interval,
            open_time,
            close_time,
            open,
            high,
            low,
            close,
            volume,
            closed,
        } = raw;
        let span = interval_span(interval);
        let since_epoch = (open_time - OffsetDateTime::UNIX_EPOCH).whole_seconds();
        if open_time.nanosecond() != 0 || since_epoch.rem_euclid(span.whole_seconds()) != 0 {
            return Err(ExchangeError::malformed(format!(
                "candle open time is not on a {interval} boundary"
            )));
        }
        if close_time != open_time + span {
            return Err(ExchangeError::malformed(
                "candle close time is not one interval after its open time",
            ));
        }
        if [open, high, low, close].iter().any(|p| *p <= Decimal::ZERO) {
            return Err(ExchangeError::malformed("candle price is not positive"));
        }
        if low > open.min(close) || high < open.max(close) {
            return Err(ExchangeError::malformed(
                "candle high/low do not bound its open and close",
            ));
        }
        if volume < Decimal::ZERO {
            return Err(ExchangeError::malformed("candle volume is negative"));
        }
        Ok(Self {
            interval,
            open_time,
            close_time,
            open,
            high,
            low,
            close,
            volume,
            closed,
        })
    }
}

/// Best bid and ask at one instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookTop {
    pub bid: Decimal,
    pub ask: Decimal,
    /// `(ask − bid) / ((ask + bid) / 2)`, 8 dp half-even.
    pub spread: Decimal,
    pub received_at: OffsetDateTime,
}

impl BookTop {
    /// Both prices positive and `bid < ask` (FR-021); anything else is `Malformed`.
    pub fn new(
        bid: Decimal,
        ask: Decimal,
        received_at: OffsetDateTime,
    ) -> Result<Self, ExchangeError> {
        if bid <= Decimal::ZERO || ask <= Decimal::ZERO {
            return Err(ExchangeError::malformed("book price is not positive"));
        }
        if bid >= ask {
            return Err(ExchangeError::malformed("book is crossed or locked"));
        }
        let mid = (ask + bid) / Decimal::TWO;
        let spread =
            ((ask - bid) / mid).round_dp_with_strategy(8, RoundingStrategy::MidpointNearestEven);
        Ok(Self {
            bid,
            ask,
            spread,
            received_at,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentVolume {
    /// Base asset, from the forming candle.
    pub current_candle: Decimal,
    /// Base asset, rolling.
    pub last_24h: Decimal,
    pub received_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandleRange {
    Latest { count: u32 },
    From { start: OffsetDateTime, count: u32 },
}

impl CandleRange {
    pub fn count(self) -> u32 {
        match self {
            Self::Latest { count } | Self::From { count, .. } => count,
        }
    }
}

/// Candles ordered by open time; `closed` is set against `exchange_now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandlePage {
    pub candles: Vec<Candle>,
    pub exchange_now: OffsetDateTime,
}

/// Adapter → engine, live feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketEvent {
    Candle(Candle),
    Book(BookTop),
    Volume24h { volume: Decimal, at: OffsetDateTime },
    Connected,
    Disconnected { since: OffsetDateTime },
    RateLimited { until: OffsetDateTime },
}

/// The longest wait between two reconnect or backfill attempts.
pub const RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(60);

/// The engine's backoff policy: wait before attempt `attempt` (1-based) is 1, 2, 4, … 60 s, with
/// no jitter (one client per Instance; research M15).
pub fn reconnect_delay(attempt: u32) -> std::time::Duration {
    let exponent = attempt.saturating_sub(1).min(6);
    std::time::Duration::from_secs(1_u64 << exponent).min(RETRY_CAP)
}

/// Receiving half of a live subscription. Calling [`LiveFeed::close`] or dropping it ends the
/// connection and every reconnect attempt (US4-7).
#[derive(Debug)]
pub struct LiveFeed {
    events: mpsc::Receiver<MarketEvent>,
    cancel: Option<oneshot::Sender<()>>,
}

/// Sending half held by the adapter.
#[derive(Debug)]
pub struct FeedSender {
    events: mpsc::Sender<MarketEvent>,
    cancelled: oneshot::Receiver<()>,
}

impl LiveFeed {
    pub fn channel(buffer: usize) -> (LiveFeed, FeedSender) {
        let (events_tx, events_rx) = mpsc::channel(buffer);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        (
            LiveFeed {
                events: events_rx,
                cancel: Some(cancel_tx),
            },
            FeedSender {
                events: events_tx,
                cancelled: cancel_rx,
            },
        )
    }

    /// The next event, or `None` once the adapter ended the feed.
    pub async fn recv(&mut self) -> Option<MarketEvent> {
        self.events.recv().await
    }

    pub fn try_recv(&mut self) -> Result<MarketEvent, mpsc::error::TryRecvError> {
        self.events.try_recv()
    }

    /// Cancel the subscription; no further event is delivered.
    pub fn close(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        self.events.close();
    }
}

impl FeedSender {
    pub async fn send(&self, event: MarketEvent) -> bool {
        self.events.send(event).await.is_ok()
    }

    pub fn try_send(&self, event: MarketEvent) -> bool {
        self.events.try_send(event).is_ok()
    }

    /// True once the receiver closed or was dropped.
    pub fn is_closed(&mut self) -> bool {
        self.events.is_closed()
            || !matches!(
                self.cancelled.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            )
    }

    /// Resolves when the subscription is cancelled (explicit `close` or drop).
    pub async fn cancelled(&mut self) {
        let _ = (&mut self.cancelled).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::exchange::error::{ErrorCategory, ErrorReason};
    use time::macros::datetime;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn raw() -> RawCandle {
        RawCandle {
            interval: Interval::H1,
            open_time: datetime!(2026-12-20 16:00:00 UTC),
            close_time: datetime!(2026-12-20 17:00:00 UTC),
            open: dec("100"),
            high: dec("110"),
            low: dec("90"),
            close: dec("105"),
            volume: dec("12.5"),
            closed: true,
        }
    }

    fn assert_malformed(e: ExchangeError) {
        assert_eq!(e.category, ErrorCategory::TemporarilyUnavailable);
        assert_eq!(e.reason, Some(ErrorReason::Malformed));
    }

    #[test]
    fn a_valid_candle_is_accepted_and_closed_is_kept_as_given() {
        let c = Candle::new(raw()).unwrap();
        assert!(c.closed);
        let forming = Candle::new(RawCandle {
            closed: false,
            ..raw()
        })
        .unwrap();
        assert!(!forming.closed);
    }

    #[test]
    fn zero_volume_candle_is_accepted_and_negative_is_not() {
        assert!(
            Candle::new(RawCandle {
                volume: dec("0"),
                ..raw()
            })
            .is_ok()
        );
        assert_malformed(
            Candle::new(RawCandle {
                volume: dec("-0.1"),
                ..raw()
            })
            .unwrap_err(),
        );
    }

    #[test]
    fn every_candle_rule_violation_is_malformed() {
        let cases = [
            // open_time off the interval boundary
            RawCandle {
                open_time: datetime!(2026-12-20 16:00:01 UTC),
                close_time: datetime!(2026-12-20 17:00:01 UTC),
                ..raw()
            },
            RawCandle {
                open_time: datetime!(2026-12-20 16:30:00 UTC),
                close_time: datetime!(2026-12-20 17:30:00 UTC),
                ..raw()
            },
            RawCandle {
                open_time: datetime!(2026-12-20 16:00:00.5 UTC),
                close_time: datetime!(2026-12-20 17:00:00.5 UTC),
                ..raw()
            },
            // close_time not open_time + interval
            RawCandle {
                close_time: datetime!(2026-12-20 16:59:59 UTC),
                ..raw()
            },
            RawCandle {
                close_time: datetime!(2026-12-20 18:00:00 UTC),
                ..raw()
            },
            // non-positive prices
            RawCandle {
                open: dec("0"),
                low: dec("0"),
                ..raw()
            },
            RawCandle {
                high: dec("0"),
                ..raw()
            },
            RawCandle {
                low: dec("-1"),
                ..raw()
            },
            RawCandle {
                close: dec("0"),
                ..raw()
            },
            // high / low do not bound open and close
            RawCandle {
                low: dec("101"),
                ..raw()
            },
            RawCandle {
                low: dec("106"),
                ..raw()
            },
            RawCandle {
                high: dec("99"),
                ..raw()
            },
            RawCandle {
                high: dec("104"),
                ..raw()
            },
        ];
        for (i, c) in cases.into_iter().enumerate() {
            match Candle::new(c) {
                Ok(_) => panic!("case {i} was accepted"),
                Err(e) => assert_malformed(e),
            }
        }
    }

    #[test]
    fn daily_and_four_hour_candles_align_to_utc_boundaries() {
        let day = RawCandle {
            interval: Interval::D1,
            open_time: datetime!(2026-12-20 00:00:00 UTC),
            close_time: datetime!(2026-12-21 00:00:00 UTC),
            ..raw()
        };
        assert!(Candle::new(day).is_ok());
        let off = RawCandle {
            interval: Interval::H4,
            open_time: datetime!(2026-12-20 02:00:00 UTC),
            close_time: datetime!(2026-12-20 06:00:00 UTC),
            ..raw()
        };
        assert_malformed(Candle::new(off).unwrap_err());
    }

    #[test]
    fn book_top_rejects_crossed_locked_and_non_positive_books() {
        let at = datetime!(2026-12-20 16:00:00 UTC);
        for (bid, ask) in [
            ("10", "10"),
            ("11", "10"),
            ("0", "10"),
            ("10", "0"),
            ("-1", "10"),
        ] {
            assert_malformed(BookTop::new(dec(bid), dec(ask), at).unwrap_err());
        }
    }

    #[test]
    fn spread_is_relative_to_the_mid_at_8_dp_half_even() {
        let at = datetime!(2026-12-20 16:00:00 UTC);
        let b = BookTop::new(dec("97012.10"), dec("97012.11"), at).unwrap();
        assert_eq!(b.spread, dec("0.00000010"));
        assert_eq!(b.received_at, at);
        // (101 − 99) / 100 = 0.02
        let b = BookTop::new(dec("99"), dec("101"), at).unwrap();
        assert_eq!(b.spread, dec("0.02"));
        assert!(b.spread.scale() <= 8);
        // 1 / 3 = 0.33333333 (rounded to 8 dp)
        let b = BookTop::new(dec("2.5"), dec("3.5"), at).unwrap();
        assert_eq!(b.spread, dec("0.33333333"));
    }

    #[test]
    fn spread_ties_round_to_even() {
        let at = datetime!(2026-12-20 16:00:00 UTC);
        // (ask − bid) / mid = 0.000000125 exactly: bid 1999.9999, ask 2000.0001 -> use direct case:
        // mid = 4, diff = 0.0000005 -> 0.000000125 -> tie at 8 dp rounds to 0.00000012
        let b = BookTop::new(dec("3.99999975"), dec("4.00000025"), at).unwrap();
        assert_eq!(b.spread, dec("0.00000012"));
    }

    #[test]
    fn rules_age_and_staleness_follow_the_injected_clock() {
        let fetched = datetime!(2026-12-20 00:00:00 UTC);
        let clock = ManualClock::new(fetched);
        let rules = TradingRules {
            pair: "BTC/USDT".parse().unwrap(),
            price_increment: dec("0.01"),
            quantity_increment: dec("0.00001"),
            min_order_size: dec("0.00001"),
            max_order_size: dec("9000"),
            min_order_value: dec("5"),
            fees: FeeSchedule {
                maker: dec("0.001"),
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: fetched,
        };
        assert_eq!(rules.age(clock.now()), Duration::ZERO);
        assert!(!rules.stale(clock.now()));

        clock.advance(std::time::Duration::from_secs(24 * 3600));
        assert_eq!(rules.age(clock.now()), Duration::hours(24));
        assert!(!rules.stale(clock.now()), "exactly 24 h is not stale");

        clock.advance(std::time::Duration::from_secs(1));
        assert!(rules.stale(clock.now()), "24 h + 1 s is stale");

        // a wall clock set before the fetch does not produce a negative age
        clock.set_wall(fetched - Duration::hours(1));
        assert_eq!(rules.age(clock.now()), Duration::ZERO);
    }

    #[tokio::test]
    async fn live_feed_close_cancels_the_sender_and_stops_delivery() {
        let (mut feed, mut tx) = LiveFeed::channel(4);
        assert!(tx.try_send(MarketEvent::Connected));
        assert_eq!(feed.recv().await, Some(MarketEvent::Connected));
        assert!(!tx.is_closed());
        feed.close();
        tx.cancelled().await;
        assert!(tx.is_closed());
        assert!(!tx.try_send(MarketEvent::Connected));
    }

    #[tokio::test]
    async fn dropping_the_live_feed_cancels_the_sender() {
        let (feed, mut tx) = LiveFeed::channel(4);
        drop(feed);
        tx.cancelled().await;
        assert!(tx.is_closed());
    }
}
