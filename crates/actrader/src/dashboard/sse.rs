//! `GET /events` (contracts/dashboard-http.md §6, research D3): the Instance view over
//! server-sent events. One `state` on connect, then every published change coalesced to at most
//! one per 250 ms, a `heartbeat` every second, and `stopped` once the Instance has stopped.
//! The stream only reads the published state; it never talks to the execution task.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, Sse};
use futures_util::stream::{self, Stream};
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval, sleep_until};

use super::activity::{ActivityEvent, Subscription};
use super::alerts_page::{AlertsHandle, Counts};
use super::source::DashboardSource;
use super::view::InstanceViewState;
use crate::clock::format_rfc3339;
use crate::control::desk::SettingsEvent;
use std::sync::Arc;

const RETRY: Duration = Duration::from_millis(1000);
const COALESCE: Duration = Duration::from_millis(250);
const HEARTBEAT: Duration = Duration::from_secs(1);

type Published = Option<Arc<InstanceViewState>>;

struct Connection {
    source: DashboardSource,
    rx: watch::Receiver<Published>,
    heartbeat: Interval,
    first: bool,
    last_state_at: Option<Instant>,
    pending_until: Option<Instant>,
    sent_version: u64,
    done: bool,
    /// The activity events stored when this page connected, still to send (oldest first).
    backlog: VecDeque<ActivityEvent>,
    /// Activity emitted since; `None` when the Instance has no feed.
    activity: Option<Subscription>,
    /// Settings changes and promotions from the control desk (feature 011); `None` without one.
    settings: Option<broadcast::Receiver<SettingsEvent>>,
    /// The account alert log (feature 013); `None` without one.
    alerts: Option<AlertsHandle>,
    /// The counts of the last `alerts` event sent.
    sent_alerts: Option<Counts>,
    /// The readings of the last `health` event sent.
    sent_health: Option<Vec<crate::health::HealthReading>>,
    /// Events owed after the one that took its turn (`health`, then the heartbeat).
    queued: VecDeque<Event>,
}

/// The `health` event: the health report, so a view that loses the connection keeps the last
/// known readings and marks them stale (contracts/dashboard-alerts-http.md, feature 007).
fn health_event(report: &crate::health::HealthReport) -> Event {
    Event::default()
        .event("health")
        .data(report.to_json().to_string())
}

/// The `alerts` event: the active counts per severity (contracts/dashboard-alerts-http.md).
fn alerts_event(counts: Counts) -> Event {
    let body = serde_json::json!({ "counts": counts });
    Event::default().event("alerts").data(body.to_string())
}

/// The `settings` event: the form keys that changed and, for a promotion, when they came into
/// force (contracts/dashboard-settings-http.md).
fn settings_event(event: &SettingsEvent) -> Event {
    let body = serde_json::json!({
        "changed": event.changed,
        "promoted": event.promoted,
        "in_force_from": event.in_force_from.map(format_rfc3339),
    });
    Event::default().event("settings").data(body.to_string())
}

fn activity_event(event: &ActivityEvent) -> Event {
    let json = serde_json::to_string(event).expect("activity event serialises");
    Event::default().event("activity").data(json)
}

fn state_event(state: &InstanceViewState, with_retry: bool) -> Event {
    let json = serde_json::to_string(state).expect("view state serialises");
    let event = Event::default()
        .event("state")
        .id(state.version.to_string())
        .data(json);
    if with_retry {
        event.retry(RETRY)
    } else {
        event
    }
}

impl Connection {
    fn stopped(&self) -> bool {
        self.source.record().state.is_terminal()
    }

    fn stopped_event(&self) -> Event {
        let record = self.source.record();
        let body = serde_json::json!({
            "at": format_rfc3339(self.source.now()),
            "reason": record.state_reason,
        });
        Event::default().event("stopped").data(body.to_string())
    }

    fn version(&self) -> u64 {
        self.rx.borrow().as_ref().map_or(0, |s| s.version)
    }

