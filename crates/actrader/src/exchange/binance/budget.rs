//! Request-weight budget (research M6, FR-007): pause at 80 % of the exchange-reported
//! per-minute budget until the next window, honour retry-after, report the pause in health.
//! All wall readings come from the injected clock; waits use tokio time.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration as StdDuration;

use time::{Duration, OffsetDateTime};

use crate::clock::Clock;
use crate::exchange::error::{AdapterHealth, ErrorCategory, ExchangeError};

/// Used when the exchange has not reported its limit yet.
pub const FALLBACK_LIMIT: u32 = 6000;

/// The budget window the exchange counts in.
const WINDOW: Duration = Duration::seconds(60);

#[derive(Debug)]
struct Inner {
    limit: u32,
    used: u32,
    /// End of the window `used` was reported in.
    window_end: Option<OffsetDateTime>,
    /// A hard "not before" instant from retry-after.
    not_before: Option<OffsetDateTime>,
    /// Set while a request is deliberately waiting.
    paused_until: Option<OffsetDateTime>,
}

pub struct RequestBudget {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

fn minute_end(at: OffsetDateTime) -> OffsetDateTime {
    let into_minute = Duration::seconds(i64::from(at.second()))
        + Duration::nanoseconds(i64::from(at.nanosecond()));
    at - into_minute + WINDOW
}

impl RequestBudget {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            inner: Mutex::new(Inner {
                limit: FALLBACK_LIMIT,
                used: 0,
                window_end: None,
                not_before: None,
                paused_until: None,
            }),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The per-minute limit the exchange reported.
    pub fn set_limit(&self, limit: u32) {
        self.inner().limit = limit.max(1);
    }

    /// The consumed weight the exchange reported on a response.
    pub fn record_used(&self, used: u32) {
        let now = self.clock.now();
        let mut inner = self.inner();
        inner.used = used;
        inner.window_end = Some(minute_end(now));
    }

    /// Obey a retry-after instruction: no request before `now + seconds`.
    pub fn record_retry_after(&self, seconds: u64) {
        let until =
            self.clock.now() + Duration::seconds(i64::try_from(seconds).unwrap_or(i64::MAX / 2));
        let mut inner = self.inner();
        inner.not_before = Some(inner.not_before.map_or(until, |n| n.max(until)));
    }

    /// How long a request must wait now, with the instant it may go.
    fn required_wait(&self, inner: &mut Inner) -> Option<(StdDuration, OffsetDateTime)> {
        let now = self.clock.now();
        if inner.window_end.is_some_and(|end| now >= end) {
            inner.used = 0;
            inner.window_end = None;
        }
        if inner.not_before.is_some_and(|t| now >= t) {
            inner.not_before = None;
        }
        let mut until: Option<OffsetDateTime> = inner.not_before;
        if u64::from(inner.used) * 10 >= u64::from(inner.limit) * 8
            && let Some(end) = inner.window_end
        {
            until = Some(until.map_or(end, |u| u.max(end)));
        }
        let until = until?;
        let wait = StdDuration::try_from(until - now).ok()?;
        (!wait.is_zero()).then_some((wait, until))
    }

    /// Wait until a request may be sent. `RateLimited` only when the wait would outlast
    /// `deadline` (US6-3).
    pub async fn acquire(&self, deadline: StdDuration) -> Result<(), ExchangeError> {
        let (wait, until) = {
            let mut inner = self.inner();
            let Some(required) = self.required_wait(&mut inner) else {
                return Ok(());
            };
            if required.0 > deadline {
                return Err(ExchangeError::new(
                    ErrorCategory::RateLimited,
                    "the exchange is limiting requests and the pause is longer than the request can wait",
                ));
            }
            inner.paused_until = Some(required.1);
            required
        };
        tracing::warn!(
            wait_ms = wait.as_millis() as u64,
            "pausing requests to stay within the exchange budget"
        );
        tokio::time::sleep(wait).await;
        let mut inner = self.inner();
        // The pause is over: the window the weight was counted in has ended.
        if inner.window_end.is_some_and(|end| end <= until) {
            inner.used = 0;
            inner.window_end = None;
        }
        if inner.not_before.is_some_and(|t| t <= until) {
            inner.not_before = None;
        }
        inner.paused_until = None;
        Ok(())
    }

