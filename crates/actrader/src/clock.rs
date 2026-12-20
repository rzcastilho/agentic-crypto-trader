//! Injected clock (research R15). All timestamps are UTC and serialised as RFC 3339 with `Z`.

use std::sync::{Mutex, OnceLock};
use std::time::Duration as StdDuration;

use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, UtcOffset};

pub trait Clock: Send + Sync {
    /// Wall-clock time in UTC. Displayed to the Operator; never used to measure an age.
    fn now(&self) -> OffsetDateTime;

    /// Time since an arbitrary fixed origin that never moves backwards and is unaffected by wall
    /// clock jumps. Ages (data freshness, retry timers) are measured on this reading
    /// (research M10, FR-026).
    fn monotonic(&self) -> StdDuration;
}

/// A wall reading expressed as the time since the Unix epoch (zero before it).
fn since_epoch(at: OffsetDateTime) -> StdDuration {
    StdDuration::try_from(at - OffsetDateTime::UNIX_EPOCH).unwrap_or_default()
}

/// Wall-clock time in UTC.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    /// Elapsed since the first reading in this process. Uses the tokio clock so that tests with
    /// `tokio::time::pause` advance it virtually.
    fn monotonic(&self) -> StdDuration {
        static ORIGIN: OnceLock<tokio::time::Instant> = OnceLock::new();
        let origin = *ORIGIN.get_or_init(tokio::time::Instant::now);
        tokio::time::Instant::now().saturating_duration_since(origin)
    }
}

/// Always returns the same instant.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(OffsetDateTime);

impl FixedClock {
    pub fn new(at: OffsetDateTime) -> Self {
        Self(at.to_offset(UtcOffset::UTC))
    }
}

impl Clock for FixedClock {
    fn now(&self) -> OffsetDateTime {
        self.0
    }

    fn monotonic(&self) -> StdDuration {
        since_epoch(self.0)
    }
}

/// Returns `start`, then advances by `step` on every call.
#[derive(Debug)]
pub struct SteppingClock {
    next: Mutex<OffsetDateTime>,
    step: Duration,
}

impl SteppingClock {
    pub fn new(start: OffsetDateTime, step: Duration) -> Self {
        Self {
            next: Mutex::new(start.to_offset(UtcOffset::UTC)),
            step,
        }
    }
}

impl Clock for SteppingClock {
    fn now(&self) -> OffsetDateTime {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let current = *next;
        *next = current + self.step;
        current
    }

