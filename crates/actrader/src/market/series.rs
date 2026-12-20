//! Candle series for one pair and interval (data-model.md `CandleSeries`, research M11).
//!
//! Closed candles are strictly increasing by open time with no duplicates, capped at 1,000. The
//! forming candle is kept apart and never enters the closed list or any indicator.

use std::collections::VecDeque;

use time::{Duration, OffsetDateTime};

use crate::domain::interval::Interval;
use crate::exchange::types::Candle;

/// Most closed candles kept per series.
pub const MAX_CLOSED: usize = 1_000;

/// A run of missing candles, given by the open times of its first and last missing candle
/// (inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GapRange {
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
}

impl GapRange {
    /// How many candles of `interval` are missing.
    pub fn missing(&self, interval: Interval) -> u32 {
        let steps = (self.to - self.from).whole_seconds() / span(interval).whole_seconds();
        u32::try_from(steps + 1).unwrap_or(u32::MAX)
    }

    fn covers(&self, other: &GapRange) -> bool {
        self.from <= other.from && self.to >= other.to
    }
}

fn span(interval: Interval) -> Duration {
    Duration::seconds(interval.duration().as_secs() as i64)
}

/// What an insert did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// Newer than every closed candle.
    Appended,
    /// Older than the newest closed candle and not yet present.
    Inserted,
    /// Same open time, identical values: nothing changed.
    Ignored,
    /// Same open time, different values (a late correction).
    Replaced,
    /// Not a closed candle of this series' interval: nothing changed.
    Rejected,
}

impl InsertOutcome {
    /// Indicators for this series must be recomputed from the closed candles.
    pub fn changes_closed(self) -> bool {
        matches!(self, Self::Appended | Self::Inserted | Self::Replaced)
    }

    /// The change touched history rather than extending it, so every indicator is affected.
    pub fn requires_recompute(self) -> bool {
        matches!(self, Self::Inserted | Self::Replaced)
    }
}

#[derive(Debug, Clone)]
pub struct CandleSeries {
    interval: Interval,
    cap: usize,
    closed: VecDeque<Candle>,
    forming: Option<Candle>,
    gaps: Vec<GapRange>,
    exchange_gaps: Vec<GapRange>,
}

impl CandleSeries {
    pub fn new(interval: Interval) -> Self {
        Self::with_cap(interval, MAX_CLOSED)
    }

    /// A series with a smaller cap (tests).
    pub fn with_cap(interval: Interval, cap: usize) -> Self {
        Self {
            interval,
            cap: cap.max(1),
            closed: VecDeque::new(),
            forming: None,
            gaps: Vec::new(),
            exchange_gaps: Vec::new(),
        }
    }

    pub fn interval(&self) -> Interval {
        self.interval
    }

    pub fn closed(&self) -> &VecDeque<Candle> {
        &self.closed
    }

    pub fn closed_count(&self) -> usize {
        self.closed.len()
    }

    pub fn last_closed(&self) -> Option<&Candle> {
        self.closed.back()
    }

    pub fn forming(&self) -> Option<&Candle> {
        self.forming.as_ref()
    }

    /// Missing candles still to be backfilled.
    pub fn gaps(&self) -> &[GapRange] {
        &self.gaps
    }

    /// Ranges a backfill confirmed the exchange itself does not have; they do not keep data stale.
    pub fn exchange_gaps(&self) -> &[GapRange] {
        &self.exchange_gaps
    }

