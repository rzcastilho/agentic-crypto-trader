//! A neutral record of recent request outcomes (feature 013, research R8): whether a request to
//! the exchange or the model provider worked and how long it took. No exchange or provider type
//! appears here; the health panel reads these samples and nothing else about the requests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use time::OffsetDateTime;

use crate::clock::Clock;

/// How far back a sample counts (data-model.md §12).
pub const WINDOW: Duration = Duration::from_secs(5 * 60);

/// One finished request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestSample {
    /// When it finished, on the monotonic clock.
    pub at_mono: Duration,
    pub ok: bool,
    pub latency: Duration,
}

#[derive(Debug, Default)]
struct Inner {
    samples: VecDeque<RequestSample>,
    /// The latest outcome and when it happened, kept after its sample has aged out.
    last: Option<(bool, OffsetDateTime)>,
}

/// Collects [`RequestSample`]s for the last [`WINDOW`]. Cheap to share.
pub struct OutcomeRecorder {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for OutcomeRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutcomeRecorder").finish_non_exhaustive()
    }
}

impl OutcomeRecorder {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prune(inner: &mut Inner, now_mono: Duration) {
        while inner
            .samples
            .front()
            .is_some_and(|s| now_mono.saturating_sub(s.at_mono) > WINDOW)
        {
            inner.samples.pop_front();
        }
    }

    /// A request finished now, `ok` or not, after `latency`.
    pub fn record(&self, ok: bool, latency: Duration) {
        let at_mono = self.clock.monotonic();
        let wall = self.clock.now();
        let mut inner = self.lock();
        Self::prune(&mut inner, at_mono);
        inner.samples.push_back(RequestSample {
            at_mono,
            ok,
            latency,
        });
        inner.last = Some((ok, wall));
    }

    /// The samples of the last [`WINDOW`], oldest first.
    pub fn samples(&self) -> Vec<RequestSample> {
        let now = self.clock.monotonic();
        let mut inner = self.lock();
        Self::prune(&mut inner, now);
        inner.samples.iter().copied().collect()
    }

    /// The latest outcome (`true` = worked) and its time, if any request ever finished.
    pub fn last(&self) -> Option<(bool, OffsetDateTime)> {
        self.lock().last
    }

    /// The injected monotonic reading the samples are stamped with.
    pub fn now_mono(&self) -> Duration {
        self.clock.monotonic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    #[test]
    fn samples_older_than_the_window_are_dropped_but_the_last_outcome_stays() {
        let clock = Arc::new(ManualClock::new(OffsetDateTime::UNIX_EPOCH));
        let rec = OutcomeRecorder::new(clock.clone());
        rec.record(false, Duration::from_millis(10));
        clock.advance(WINDOW + Duration::from_secs(1));
        assert!(rec.samples().is_empty());
        assert_eq!(rec.last().map(|l| l.0), Some(false));
    }
}
