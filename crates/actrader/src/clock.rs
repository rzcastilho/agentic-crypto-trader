//! Injected clock (research R15). All timestamps are UTC and serialised as RFC 3339 with `Z`.

use std::sync::Mutex;

use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, UtcOffset};

pub trait Clock: Send + Sync {
    fn now(&self) -> OffsetDateTime;
}

/// Wall-clock time in UTC.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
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
}