    /// Insert a closed candle. Out of order candles are placed by open time.
    pub fn insert_closed(&mut self, candle: Candle) -> InsertOutcome {
        if !candle.closed || candle.interval != self.interval {
            return InsertOutcome::Rejected;
        }
        let outcome = match self
            .closed
            .binary_search_by_key(&candle.open_time, |c| c.open_time)
        {
            Ok(i) if self.closed[i] == candle => InsertOutcome::Ignored,
            Ok(i) => {
                self.closed[i] = candle;
                InsertOutcome::Replaced
            }
            Err(i) if i == self.closed.len() => {
                self.closed.push_back(candle);
                InsertOutcome::Appended
            }
            // Older than everything kept while full: it would fall straight off the front.
            Err(0) if self.closed.len() >= self.cap => return InsertOutcome::Ignored,
            Err(i) => {
                self.closed.insert(i, candle);
                InsertOutcome::Inserted
            }
        };
        while self.closed.len() > self.cap {
            self.closed.pop_front();
        }
        self.settle();
        outcome
    }

    /// Set the forming candle. It must be unfinished, of this interval, and newer than the last
    /// closed candle; otherwise nothing changes and `false` is returned.
    pub fn set_forming(&mut self, candle: Candle) -> bool {
        let newer = self
            .closed
            .back()
            .is_none_or(|last| candle.open_time > last.open_time);
        if candle.closed || candle.interval != self.interval || !newer {
            return false;
        }
        self.forming = Some(candle);
        true
    }

    /// Record that a backfill of `range` confirmed the exchange has no candles there.
    pub fn record_exchange_gap(&mut self, range: GapRange) {
        if !self.exchange_gaps.contains(&range) {
            self.exchange_gaps.push(range);
            self.exchange_gaps.sort();
        }
        self.settle();
    }

    /// Re-derive everything that depends on the closed list.
    fn settle(&mut self) {
        if let (Some(forming), Some(last)) = (&self.forming, self.closed.back())
            && forming.open_time <= last.open_time
        {
            self.forming = None;
        }
        if let Some(first) = self.closed.front() {
            let oldest = first.open_time;
            self.exchange_gaps.retain(|g| g.to >= oldest);
        }
        let step = span(self.interval);
        let exchange_gaps = &self.exchange_gaps;
        self.gaps = self
            .closed
            .iter()
            .zip(self.closed.iter().skip(1))
            .filter(|(prev, next)| next.open_time - prev.open_time > step)
            .map(|(prev, next)| GapRange {
                from: prev.open_time + step,
                to: next.open_time - step,
            })
            .filter(|gap| !exchange_gaps.iter().any(|known| known.covers(gap)))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::RawCandle;
    use proptest::prelude::*;
    use rust_decimal::Decimal;
    use time::macros::datetime;

    const BASE: OffsetDateTime = datetime!(2026-12-01 00:00:00 UTC);

    fn at(i: i64) -> OffsetDateTime {
        BASE + Duration::hours(i)
    }

    fn raw(i: i64, close: &str, closed: bool) -> RawCandle {
        let close: Decimal = close.parse().unwrap();
        RawCandle {
            interval: Interval::H1,
            open_time: at(i),
            close_time: at(i + 1),
            open: close,
            high: close,
            low: close,
            close,
            volume: Decimal::ONE,
            closed,
        }
    }

    fn candle(i: i64) -> Candle {
        Candle::new(raw(i, "100", true)).unwrap()
    }

    fn with_close(i: i64, close: &str) -> Candle {
        Candle::new(raw(i, close, true)).unwrap()
    }

    fn forming(i: i64) -> Candle {
        Candle::new(raw(i, "100", false)).unwrap()
    }

    fn opens(s: &CandleSeries) -> Vec<i64> {
        s.closed()
            .iter()
            .map(|c| (c.open_time - BASE).whole_hours())
            .collect()
    }

    fn gap(from: i64, to: i64) -> GapRange {
        GapRange {
            from: at(from),
            to: at(to),
        }
    }

    #[test]
    fn appends_in_order_and_keeps_the_series_gapless() {
        let mut s = CandleSeries::new(Interval::H1);
        for i in 0..5 {
            assert_eq!(s.insert_closed(candle(i)), InsertOutcome::Appended);
        }
        assert_eq!(opens(&s), [0, 1, 2, 3, 4]);
        assert!(s.gaps().is_empty());
        assert_eq!(s.last_closed().unwrap().open_time, at(4));
        assert_eq!(s.closed_count(), 5);
    }

    #[test]
    fn an_identical_duplicate_is_ignored() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        assert_eq!(s.insert_closed(candle(0)), InsertOutcome::Ignored);
        assert_eq!(opens(&s), [0]);
        assert!(!InsertOutcome::Ignored.changes_closed());
    }

