//! Warm-up tracking (data-model.md `WarmUp`, research M14): every required series needs 200
//! closed candles; the countdown is per series and the estimate is the longest wait.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::domain::interval::Interval;

/// Closed candles each required series must hold.
pub const REQUIRED_CANDLES: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmUp {
    /// The Instance interval, then the next longer one (none for `1d`).
    required: Vec<Interval>,
    closed: BTreeMap<Interval, u32>,
    /// Once every series has been full, warm-up stays complete.
    complete: bool,
}

impl WarmUp {
    pub fn new(interval: Interval) -> Self {
        let required: Vec<Interval> = std::iter::once(interval)
            .chain(interval.next_longer())
            .collect();
        let closed = required.iter().map(|i| (*i, 0)).collect();
        Self {
            required,
            closed,
            complete: false,
        }
    }

    pub fn required(&self) -> &[Interval] {
        &self.required
    }

    /// Record how many closed candles `interval` now holds. Other intervals are ignored; a count
    /// never goes down.
    pub fn record(&mut self, interval: Interval, closed_count: usize) {
        if let Some(count) = self.closed.get_mut(&interval) {
            let now = u32::try_from(closed_count).unwrap_or(u32::MAX);
            *count = (*count).max(now);
        }
        if self.closed.values().all(|c| *c >= REQUIRED_CANDLES) {
            self.complete = true;
        }
    }

    pub fn closed(&self, interval: Interval) -> u32 {
        self.closed.get(&interval).copied().unwrap_or(0)
    }

    /// `max(0, 200 − closed)` for each required series.
    pub fn remaining(&self) -> BTreeMap<Interval, u32> {
        self.closed
            .iter()
            .map(|(i, c)| (*i, REQUIRED_CANDLES.saturating_sub(*c)))
            .collect()
    }

    /// The longest `remaining × interval` over the required series; `None` when complete.
    pub fn estimate(&self) -> Option<Duration> {
        if self.complete {
            return None;
        }
        self.remaining()
            .into_iter()
            .map(|(i, r)| i.duration() * r)
            .max()
    }

    pub fn complete(&self) -> bool {
        self.complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hours(d: Duration) -> u64 {
        d.as_secs() / 3600
    }

    #[test]
    fn forty_hourly_and_ten_four_hourly_candles_leave_160_and_190_and_760_hours() {
        let mut w = WarmUp::new(Interval::H1);
        w.record(Interval::H1, 40);
        w.record(Interval::H4, 10);
        assert_eq!(w.required(), &[Interval::H1, Interval::H4]);
        let remaining = w.remaining();
        assert_eq!(remaining[&Interval::H1], 160);
        assert_eq!(remaining[&Interval::H4], 190);
        assert_eq!(hours(w.estimate().unwrap()), 760);
        assert!(!w.complete());
    }

    #[test]
    fn each_close_lowers_that_series_countdown_by_one() {
        let mut w = WarmUp::new(Interval::H1);
        w.record(Interval::H1, 40);
        w.record(Interval::H4, 10);
        w.record(Interval::H1, 41);
        assert_eq!(w.remaining()[&Interval::H1], 159);
        w.record(Interval::H4, 11);
        assert_eq!(w.remaining()[&Interval::H4], 189);
        assert_eq!(hours(w.estimate().unwrap()), 756);
    }

    #[test]
    fn completes_when_every_series_reaches_zero_and_never_reverts() {
        let mut w = WarmUp::new(Interval::H1);
        w.record(Interval::H1, 200);
        assert!(!w.complete(), "the longer series is still short");
        w.record(Interval::H4, 199);
        assert!(!w.complete());
        w.record(Interval::H4, 200);
        assert!(w.complete());
        assert_eq!(w.estimate(), None);
        assert!(w.remaining().values().all(|r| *r == 0));
        w.record(Interval::H1, 0);
        assert!(w.complete());
        assert_eq!(w.remaining()[&Interval::H1], 0);
    }

    #[test]
    fn more_than_200_candles_leave_nothing_remaining() {
        let mut w = WarmUp::new(Interval::M5);
        w.record(Interval::M5, 1000);
        w.record(Interval::M15, 201);
        assert!(w.complete());
        assert_eq!(w.closed(Interval::M5), 1000);
    }

    #[test]
    fn one_day_needs_only_its_own_series() {
        let mut w = WarmUp::new(Interval::D1);
        assert_eq!(w.required(), &[Interval::D1]);
        assert_eq!(w.remaining().len(), 1);
        w.record(Interval::D1, 150);
        assert_eq!(w.estimate(), Some(Duration::from_secs(50 * 86_400)));
        w.record(Interval::H4, 500);
        assert!(!w.complete(), "an unrelated series does not count");
        w.record(Interval::D1, 200);
        assert!(w.complete());
    }
}
