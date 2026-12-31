//! Freshness of the live data (data-model.md `Freshness`): when each kind of data last arrived.
//! The wall reading is what the Operator sees; ages are measured on the monotonic clock so a
//! wall-clock step cannot make data look new or old (FR-019).

use std::collections::BTreeSet;
use std::time::Duration;

use time::OffsetDateTime;

use crate::domain::interval::Interval;
use crate::exchange::{ExchangeError, ExchangeTime};
use crate::market::snapshot::BlockingReasonView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DataKind {
    BidAsk,
    Candles,
    Volume,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Freshness {
    pub last_received_wall: Option<OffsetDateTime>,
    pub last_received_mono: Option<Duration>,
}

impl Freshness {
    pub fn record(&mut self, wall: OffsetDateTime, mono: Duration) {
        self.last_received_wall = Some(wall);
        self.last_received_mono = Some(mono);
    }

    /// Time since the last receipt on the monotonic clock; `None` when nothing was received.
    pub fn age(&self, mono: Duration) -> Option<Duration> {
        self.last_received_mono.map(|m| mono.saturating_sub(m))
    }
}

/// One [`Freshness`] per [`DataKind`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FreshnessSet {
    bid_ask: Freshness,
    candles: Freshness,
    volume: Freshness,
}

impl FreshnessSet {
    pub fn get(&self, kind: DataKind) -> &Freshness {
        match kind {
            DataKind::BidAsk => &self.bid_ask,
            DataKind::Candles => &self.candles,
            DataKind::Volume => &self.volume,
        }
    }

    pub fn record(&mut self, kind: DataKind, wall: OffsetDateTime, mono: Duration) {
        match kind {
            DataKind::BidAsk => &mut self.bid_ask,
            DataKind::Candles => &mut self.candles,
            DataKind::Volume => &mut self.volume,
        }
        .record(wall, mono);
    }
}

/// Bid/ask older than this is stale (research M15).
pub const BID_ASK_STALE_AFTER: Duration = Duration::from_secs(10);

/// A candle that has not shown up this long after it should have closed is missed (research M15).
pub const CANDLE_GRACE: Duration = Duration::from_secs(10);

/// Wait before attempt `attempt` (1-based): 1, 2, 4, … 60 s, no jitter (research M15).
pub use crate::exchange::types::reconnect_delay as retry_delay;

/// How the data reaches the state (data-model.md `FeedState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedState {
    Live,
    /// The connection is down: the adapter keeps retrying while the data is polled.
    ReconnectingPolling {
        attempt: u32,
        next_retry_at: OffsetDateTime,
    },
    /// The exchange has no real-time data, or it could not be reached at the start.
    PollingOnly,
}

impl FeedState {
    /// `Live --disconnect--> ReconnectingPolling(1)`; each further failure adds one attempt.
    pub fn disconnected(self, now: OffsetDateTime) -> Self {
        let attempt = match self {
            Self::ReconnectingPolling { attempt, .. } => attempt.saturating_add(1),
            Self::Live | Self::PollingOnly => 1,
        };
        let wait = retry_delay(attempt);
        Self::ReconnectingPolling {
            attempt,
            next_retry_at: now + time::Duration::seconds(wait.as_secs() as i64),
        }
    }
}

/// Why the data cannot be trusted right now (data-model.md `Staleness.reasons`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StaleReason {
    NoDataYet,
    BidAskOlderThan10s,
    CandleMissed,
    SeriesGap,
    PairNotTrading,
}

/// What the evaluation looks at; every reason is decided on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleInputs {
    /// Monotonic age of the last bid/ask; `None` before the first one.
    pub bid_ask_age: Option<Duration>,
    pub candle_missed: bool,
    pub series_gap: bool,
    pub pair_trading: bool,
}

pub fn evaluate(inputs: StaleInputs) -> BTreeSet<StaleReason> {
    let mut reasons = BTreeSet::new();
    match inputs.bid_ask_age {
        None => {
            reasons.insert(StaleReason::NoDataYet);
        }
        Some(age) if age > BID_ASK_STALE_AFTER => {
            reasons.insert(StaleReason::BidAskOlderThan10s);
        }
        Some(_) => {}
    }
    if inputs.candle_missed {
        reasons.insert(StaleReason::CandleMissed);
    }
    if inputs.series_gap {
        reasons.insert(StaleReason::SeriesGap);
    }
    if !inputs.pair_trading {
        reasons.insert(StaleReason::PairNotTrading);
    }
    reasons
}