    #[test]
    fn a_differing_duplicate_replaces_and_flags_a_recompute() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.insert_closed(candle(1));
        let out = s.insert_closed(with_close(0, "101"));
        assert_eq!(out, InsertOutcome::Replaced);
        assert!(out.requires_recompute());
        assert_eq!(opens(&s), [0, 1]);
        assert_eq!(s.closed()[0].close, "101".parse::<Decimal>().unwrap());
    }

    #[test]
    fn out_of_order_candles_are_inserted_by_open_time() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.insert_closed(candle(3));
        assert_eq!(s.insert_closed(candle(2)), InsertOutcome::Inserted);
        assert_eq!(s.insert_closed(candle(1)), InsertOutcome::Inserted);
        assert_eq!(opens(&s), [0, 1, 2, 3]);
        assert!(InsertOutcome::Inserted.requires_recompute());
        assert!(!InsertOutcome::Appended.requires_recompute());
        assert!(InsertOutcome::Appended.changes_closed());
    }

    #[test]
    fn forming_and_foreign_candles_never_enter_the_closed_list() {
        let mut s = CandleSeries::new(Interval::H1);
        assert_eq!(s.insert_closed(forming(0)), InsertOutcome::Rejected);
        let other = Candle::new(RawCandle {
            interval: Interval::M5,
            open_time: at(0),
            close_time: at(0) + Duration::minutes(5),
            ..raw(0, "100", true)
        })
        .unwrap();
        assert_eq!(s.insert_closed(other), InsertOutcome::Rejected);
        assert_eq!(s.closed_count(), 0);
    }

    #[test]
    fn the_forming_candle_is_kept_apart_and_replaced_by_each_update() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        assert!(s.set_forming(forming(1)));
        assert!(s.set_forming(Candle::new(raw(1, "102", false)).unwrap()));
        assert_eq!(
            s.forming().unwrap().close,
            "102".parse::<Decimal>().unwrap()
        );
        assert_eq!(s.closed_count(), 1);
        // not newer than the last closed candle, or already closed: refused
        assert!(!s.set_forming(forming(0)));
        assert!(!s.set_forming(candle(2)));
        assert_eq!(s.forming().unwrap().open_time, at(1));
    }

    #[test]
    fn closing_the_forming_candle_clears_it() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.set_forming(forming(1));
        s.insert_closed(candle(1));
        assert!(s.forming().is_none());
        assert_eq!(opens(&s), [0, 1]);
    }

    #[test]
    fn detects_a_gap_and_clears_it_when_the_missing_candles_arrive() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.insert_closed(candle(1));
        s.insert_closed(candle(5));
        assert_eq!(s.gaps(), [gap(2, 4)]);
        assert_eq!(s.gaps()[0].missing(Interval::H1), 3);
        s.insert_closed(candle(3));
        assert_eq!(s.gaps(), [gap(2, 2), gap(4, 4)]);
        s.insert_closed(candle(2));
        s.insert_closed(candle(4));
        assert!(s.gaps().is_empty());
        assert_eq!(opens(&s), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn an_exchange_confirmed_gap_is_recorded_and_no_longer_pending() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.insert_closed(candle(4));
        assert_eq!(s.gaps(), [gap(1, 3)]);
        s.record_exchange_gap(gap(1, 3));
        assert!(s.gaps().is_empty());
        assert_eq!(s.exchange_gaps(), [gap(1, 3)]);
        // recording it twice keeps one entry
        s.record_exchange_gap(gap(1, 3));
        assert_eq!(s.exchange_gaps().len(), 1);
        // a gap elsewhere is still pending
        s.insert_closed(candle(8));
        assert_eq!(s.gaps(), [gap(5, 7)]);
    }

    #[test]
    fn a_partly_filled_exchange_gap_stays_confirmed() {
        let mut s = CandleSeries::new(Interval::H1);
        s.insert_closed(candle(0));
        s.insert_closed(candle(4));
        s.record_exchange_gap(gap(1, 3));
        // a late candle inside the confirmed range splits it; the rest is still not pending
        s.insert_closed(candle(2));
        assert!(s.gaps().is_empty());
    }

    #[test]
    fn the_cap_drops_the_oldest_closed_candles() {
        let mut s = CandleSeries::with_cap(Interval::H1, 5);
        for i in 0..8 {
            s.insert_closed(candle(i));
        }
        assert_eq!(opens(&s), [3, 4, 5, 6, 7]);
        // a candle older than everything kept while full is ignored
        assert_eq!(s.insert_closed(candle(1)), InsertOutcome::Ignored);
        assert_eq!(opens(&s), [3, 4, 5, 6, 7]);
        // one inside the kept window is still inserted (and the oldest goes)
        s.insert_closed(candle(9));
        assert_eq!(opens(&s), [4, 5, 6, 7, 9]);
        assert_eq!(s.gaps(), [gap(8, 8)]);
        assert_eq!(MAX_CLOSED, 1_000);
    }

    #[test]
    fn the_default_cap_is_one_thousand() {
        let mut s = CandleSeries::new(Interval::H1);
        for i in 0..1_005 {
            s.insert_closed(candle(i));
        }
        assert_eq!(s.closed_count(), 1_000);
        assert_eq!(s.closed().front().unwrap().open_time, at(5));
    }

    proptest! {
        /// Any order of inserts, with repeats and corrections, leaves the closed list strictly
        /// increasing, duplicate free, within the cap, and with gaps matching the holes.
        #[test]
        fn closed_list_invariants_hold_for_any_insert_order(
            ops in prop::collection::vec((0i64..40, 90u32..110, any::<bool>()), 0..120),
            cap in 1usize..30,
        ) {
            let mut s = CandleSeries::with_cap(Interval::H1, cap);
            for (i, close, as_forming) in ops {
                let close = close.to_string();
                if as_forming {
                    s.set_forming(Candle::new(raw(i, &close, false)).unwrap());
                } else {
                    s.insert_closed(with_close(i, &close));
                }
                let v = opens(&s);
                prop_assert!(v.windows(2).all(|w| w[0] < w[1]), "not strictly increasing: {v:?}");
                prop_assert!(v.len() <= cap);
                if let (Some(f), Some(l)) = (s.forming(), s.last_closed()) {
                    prop_assert!(f.open_time > l.open_time);
                    prop_assert!(!f.closed);
                }
                prop_assert!(s.closed().iter().all(|c| c.closed));
                let holes: i64 = v.windows(2).map(|w| w[1] - w[0] - 1).sum();
                let gapped: i64 = s.gaps().iter().map(|g| i64::from(g.missing(Interval::H1))).sum();
                prop_assert_eq!(holes, gapped);
            }
        }

        /// Inserting the same candles in any order gives the same list.
        #[test]
        fn the_result_does_not_depend_on_arrival_order(
            mut idx in prop::collection::vec(0i64..25, 0..40),
        ) {
            let mut sorted = idx.clone();
            sorted.sort_unstable();
            sorted.dedup();
            let mut a = CandleSeries::new(Interval::H1);
            for i in &idx { a.insert_closed(candle(*i)); }
            idx.reverse();
            let mut b = CandleSeries::new(Interval::H1);
            for i in &idx { b.insert_closed(candle(*i)); }
            prop_assert_eq!(opens(&a), sorted.clone());
            prop_assert_eq!(opens(&b), sorted);
            prop_assert_eq!(a.gaps(), b.gaps());
        }
    }
}