    /// The next event to send, `None` when the stream ends.
    async fn next(&mut self) -> Option<Event> {
        if self.done {
            return None;
        }
        if let Some(event) = self.queued.pop_front() {
            return Some(event);
        }
        if self.first {
            self.first = false;
            // Wait for the first published state (the refresher's first pass).
            let state = loop {
                if let Some(state) = self.rx.borrow_and_update().clone() {
                    break state;
                }
                if self.rx.changed().await.is_err() {
                    return None;
                }
            };
            self.sent_version = state.version;
            self.last_state_at = Some(Instant::now());
            return Some(state_event(&state, true));
        }
        // The backlog follows the first state, oldest first.
        if let Some(event) = self.backlog.pop_front() {
            return Some(activity_event(&event));
        }
        loop {
            let deadline = self.pending_until;
            tokio::select! {
                changed = self.rx.changed() => {
                    if changed.is_err() {
                        return None;
                    }
                    if self.version() != self.sent_version && self.pending_until.is_none() {
                        let now = Instant::now();
                        self.pending_until =
                            Some(self.last_state_at.map_or(now, |at| (at + COALESCE).max(now)));
                    }
                }
                () = async { sleep_until(deadline.expect("guarded")).await }, if deadline.is_some() => {
                    self.pending_until = None;
                    let state = self.rx.borrow_and_update().clone();
                    if let Some(state) = state
                        && state.version != self.sent_version
                    {
                        self.sent_version = state.version;
                        self.last_state_at = Some(Instant::now());
                        return Some(state_event(&state, false));
                    }
                }
                event = async { self.activity.as_mut().expect("guarded").next().await }, if self.activity.is_some() => {
                    match event {
                        Some(event) => return Some(activity_event(&event)),
                        None => self.activity = None,
                    }
                }
                event = async { self.settings.as_mut().expect("guarded").recv().await }, if self.settings.is_some() => {
                    match event {
                        Ok(event) => return Some(settings_event(&event)),
                        // A listener that fell behind refetches the page on the next event.
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => self.settings = None,
                    }
                }
                _ = self.heartbeat.tick() => {
                    if self.stopped() {
                        self.done = true;
                        return Some(self.stopped_event());
                    }
                    let body = serde_json::json!({
                        "now": format_rfc3339(self.source.now()),
                        "version": self.sent_version,
                    });
                    let heartbeat = Event::default().event("heartbeat").data(body.to_string());
                    // A change in the active alert counts or in a health reading goes out ahead
                    // of the heartbeat.
                    let mut owed: VecDeque<Event> = VecDeque::new();
                    let counts = self.alerts.as_ref().and_then(AlertsHandle::counts);
                    if let Some(counts) = counts
                        && self.sent_alerts != Some(counts)
                    {
                        self.sent_alerts = Some(counts);
                        owed.push_back(alerts_event(counts));
                    }
                    if let Some(report) = self.alerts.as_ref().and_then(AlertsHandle::health_report)
                        && self.sent_health.as_ref() != Some(&report.items)
                    {
                        self.sent_health = Some(report.items.clone());
                        owed.push_back(health_event(&report));
                    }
                    owed.push_back(heartbeat);
                    let first = owed.pop_front();
                    self.queued = owed;
                    return first;
                }
            }
        }
    }
}

/// The event stream of a live source.
pub fn events(
    source: DashboardSource,
    settings: Option<broadcast::Receiver<SettingsEvent>>,
    alerts: Option<AlertsHandle>,
) -> Option<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let rx = source.state_receiver()?;
    let (backlog, activity) = match source.activity() {
        Some(log) => {
            let (backlog, subscription) = log.backlog_and_subscribe();
            (backlog.into(), Some(subscription))
        }
        None => (VecDeque::new(), None),
    };
    let mut heartbeat = interval(HEARTBEAT);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let connection = Connection {
        source,
        rx,
        heartbeat,
        first: true,
        last_state_at: None,
        pending_until: None,
        sent_version: 0,
        done: false,
        backlog,
        activity,
        settings,
        alerts,
        sent_alerts: None,
        sent_health: None,
        queued: VecDeque::new(),
    };
    let stream = stream::unfold(connection, |mut c| async move {
        c.next().await.map(|event| (Ok(event), c))
    });
    Some(Sse::new(stream))
}