/// Whether the data says the exchange cannot be reached (FR-017, research R4): quotes that were
/// flowing have been silent past the tolerance although the process kept running. A stream that
/// dropped while polling still delivers leaves the quotes fresh, so it is not lost connectivity.
pub fn connectivity_lost(reasons: &BTreeSet<StaleReason>) -> bool {
    reasons.contains(&StaleReason::BidAskOlderThan10s)
}

/// [`connectivity_lost`] on the snapshot's reasons.
pub fn connectivity_lost_in(view: &crate::market::snapshot::StaleView) -> bool {
    view.reasons
        .contains(&crate::market::snapshot::StaleReasonView::BidAskOlderThan10s)
}

/// Whether the newest closed candle of `interval` is overdue at `exchange_now`: the candle that
/// should have closed at the last boundary is absent more than [`CANDLE_GRACE`] after it.
pub fn candle_missed(
    interval: Interval,
    last_closed_open: Option<OffsetDateTime>,
    exchange_now: OffsetDateTime,
) -> bool {
    let Some(last) = last_closed_open else {
        return false;
    };
    let span = interval.duration().as_secs() as i64;
    let now = exchange_now.unix_timestamp();
    let boundary = now - now.rem_euclid(span);
    if now - boundary <= CANDLE_GRACE.as_secs() as i64 {
        return false;
    }
    last.unix_timestamp() < boundary - span
}

/// The machine clock may differ from the exchange's by this much before entries are blocked
/// (data-model.md `ClockCheck.blocking`, FR-025).
pub const CLOCK_TOLERANCE_MS: i64 = 1_000;

/// The offset is measured again this often (research M16).
pub const CLOCK_CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// How far the machine clock is from the exchange's (data-model.md `ClockCheck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockCheck {
    /// Exchange time minus the machine's, in milliseconds; `None` is "unknown" and blocks.
    pub offset_ms: Option<i64>,
    /// When the latest check finished, whether or not it got an answer; `None` before the first.
    pub checked_at: Option<OffsetDateTime>,
}

impl ClockCheck {
    /// Fold in the answer to an exchange-time request received at `checked_at`. A failed request
    /// leaves the offset unknown until the next one succeeds.
    pub fn record(result: Result<ExchangeTime, ExchangeError>, checked_at: OffsetDateTime) -> Self {
        Self {
            offset_ms: result.ok().map(|t| offset_ms(&t)),
            checked_at: Some(checked_at),
        }
    }

    pub fn blocking(&self) -> bool {
        self.offset_ms
            .is_none_or(|ms| ms.unsigned_abs() > CLOCK_TOLERANCE_MS.unsigned_abs())
    }
}

/// The exchange's time minus the machine's, where the machine's time is taken as the midpoint of
/// sending the request and receiving the answer, so the trip itself does not count as drift.
pub fn offset_ms(time: &ExchangeTime) -> i64 {
    let trip = time.received_at - time.sent_at;
    let midpoint = time.sent_at + trip / 2_i32;
    i64::try_from((time.exchange_time - midpoint).whole_milliseconds()).unwrap_or(i64::MAX)
}

/// Whether entries must wait, and why (data-model.md `BlockingConditions`). Exposed, not
/// enforced here (FR-024).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingConditions {
    pub reasons: Vec<BlockingReasonView>,
}

impl BlockingConditions {
    pub fn evaluate(stale: bool, clock: &ClockCheck, warm_up_complete: bool) -> Self {
        let mut reasons = Vec::new();
        if stale {
            reasons.push(BlockingReasonView::DataStale);
        }
        match clock.offset_ms {
            None => reasons.push(BlockingReasonView::ClockUnknown),
            Some(_) if clock.blocking() => reasons.push(BlockingReasonView::ClockBeyondTolerance),
            Some(_) => {}
        }
        if !warm_up_complete {
            reasons.push(BlockingReasonView::InsufficientHistory);
        }
        Self { reasons }
    }

