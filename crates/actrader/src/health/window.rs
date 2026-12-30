//! The five-minute window of request outcomes (data-model.md §12). Pure: built from the samples
//! the neutral recorders hold and a monotonic reading, so the same samples give the same figures.

use std::time::Duration;

use crate::outcomes::{RequestSample, WINDOW};

/// Outcomes of the requests that finished in the last five minutes, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutcomeWindow {
    samples: Vec<RequestSample>,
}

impl OutcomeWindow {
    /// The samples of `samples` no older than the window at `now_mono`.
    pub fn from_samples(samples: &[RequestSample], now_mono: Duration) -> Self {
        let mut kept: Vec<RequestSample> = samples
            .iter()
            .copied()
            .filter(|s| now_mono.saturating_sub(s.at_mono) <= WINDOW)
            .collect();
        kept.sort_by_key(|s| s.at_mono);
        Self { samples: kept }
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn failures(&self) -> usize {
        self.samples.iter().filter(|s| !s.ok).count()
    }

    /// The share of failed requests, in whole percent rounded down; `None` with no request.
    pub fn failure_percent(&self) -> Option<u32> {
        if self.samples.is_empty() {
            return None;
        }
        let share = self.failures() * 100 / self.samples.len();
        Some(u32::try_from(share).unwrap_or(100))
    }

    /// Whether the failure share is at least `percent`; exact, with no rounding.
    pub fn failure_share_at_least(&self, percent: u32) -> bool {
        !self.samples.is_empty() && self.failures() * 100 >= self.samples.len() * percent as usize
    }

    /// The median latency (the mean of the middle two for an even count); `None` with no request.
    pub fn median_latency(&self) -> Option<Duration> {
        if self.samples.is_empty() {
            return None;
        }
        let mut latencies: Vec<Duration> = self.samples.iter().map(|s| s.latency).collect();
        latencies.sort();
        let mid = latencies.len() / 2;
        Some(if latencies.len() % 2 == 1 {
            latencies[mid]
        } else {
            (latencies[mid - 1] + latencies[mid]) / 2
        })
    }

    /// Whether the last `n` requests all failed (and there were at least `n`).
    pub fn last_failed(&self, n: usize) -> bool {
        self.samples.len() >= n && self.samples.iter().rev().take(n).all(|s| !s.ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: u64, ok: bool, ms: u64) -> RequestSample {
        RequestSample {
            at_mono: Duration::from_secs(at),
            ok,
            latency: Duration::from_millis(ms),
        }
    }

    #[test]
    fn old_samples_fall_out_of_the_window() {
        let w = OutcomeWindow::from_samples(
            &[sample(0, false, 1), sample(400, true, 1)],
            Duration::from_secs(700),
        );
        assert_eq!(w.len(), 1);
        assert_eq!(w.failure_percent(), Some(0));
    }

    #[test]
    fn the_median_of_an_even_count_is_the_mean_of_the_middle_two() {
        let w = OutcomeWindow::from_samples(
            &[
                sample(1, true, 10),
                sample(2, true, 30),
                sample(3, true, 500),
            ],
            Duration::from_secs(10),
        );
        assert_eq!(w.median_latency(), Some(Duration::from_millis(30)));
        let w = OutcomeWindow::from_samples(
            &[sample(1, true, 10), sample(2, true, 30)],
            Duration::from_secs(10),
        );
        assert_eq!(w.median_latency(), Some(Duration::from_millis(20)));
    }

    #[test]
    fn the_failure_share_threshold_is_exact() {
        let mut samples: Vec<RequestSample> = (0..5).map(|i| sample(i, i != 0, 1)).collect();
        let w = OutcomeWindow::from_samples(&samples, Duration::from_secs(10));
        assert!(w.failure_share_at_least(20), "1 of 5");
        samples.push(sample(6, true, 1));
        let w = OutcomeWindow::from_samples(&samples, Duration::from_secs(10));
        assert!(!w.failure_share_at_least(20), "1 of 6");
    }
}
