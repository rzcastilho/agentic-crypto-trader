//! Activity feed (data-model.md §6, research D7): what the Instance did and when. The cycle
//! runner and the execution task tell an [`ActivitySink`] after the fact; the dashboard reads a
//! ring buffer of the most recent events and a `broadcast` of new ones. Emission is
//! fire-and-forget: it never blocks, never awaits, and never fails the emitter, whether or not
//! anyone is listening and however far a listener lags.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::clock::{Clock, format_rfc3339};

/// Events kept for a page that connects late.
pub const RING_CAPACITY: usize = 200;
/// Events a slow listener may fall behind by before it is told some were skipped.
pub const BROADCAST_CAPACITY: usize = 256;
/// Longest `summary`, in characters.
pub const SUMMARY_MAX: usize = 280;

/// How an agent's turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Ok,
    Failed,
    NoData,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityKind {
    CycleStarted,
    AgentWorking {
        role: String,
    },
    AgentFinished {
        role: String,
        state: AgentState,
    },
    Proposal,
    Verdict {
        verdict: String,
    },
    PolicyResult {
        passed: bool,
        failed_rules: Vec<String>,
    },
    Outcome {
        outcome: String,
    },
    Fill,
    PositionChanged,
    Halt,
    FeedSkipped {
        n: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActivityEvent {
    /// Per process, strictly increasing from 1.
    pub seq: u64,
    pub at: String,
    pub cycle_id: Option<String>,
    #[serde(flatten)]
    pub kind: ActivityKind,
    /// Written from typed fields only, never from agent text; at most [`SUMMARY_MAX`] characters.
    pub summary: String,
    /// `/records/<id>` when the event has a Decision Record to open.
    pub record: Option<String>,
}

/// `text` cut to [`SUMMARY_MAX`] characters, ending in `…` when it was cut.
pub fn clamp_summary(text: &str) -> String {
    if text.chars().count() <= SUMMARY_MAX {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(SUMMARY_MAX - 1).collect();
    out.push('…');
    out
}

struct Inner {
    ring: Mutex<VecDeque<ActivityEvent>>,
    tx: broadcast::Sender<ActivityEvent>,
    next_seq: AtomicU64,
}

/// The ring buffer and broadcast of one Instance's activity. Cloning shares them. Not persisted.
#[derive(Clone)]
pub struct ActivityLog {
    inner: Arc<Inner>,
}

impl Default for ActivityLog {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityLog {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            inner: Arc::new(Inner {
                ring: Mutex::new(VecDeque::with_capacity(RING_CAPACITY)),
                tx,
                next_seq: AtomicU64::new(1),
            }),
        }
    }

    fn ring(&self) -> MutexGuard<'_, VecDeque<ActivityEvent>> {
        self.inner.ring.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An emitter that stamps events with `clock`.
    pub fn sink(&self, clock: Arc<dyn Clock>) -> ActivitySink {
        ActivitySink {
            log: self.clone(),
            clock,
        }
    }

    fn push(&self, mut event: ActivityEvent) {
        // The sequence number is taken, the event stored and broadcast under one lock so that
        // order in the ring, on the channel and by `seq` agree.
        let mut ring = self.ring();
        event.seq = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
        if ring.len() == RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(event.clone());
        // No listener, or a full buffer: nothing to do, the emitter is never told.
        let _ = self.inner.tx.send(event);
    }

    /// The stored events, oldest first.
    pub fn backlog(&self) -> Vec<ActivityEvent> {
        self.ring().iter().cloned().collect()
    }

    /// The stored events and a subscription to everything after them, with no gap and no overlap.
    pub fn backlog_and_subscribe(&self) -> (Vec<ActivityEvent>, Subscription) {
        let ring = self.ring();
        let rx = self.inner.tx.subscribe();
        (ring.iter().cloned().collect(), Subscription { rx })
    }

    /// A subscription to events emitted from now on.
    pub fn subscribe(&self) -> Subscription {
        self.backlog_and_subscribe().1
    }
}

/// A listener's view of new events. Falling behind yields one [`ActivityKind::FeedSkipped`] event
/// counting what was missed, then carries on.
pub struct Subscription {
    rx: broadcast::Receiver<ActivityEvent>,
}

impl Subscription {
    /// The next event; `None` when the log is gone.
    pub async fn next(&mut self) -> Option<ActivityEvent> {
        match self.rx.recv().await {
            Ok(event) => Some(event),
            Err(broadcast::error::RecvError::Lagged(n)) => Some(ActivityEvent {
                seq: 0,
                at: String::new(),
                cycle_id: None,
                kind: ActivityKind::FeedSkipped { n },
                summary: clamp_summary(&format!("{n} activity events were skipped")),
                record: None,
            }),
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }
}

/// What the cycle runner and the execution task hold. Cheap to clone; every method returns at
/// once and cannot fail.
#[derive(Clone)]
pub struct ActivitySink {
    log: ActivityLog,
    clock: Arc<dyn Clock>,
}

impl ActivitySink {
    /// Record one event. `record` is the Decision Record to link, when there is one.
    pub fn emit(
        &self,
        cycle_id: Option<Uuid>,
        kind: ActivityKind,
        summary: &str,
        record: Option<Uuid>,
    ) {
        self.log.push(ActivityEvent {
            seq: 0,
            at: format_rfc3339(self.clock.now()),
            cycle_id: cycle_id.map(|id| id.to_string()),
            kind,
            summary: clamp_summary(summary),
            record: record.map(|id| format!("/records/{id}")),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use time::macros::datetime;

    fn sink(log: &ActivityLog) -> ActivitySink {
        log.sink(Arc::new(FixedClock::new(
            datetime!(2026-12-21 10:00:00 UTC),
        )))
    }

    fn say(sink: &ActivitySink, n: usize) {
        sink.emit(
            None,
            ActivityKind::CycleStarted,
            &format!("cycle {n}"),
            None,
        );
    }

    #[test]
    fn the_ring_keeps_the_most_recent_events_with_increasing_seq() {
        let log = ActivityLog::new();
        let sink = sink(&log);
        for n in 0..(RING_CAPACITY + 50) {
            say(&sink, n);
        }
        let backlog = log.backlog();
        assert_eq!(backlog.len(), RING_CAPACITY);
        assert_eq!(backlog[0].summary, "cycle 50", "the oldest 50 were dropped");
        assert_eq!(
            backlog.last().unwrap().summary,
            format!("cycle {}", RING_CAPACITY + 49)
        );
        assert!(backlog.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(backlog[0].seq, 51);
    }

    #[test]
    fn capacities_are_those_of_the_data_model() {
        assert_eq!(
            (RING_CAPACITY, BROADCAST_CAPACITY, SUMMARY_MAX),
            (200, 256, 280)
        );
    }

    #[test]
    fn a_summary_is_clamped_to_its_maximum_length() {
        let long = "é".repeat(SUMMARY_MAX + 40);
        let log = ActivityLog::new();
        sink(&log).emit(None, ActivityKind::Fill, &long, None);
        let summary = &log.backlog()[0].summary;
        assert_eq!(summary.chars().count(), SUMMARY_MAX);
        assert!(summary.ends_with('…'));
        let exact = "x".repeat(SUMMARY_MAX);
        assert_eq!(clamp_summary(&exact), exact);
    }

    #[test]
    fn emitting_with_no_subscriber_or_a_dropped_one_neither_blocks_nor_errors() {
        let log = ActivityLog::new();
        let sink = sink(&log);
        say(&sink, 0);
        let sub = log.subscribe();
        drop(sub);
        for n in 0..1000 {
            say(&sink, n);
        }
        assert_eq!(log.backlog().len(), RING_CAPACITY);
    }

    #[tokio::test]
    async fn a_lagging_subscriber_is_told_how_many_events_it_missed() {
        let log = ActivityLog::new();
        let sink = sink(&log);
        let mut sub = log.subscribe();
        for n in 0..(BROADCAST_CAPACITY + 10) {
            say(&sink, n);
        }
        let first = sub.next().await.expect("an event");
        let ActivityKind::FeedSkipped { n } = first.kind else {
            panic!("expected FeedSkipped, got {first:?}");
        };
        assert_eq!(n, 10);
        let next = sub.next().await.expect("the feed carries on");
        assert!(matches!(next.kind, ActivityKind::CycleStarted));
    }

    #[tokio::test]
    async fn the_backlog_and_the_subscription_meet_without_a_gap() {
        let log = ActivityLog::new();
        let sink = sink(&log);
        say(&sink, 0);
        let (backlog, mut sub) = log.backlog_and_subscribe();
        say(&sink, 1);
        assert_eq!(backlog.len(), 1);
        assert_eq!(sub.next().await.unwrap().summary, "cycle 1");
    }

    #[test]
    fn a_record_becomes_a_link_and_a_cycle_an_id() {
        let log = ActivityLog::new();
        let id = Uuid::nil();
        sink(&log).emit(
            Some(id),
            ActivityKind::Outcome {
                outcome: "no_action".into(),
            },
            "x",
            Some(id),
        );
        let event = &log.backlog()[0];
        assert_eq!(
            event.record.as_deref(),
            Some("/records/00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(
            event.cycle_id.as_deref(),
            Some("00000000-0000-0000-0000-000000000000")
        );
    }
}