    pub fn entries_blocked(&self) -> bool {
        !self.reasons.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn age_is_measured_on_the_monotonic_clock_and_kinds_are_independent() {
        let mut set = FreshnessSet::default();
        assert_eq!(set.get(DataKind::BidAsk).age(Duration::from_secs(9)), None);
        let wall = datetime!(2026-12-20 12:00:00 UTC);
        set.record(DataKind::BidAsk, wall, Duration::from_secs(3));
        let fresh = set.get(DataKind::BidAsk);
        assert_eq!(fresh.last_received_wall, Some(wall));
        assert_eq!(
            fresh.age(Duration::from_secs(10)),
            Some(Duration::from_secs(7))
        );
        assert_eq!(set.get(DataKind::Candles).last_received_wall, None);
        assert_eq!(set.get(DataKind::Volume).age(Duration::from_secs(10)), None);
    }

    fn inputs() -> StaleInputs {
        StaleInputs {
            bid_ask_age: Some(Duration::from_secs(1)),
            candle_missed: false,
            series_gap: false,
            pair_trading: true,
        }
    }

    #[test]
    fn bid_ask_is_stale_only_after_ten_seconds() {
        let at = |secs| {
            evaluate(StaleInputs {
                bid_ask_age: Some(Duration::from_millis(secs)),
                ..inputs()
            })
        };
        assert!(at(10_000).is_empty());
        assert_eq!(
            at(10_001),
            BTreeSet::from([StaleReason::BidAskOlderThan10s])
        );
        let none = evaluate(StaleInputs {
            bid_ask_age: None,
            ..inputs()
        });
        assert_eq!(none, BTreeSet::from([StaleReason::NoDataYet]));
    }

    #[test]
    fn every_reason_is_set_and_cleared_independently() {
        let all = evaluate(StaleInputs {
            bid_ask_age: Some(Duration::from_secs(11)),
            candle_missed: true,
            series_gap: true,
            pair_trading: false,
        });
        assert_eq!(all.len(), 4);
        let one = evaluate(StaleInputs {
            series_gap: true,
            ..inputs()
        });
        assert_eq!(one, BTreeSet::from([StaleReason::SeriesGap]));
    }

    #[test]
    fn reconnect_delays_double_to_a_sixty_second_cap() {
        let secs: Vec<u64> = (1..=9).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(retry_delay(u32::MAX).as_secs(), 60);
    }

    #[test]
    fn feed_state_counts_attempts_and_names_the_next_try() {
        let t = datetime!(2026-12-20 12:00:00 UTC);
        let first = FeedState::Live.disconnected(t);
        assert_eq!(
            first,
            FeedState::ReconnectingPolling {
                attempt: 1,
                next_retry_at: t + time::Duration::seconds(1)
            }
        );
        let third = first.disconnected(t).disconnected(t);
        assert_eq!(
            third,
            FeedState::ReconnectingPolling {
                attempt: 3,
                next_retry_at: t + time::Duration::seconds(4)
            }
        );
    }

    #[test]
    fn a_candle_is_missed_ten_seconds_after_it_should_have_closed() {
        let open = |t: OffsetDateTime| Some(t);
        let last = datetime!(2026-12-20 11:00:00 UTC); // closed 12:00:00
        let h1 = Interval::H1;
        // The 12:00 candle (open 11:00) is the newest that must exist from 12:00 on.
        assert!(!candle_missed(
            h1,
            open(last),
            datetime!(2026-12-20 12:30:00 UTC)
        ));
        // The 13:00 boundary passes: the 12:00-open candle is due.
        assert!(!candle_missed(
            h1,
            open(last),
            datetime!(2026-12-20 12:59:59 UTC)
        ));
        assert!(!candle_missed(
            h1,
            open(last),
            datetime!(2026-12-20 13:00:10 UTC)
        ));
        assert!(candle_missed(
            h1,
            open(last),
            datetime!(2026-12-20 13:00:11 UTC)
        ));
        let fresh = datetime!(2026-12-20 12:00:00 UTC);
        assert!(!candle_missed(
            h1,
            open(fresh),
            datetime!(2026-12-20 13:05:00 UTC)
        ));
        assert!(!candle_missed(h1, None, datetime!(2026-12-20 13:05:00 UTC)));
    }

    fn answer(offset_ms: i64, trip_ms: i64) -> ExchangeTime {
        let sent_at = datetime!(2026-12-20 12:00:00 UTC);
        let received_at = sent_at + time::Duration::milliseconds(trip_ms);
        ExchangeTime {
            exchange_time: sent_at + time::Duration::milliseconds(trip_ms / 2 + offset_ms),
            sent_at,
            received_at,
        }
    }

    fn checked(offset_ms: i64) -> ClockCheck {
        ClockCheck::record(Ok(answer(offset_ms, 0)), datetime!(2026-12-20 12:00:00 UTC))
    }

    #[test]
    fn the_clock_is_flagged_only_beyond_one_second_either_way() {
        assert!(checked(1500).blocking());
        assert!(checked(-1_500).blocking());
        assert!(
            !checked(1000).blocking(),
            "exactly 1.0 s is within tolerance"
        );
        assert!(!checked(-1_000).blocking());
        assert!(checked(1001).blocking());
        assert!(!checked(900).blocking());
        assert!(!checked(0).blocking());
    }

    #[test]
    fn a_flag_clears_when_a_later_check_is_back_inside_tolerance() {
        let first = checked(1500);
        assert!(first.blocking());
        let later = ClockCheck::record(Ok(answer(400, 0)), datetime!(2026-12-20 12:05:00 UTC));
        assert_eq!(later.offset_ms, Some(400));
        assert!(!later.blocking());
        assert_eq!(later.checked_at, Some(datetime!(2026-12-20 12:05:00 UTC)));
    }

    #[test]
    fn a_failed_fetch_is_unknown_and_blocking() {
        let at = datetime!(2026-12-20 12:00:00 UTC);
        let failed = ClockCheck::record(
            Err(ExchangeError::new(
                crate::exchange::ErrorCategory::TemporarilyUnavailable,
                "down",
            )),
            at,
        );
        assert_eq!(failed.offset_ms, None);
        assert!(failed.blocking());
        assert_eq!(failed.checked_at, Some(at));
        assert!(ClockCheck::default().blocking(), "never checked blocks too");
    }

    #[test]
    fn the_offset_is_measured_from_the_midpoint_of_the_round_trip() {
        // Machine reads 12:00:00.000 on sending and 12:00:00.400 on receipt; the exchange says
        // 12:00:01.700, so the machine's time at the exchange was 12:00:00.200: 1500 ms apart.
        let t = ExchangeTime {
            exchange_time: datetime!(2026-12-20 12:00:01.700 UTC),
            sent_at: datetime!(2026-12-20 12:00:00.000 UTC),
            received_at: datetime!(2026-12-20 12:00:00.400 UTC),
        };
        assert_eq!(offset_ms(&t), 1500);
        let behind = ExchangeTime {
            exchange_time: datetime!(2026-12-20 11:59:59.500 UTC),
            ..t
        };
        assert_eq!(offset_ms(&behind), -700);
    }

    #[test]
    fn the_check_is_repeated_every_five_minutes() {
        assert_eq!(CLOCK_CHECK_EVERY, Duration::from_secs(300));
    }

    #[test]
    fn entries_are_blocked_by_stale_data_clock_or_missing_history() {
        let ok = checked(0);
        assert!(!BlockingConditions::evaluate(false, &ok, true).entries_blocked());
        let reasons = |stale, clock: &ClockCheck, complete| {
            BlockingConditions::evaluate(stale, clock, complete).reasons
        };
        assert_eq!(reasons(true, &ok, true), [BlockingReasonView::DataStale]);
        assert_eq!(
            reasons(false, &checked(1500), true),
            [BlockingReasonView::ClockBeyondTolerance]
        );
        assert_eq!(
            reasons(false, &ClockCheck::default(), true),
            [BlockingReasonView::ClockUnknown]
        );
        assert_eq!(
            reasons(false, &ok, false),
            [BlockingReasonView::InsufficientHistory]
        );
        assert_eq!(
            reasons(true, &checked(-2_000), false),
            [
                BlockingReasonView::DataStale,
                BlockingReasonView::ClockBeyondTolerance,
                BlockingReasonView::InsufficientHistory
            ]
        );
    }
}