    pub fn health(&self, reachable: bool) -> AdapterHealth {
        let inner = self.inner();
        AdapterHealth {
            reachable,
            rate_limited_until: inner.paused_until,
            weight_used: inner.used,
            weight_limit: inner.limit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use time::macros::datetime;

    const DEADLINE: StdDuration = StdDuration::from_secs(65);

    fn budget() -> (Arc<ManualClock>, Arc<RequestBudget>) {
        let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 12:00:30 UTC)));
        let budget = Arc::new(RequestBudget::new(clock.clone()));
        (clock, budget)
    }

    #[tokio::test(start_paused = true)]
    async fn below_eighty_percent_never_waits() {
        let (_, b) = budget();
        b.set_limit(1000);
        b.record_used(799);
        let started = tokio::time::Instant::now();
        b.acquire(DEADLINE).await.unwrap();
        assert_eq!(started.elapsed(), StdDuration::ZERO);
        assert_eq!(b.health(true).rate_limited_until, None);
    }

    #[tokio::test(start_paused = true)]
    async fn pauses_at_eighty_percent_and_resumes_in_the_next_window() {
        let (clock, b) = budget();
        b.set_limit(1000);
        b.record_used(800);
        let waiter = {
            let b = Arc::clone(&b);
            tokio::spawn(async move { b.acquire(DEADLINE).await })
        };
        tokio::task::yield_now().await;
        // Paused until the minute ends, as read from the injected clock.
        assert_eq!(
            b.health(true).rate_limited_until,
            Some(datetime!(2026-12-20 12:01:00 UTC))
        );
        assert!(!waiter.is_finished());
        clock.advance(StdDuration::from_secs(30));
        tokio::time::advance(StdDuration::from_secs(30)).await;
        waiter.await.unwrap().unwrap();
        let health = b.health(true);
        assert_eq!(health.rate_limited_until, None);
        assert_eq!(health.weight_used, 0);
        // The next request goes straight through.
        b.acquire(DEADLINE).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_is_obeyed() {
        let (clock, b) = budget();
        b.record_retry_after(10);
        let started = tokio::time::Instant::now();
        let waiter = {
            let b = Arc::clone(&b);
            tokio::spawn(async move { b.acquire(DEADLINE).await })
        };
        tokio::task::yield_now().await;
        assert_eq!(
            b.health(true).rate_limited_until,
            Some(datetime!(2026-12-20 12:00:40 UTC))
        );
        clock.advance(StdDuration::from_secs(10));
        waiter.await.unwrap().unwrap();
        assert_eq!(started.elapsed(), StdDuration::from_secs(10));
        assert_eq!(b.health(true).rate_limited_until, None);
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limited_only_when_the_deadline_expires_first() {
        let (_, b) = budget();
        b.set_limit(1000);
        b.record_used(900);
        // 30 s to the next window.
        let err = b.acquire(StdDuration::from_secs(5)).await.unwrap_err();
        assert_eq!(err.category, ErrorCategory::RateLimited);
        b.acquire(StdDuration::from_secs(30)).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stale_usage_from_an_earlier_window_is_ignored() {
        let (clock, b) = budget();
        b.set_limit(1000);
        b.record_used(990);
        clock.advance(StdDuration::from_secs(31));
        let started = tokio::time::Instant::now();
        b.acquire(DEADLINE).await.unwrap();
        assert_eq!(started.elapsed(), StdDuration::ZERO);
    }

    #[test]
    fn health_reports_the_fallback_limit_until_one_is_known() {
        let (_, b) = budget();
        assert_eq!(b.health(false).weight_limit, FALLBACK_LIMIT);
        assert!(!b.health(false).reachable);
    }
}