    /// Derived from the next wall reading without consuming it.
    fn monotonic(&self) -> StdDuration {
        since_epoch(*self.next.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Test clock whose wall and monotonic readings are set independently, so a test can prove that
/// a wall-clock jump does not change an age (research M10).
#[derive(Debug)]
pub struct ManualClock {
    readings: Mutex<(OffsetDateTime, StdDuration)>,
}

impl ManualClock {
    /// Starts at `wall` with a monotonic reading of zero.
    pub fn new(wall: OffsetDateTime) -> Self {
        Self {
            readings: Mutex::new((wall.to_offset(UtcOffset::UTC), StdDuration::ZERO)),
        }
    }

    fn readings(&self) -> std::sync::MutexGuard<'_, (OffsetDateTime, StdDuration)> {
        self.readings.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Time passes: both readings move forward.
    pub fn advance(&self, by: StdDuration) {
        let mut r = self.readings();
        r.0 += by;
        r.1 += by;
    }

    /// The wall clock is set (forwards or backwards); the monotonic reading does not move.
    pub fn set_wall(&self, wall: OffsetDateTime) {
        self.readings().0 = wall.to_offset(UtcOffset::UTC);
    }

    /// The monotonic reading is set; the wall clock does not move.
    pub fn set_monotonic(&self, monotonic: StdDuration) {
        self.readings().1 = monotonic;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> OffsetDateTime {
        self.readings().0
    }

    fn monotonic(&self) -> StdDuration {
        self.readings().1
    }
}

/// RFC 3339 in UTC with a `Z` suffix, e.g. `2026-12-20T16:31:07Z`.
pub fn format_rfc3339(at: OffsetDateTime) -> String {
    at.to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .expect("a UTC timestamp always formats as RFC 3339")
}

pub fn parse_rfc3339(text: &str) -> Result<OffsetDateTime, time::error::Parse> {
    OffsetDateTime::parse(text, &Rfc3339).map(|t| t.to_offset(UtcOffset::UTC))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn formats_rfc3339_with_z_suffix() {
        let t = datetime!(2026-12-20 16:31:07 UTC);
        assert_eq!(format_rfc3339(t), "2026-12-20T16:31:07Z");
    }

    #[test]
    fn converts_non_utc_offsets_to_utc_before_formatting() {
        let t = datetime!(2026-12-20 18:31:07 +02:00);
        assert_eq!(format_rfc3339(t), "2026-12-20T16:31:07Z");
    }

    #[test]
    fn keeps_sub_second_precision() {
        let t = datetime!(2026-12-20 16:31:07.25 UTC);
        assert_eq!(format_rfc3339(t), "2026-12-20T16:31:07.25Z");
    }

    #[test]
    fn parse_round_trips_and_rejects_garbage() {
        let t = datetime!(2026-12-20 16:31:07 UTC);
        assert_eq!(parse_rfc3339(&format_rfc3339(t)).unwrap(), t);
        assert!(parse_rfc3339("yesterday").is_err());
    }

    #[test]
    fn fixed_clock_always_returns_the_same_instant() {
        let t = datetime!(2026-01-01 00:00:00 UTC);
        let c = FixedClock::new(t);
        assert_eq!(c.now(), t);
        assert_eq!(c.now(), t);
    }

    #[test]
    fn stepping_clock_advances_by_step_per_call() {
        let t = datetime!(2026-01-01 00:00:00 UTC);
        let c = SteppingClock::new(t, time::Duration::seconds(5));
        assert_eq!(c.now(), t);
        assert_eq!(c.now(), datetime!(2026-01-01 00:00:05 UTC));
        assert_eq!(c.now(), datetime!(2026-01-01 00:00:10 UTC));
    }

    #[test]
    fn system_clock_reports_utc_near_now() {
        let now = SystemClock.now();
        assert_eq!(now.offset(), time::UtcOffset::UTC);
        assert!(now.year() >= 2026);
    }

    #[test]
    fn clocks_are_usable_as_trait_objects() {
        let c: Box<dyn Clock> = Box::new(FixedClock::new(datetime!(2026-01-01 00:00:00 UTC)));
        assert_eq!(c.now().year(), 2026);
    }

    #[test]
    fn manual_clock_wall_jump_does_not_move_monotonic() {
        let c = ManualClock::new(datetime!(2026-01-01 00:00:00 UTC));
        c.advance(StdDuration::from_secs(10));
        assert_eq!(c.now(), datetime!(2026-01-01 00:00:10 UTC));
        assert_eq!(c.monotonic(), StdDuration::from_secs(10));
        c.set_wall(datetime!(2026-03-01 12:00:00 UTC));
        assert_eq!(c.now(), datetime!(2026-03-01 12:00:00 UTC));
        assert_eq!(c.monotonic(), StdDuration::from_secs(10));
        c.set_wall(datetime!(2025-01-01 00:00:00 UTC));
        assert_eq!(c.monotonic(), StdDuration::from_secs(10));
    }

    #[test]
    fn manual_clock_readings_are_set_independently() {
        let c = ManualClock::new(datetime!(2026-01-01 00:00:00 UTC));
        assert_eq!(c.monotonic(), StdDuration::ZERO);
        c.set_monotonic(StdDuration::from_secs(99));
        assert_eq!(c.now(), datetime!(2026-01-01 00:00:00 UTC));
        assert_eq!(c.monotonic(), StdDuration::from_secs(99));
        c.advance(StdDuration::from_millis(500));
        assert_eq!(c.monotonic(), StdDuration::from_millis(99_500));
        assert_eq!(c.now(), datetime!(2026-01-01 00:00:00.5 UTC));
    }

    #[test]
    fn fixed_and_stepping_clocks_derive_monotonic_from_wall() {
        let t = datetime!(2026-01-01 00:00:00 UTC);
        let fixed = FixedClock::new(t);
        assert_eq!(fixed.monotonic(), fixed.monotonic());
        assert_eq!(
            fixed.monotonic(),
            StdDuration::try_from(t - OffsetDateTime::UNIX_EPOCH).unwrap()
        );

        let c = SteppingClock::new(t, time::Duration::seconds(5));
        let first = c.monotonic();
        // Reading the monotonic clock does not consume a wall step.
        assert_eq!(c.monotonic(), first);
        assert_eq!(c.now(), t);
        assert_eq!(c.monotonic(), first + StdDuration::from_secs(5));
    }

    #[test]
    fn system_clock_monotonic_never_goes_backwards() {
        let a = SystemClock.monotonic();
        let b = SystemClock.monotonic();
        assert!(b >= a);
    }

    #[tokio::test(start_paused = true)]
    async fn system_clock_monotonic_follows_the_paused_tokio_clock() {
        let before = SystemClock.monotonic();
        tokio::time::advance(StdDuration::from_secs(30)).await;
        // The origin is shared by every test in the process, so allow for real time that passed
        // between the two readings.
        let elapsed = SystemClock.monotonic() - before;
        assert!(elapsed >= StdDuration::from_secs(29), "{elapsed:?}");
        assert!(elapsed < StdDuration::from_secs(31), "{elapsed:?}");
    }
}
