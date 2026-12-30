//! The sender: the one process that delivers notifications (FR-037, FR-038). It holds
//! `sender.lock` (a kernel advisory lock released when the process dies), re-reads the channel at
//! every tick, queues what the account fold says is owed, and delivers it under the pure rules of
//! [`super::queue`]. Every step is an entry of the account log, so a successor rebuilds the queue
//! by fold. It holds no handle on the decision path (FR-017).

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex};

use secrecy::ExposeSecret;
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::watch;

use super::channel::{ChannelSource, ChannelStatus, ChannelView, OutboundMessage, SendFailure};
use super::compose::Composer;
use super::guard;
use super::queue::{self, Step};
use super::summary::{self, InstanceTrail};
use super::{ATTEMPT_TIMEOUT, SENDER_RETRY, SENDER_TICK};
use crate::alerts::describe::DescriptionFields;
use crate::alerts::fold::{AccountState, AttemptOutcome, NotificationKind, NotificationState};
use crate::alerts::store::{AccountStore, EntryKind, NewEntry, StoreError};
use crate::alerts::thresholds::CHANNEL_FAILURE_AFTER;
use crate::alerts::{AlertId, AlertType, NotificationId, Scope, Severity};
use crate::clock::Clock;
use crate::health::AccountMeasure;
use crate::ids::{IdGenerator, InstanceId};
use crate::paths::Paths;

/// What the sender last knew of the channel, to tell a change from no change.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Known {
    NotConfigured,
    Invalid,
    /// The fingerprint is unknown right after a takeover.
    Configured(Option<String>),
}

impl Known {
    fn of(status: &ChannelStatus) -> Self {
        match status {
            ChannelStatus::NotConfigured => Self::NotConfigured,
            ChannelStatus::Invalid(_) => Self::Invalid,
            ChannelStatus::Configured { fingerprint, .. } => {
                Self::Configured(Some(fingerprint.clone()))
            }
        }
    }

    fn from_log(change: Option<&str>) -> Self {
        match change {
            Some("configured" | "changed") => Self::Configured(None),
            Some("invalid") => Self::Invalid,
            _ => Self::NotConfigured,
        }
    }
}

/// The `channel_changed` entry a move from `prev` to `cur` calls for.
fn classify(prev: &Known, cur: &Known) -> Option<&'static str> {
    match (prev, cur) {
        (Known::Configured(Some(a)), Known::Configured(Some(b))) if a != b => Some("changed"),
        (Known::Configured(_), Known::Configured(_)) => None,
        (Known::NotConfigured | Known::Invalid, Known::Configured(_)) => Some("configured"),
        (Known::Configured(_) | Known::Invalid, Known::NotConfigured) => Some("removed"),
        (Known::NotConfigured | Known::Configured(_), Known::Invalid) => Some("invalid"),
        _ => None,
    }
}

/// What one tick did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// Another process holds the sender lock.
    NotSender,
    /// This process is the sender and looked after the queue.
    Sent,
}

pub struct Sender {
    store: Arc<AccountStore>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    instance_id: InstanceId,
    source: Arc<dyn ChannelSource>,
    paths: Paths,
    composer: Composer,
    held: Option<File>,
    known: Option<Known>,
    /// Measures the account-wide health items (feature 013, US6); absent in tests that do not
    /// need it.
    health: Option<HealthSource>,
    /// When `health_measured` was last written, on the monotonic clock.
    health_written: Option<std::time::Duration>,
    /// Where the daily summary reads each Instance's stored facts from; by default the data
    /// directory's trails (read-only), replaced by tests.
    summaries: Option<SummarySource>,
    /// Alerts sent while the log could not be written (FR-034). When the log takes them, their
    /// notification is recorded as already delivered, so none is sent twice.
    sent_unstored: Mutex<HashSet<AlertId>>,
}

/// What the sender asks for the account items of the health panel: clock offset and request
/// usage. Read-only; the sender decides nothing from it except the two Warnings of FR-031.
pub type HealthSource = Arc<dyn Fn() -> AccountMeasure + Send + Sync>;

/// What the sender asks for the facts of one UTC day, per Instance (read-only).
pub type SummarySource = Arc<dyn Fn(time::Date) -> Vec<InstanceTrail> + Send + Sync>;

/// `health_measured` is written at most this often (contracts/account-store.md).
const HEALTH_WRITE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

fn stamp(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).expect("a timestamp formats")
}

fn outcome_of(failure: SendFailure) -> AttemptOutcome {
    match failure {
        SendFailure::CouldNotConnect => AttemptOutcome::CouldNotConnect,
        SendFailure::TimedOut => AttemptOutcome::TimedOut,
        SendFailure::Refused { http } => AttemptOutcome::Refused { http },
        SendFailure::RateLimited => AttemptOutcome::RateLimited,
    }
}

impl Sender {
    pub fn new(
        store: Arc<AccountStore>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        instance_id: InstanceId,
        source: Arc<dyn ChannelSource>,
        paths: Paths,
        link_base: impl Into<String>,
    ) -> Self {
        Self {
            store,
            clock,
            ids,
            instance_id,
            source,
            paths,
            composer: Composer::new(link_base),
            held: None,
            known: None,
            health: None,
            health_written: None,
            summaries: None,
            sent_unstored: Mutex::new(HashSet::new()),
        }
    }

    /// Measure the account-wide health items with `source` each tick while this is the sender.
    pub fn with_health_source(mut self, source: HealthSource) -> Self {
        self.health = Some(source);
        self
    }

    /// Read the daily summary's facts from `source` instead of the data directory's trails.
    pub fn with_summary_source(mut self, source: SummarySource) -> Self {
        self.summaries = Some(source);
        self
    }

    /// Whether this process holds the sender lock.
    pub fn is_sender(&self) -> bool {
        self.held.is_some()
    }

    /// Try to take `sender.lock`; on success record `sender_changed`.
    pub fn try_acquire(&mut self) -> Result<bool, StoreError> {
        if self.held.is_some() {
            return Ok(true);
        }
        let path = self.paths.sender_lock_file();
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|source| StoreError::Io {
                path: path.clone(),
                source,
            })?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(source)) => return Err(StoreError::Io { path, source }),
        }
        self.held = Some(file);
        let at = stamp(self.clock.now());
        self.store.transact(&self.instance_id, |_| {
            vec![NewEntry::new(
                EntryKind::SenderChanged,
                json!({"instance_id": self.instance_id.to_string(), "at": at}),
            )]
        })?;
        Ok(true)
    }

    /// Give the lock up (graceful stop), recording why.
    pub fn release(&mut self, reason: &str) -> Result<(), StoreError> {
        if self.held.take().is_none() {
            return Ok(());
        }
        let at = stamp(self.clock.now());
        self.store.transact(&self.instance_id, |_| {
            vec![NewEntry::new(
                EntryKind::SenderReleased,
                json!({"instance_id": self.instance_id.to_string(), "at": at, "reason": reason}),
            )]
        })?;
        Ok(())
    }

    /// One pass: take the lock if free, then queue what is owed and deliver what is due. While the
    /// log cannot be written, the alerts held in memory are sent straight from there (FR-034).
    pub async fn tick(&mut self) -> Result<Tick, StoreError> {
        match self.tick_logged().await {
            Err(StoreError::Io { .. }) if self.store.is_unwritable() => {
                self.send_unstored().await;
                Ok(Tick::Sent)
            }
            other => other,
        }
    }

    /// Send the alerts the log has not taken yet, once each, from memory. A send that fails is
    /// tried again at the next tick; the queue and its retry schedule take over once the alert is
    /// stored.
    async fn send_unstored(&self) {
        let view = self.source.current();
        let Some(channel) = view.channel.as_ref() else {
            return;
        };
        let secret = view.secret.as_ref().map(|s| s.expose_secret().to_owned());
        let state = self.store.fallback_state();
        let now = self.clock.now();
        let min = state.settings.min_severity;
        let due: Vec<_> = queue::alerts_to_queue(&state, now, min)
            .into_iter()
            .filter(|a| !a.stored)
            .filter(|a| !self.sent_unstored_ids().contains(&a.alert_id))
            .map(|a| (a.alert_id, self.composer.alert(a, false, now)))
            .collect();
        for (id, body) in due {
            if guard::check(&body, secret.as_deref()).is_err() {
                continue;
            }
            let message = OutboundMessage { text: body };
            if channel.send(&message, ATTEMPT_TIMEOUT).await.is_ok() {
                self.sent_unstored_ids().insert(id);
            }
        }
    }

    fn sent_unstored_ids(&self) -> std::sync::MutexGuard<'_, HashSet<AlertId>> {
        self.sent_unstored.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn tick_logged(&mut self) -> Result<Tick, StoreError> {
        if !self.try_acquire()? {
            return Ok(Tick::NotSender);
        }
        let view = self.source.current();
        self.record_channel_change(&view)?;
        self.produce_summary(&view)?;
        self.plan(&view)?;
        self.guard_overflow()?;
        self.deliver(&view).await?;
        self.channel_health(&view)?;
        self.account_health()?;
        Ok(Tick::Sent)
    }

    fn record_channel_change(&mut self, view: &ChannelView) -> Result<(), StoreError> {
        let cur = Known::of(&view.status);
        let prev = match self.known.take() {
            Some(known) => known,
            None => Known::from_log(self.store.snapshot()?.channel_change.as_deref()),
        };
        if let Some(change) = classify(&prev, &cur) {
            self.store.transact(&self.instance_id, |_| {
                vec![NewEntry::new(
                    EntryKind::ChannelChanged,
                    json!({"change": change}),
                )]
            })?;
        }
        self.known = Some(cur);
        Ok(())
    }

    fn queued(
        &self,
        kind: NotificationKind,
        alert_id: Option<AlertId>,
        severity: Severity,
        body: String,
    ) -> NewEntry {
        NewEntry::new(
            EntryKind::NotificationQueued,
            json!({
                "notification_id": NotificationId::generate(self.ids.as_ref()),
                "kind": kind,
                "alert_id": alert_id,
                "severity": severity,
                "body": body,
            }),
        )
    }

    /// `queued` (a `notification_queued` entry) followed by the attempt that delivered it.
    fn delivered_from_memory(queued: NewEntry, now: OffsetDateTime) -> Vec<NewEntry> {
        let id = queued.body["notification_id"].clone();
        let at = stamp(now);
        vec![
            queued,
            NewEntry::new(
                EntryKind::NotificationAttemptStarted,
                json!({"notification_id": id, "attempt_no": 1, "at": at}),
            ),
            NewEntry::new(
                EntryKind::NotificationAttemptOutcome,
                json!({
                    "notification_id": id,
                    "attempt_no": 1,
                    "outcome": AttemptOutcome::Accepted,
                    "next_attempt_at": null,
                }),
            ),
        ]
    }

    fn withdrawn(id: NotificationId, reason: &str) -> NewEntry {
        NewEntry::new(
            EntryKind::NotificationFinal,
            json!({"notification_id": id, "state": "withdrawn", "reason": reason}),
        )
    }

    /// Queue what is owed and withdraw what no longer is.
    fn plan(&self, view: &ChannelView) -> Result<(), StoreError> {
        let now = self.clock.now();
        let configured = view.status.is_configured();
        self.store.transact(&self.instance_id, |state| {
            let mut entries = Vec::new();
            if !configured {
                let reason = match view.status {
                    ChannelStatus::Invalid(_) => "not sent: the destination is not valid",
                    _ => "not sent: channel removed",
                };
                for n in state
                    .notifications
                    .values()
                    .filter(|n| n.state == NotificationState::Queued)
                {
                    entries.push(Self::withdrawn(n.notification_id, reason));
                }
                return entries;
            }
            let min = state.settings.min_severity;
            let mut withdrawn = queue::withdraw_cleared(state);
            withdrawn.extend(queue::reminders_to_withdraw(state));
            withdrawn.sort();
            withdrawn.dedup();
            for id in &withdrawn {
                entries.push(Self::withdrawn(
                    *id,
                    "the condition cleared before it was sent",
                ));
            }
            for action in queue::reminders_due(state, now) {
                for id in &action.supersede {
                    if !withdrawn.contains(id) {
                        entries.push(Self::withdrawn(*id, "replaced by a newer reminder"));
                    }
                }
                if let Some(alert) = state.alerts.get(&action.alert_id) {
                    entries.push(self.queued(
                        NotificationKind::Reminder,
                        Some(alert.alert_id),
                        alert.severity,
                        self.composer.alert(alert, true, now),
                    ));
                }
            }
            // Alerts sent from memory while the log was unwritable, now in the log (even when
            // they have cleared since): record the delivery they already had (FR-034).
            let mut from_memory: Vec<AlertId> = self.sent_unstored_ids().iter().copied().collect();
            from_memory.sort();
            let mut recorded = Vec::new();
            for id in from_memory {
                let Some(alert) = state.alerts.get(&id) else {
                    continue;
                };
                self.sent_unstored_ids().remove(&id);
                let has_own = state
                    .notifications
                    .values()
                    .any(|n| n.alert_id == Some(id) && n.kind == NotificationKind::Alert);
                if has_own {
                    continue;
                }
                recorded.push(id);
                let queued = self.queued(
                    NotificationKind::Alert,
                    Some(id),
                    alert.severity,
                    self.composer.alert(alert, false, now),
                );
                entries.extend(Self::delivered_from_memory(queued, now));
            }
            for alert in queue::alerts_to_queue(state, now, min) {
                if recorded.contains(&alert.alert_id) {
                    continue;
                }
                entries.push(self.queued(
                    NotificationKind::Alert,
                    Some(alert.alert_id),
                    alert.severity,
                    self.composer.alert(alert, false, now),
                ));
            }
            for alert in queue::recoveries_due(state) {
                entries.push(self.queued(
                    NotificationKind::Recovery,
                    Some(alert.alert_id),
                    Severity::Info,
                    self.composer.recovery(alert),
                ));
            }
            entries
        })?;
        Ok(())
    }

    /// The daily summary (FR-021): at `HH:05` UTC the sender folds the previous UTC day from the
    /// Instances' stored records, records it (`summary_produced`, late when the machine was off
    /// at the scheduled time), raises the `daily_summary` Info alert for the alert centre and,
    /// when the Operator takes Info and a channel works, queues the message. Once per day: the
    /// log's last summary date is the memory, so a takeover or restart never repeats it.
    fn produce_summary(&self, view: &ChannelView) -> Result<(), StoreError> {
        let state = self.store.snapshot()?;
        let now = self.clock.now();
        let Some(owed) = summary::due(
            now,
            state.settings.summary_hour,
            state.last_summary_date.as_deref(),
        ) else {
            return Ok(());
        };
        let mut trails = match &self.summaries {
            Some(source) => source(owed.date),
            None => summary::read_instances(&self.paths, owed.date),
        };
        for trail in &mut trails {
            trail.pending.unacknowledged_action_required =
                summary::unacknowledged_action_required(&state, &trail.instance_id);
        }
        let computed = summary::compute(owed.date, owed.late, &trails);
        let configured = view.status.is_configured();
        self.store.transact(&self.instance_id, |state| {
            // Another process may have produced it while the facts were read.
            let still_owed = summary::due(
                now,
                state.settings.summary_hour,
                state.last_summary_date.as_deref(),
            )
            .is_some_and(|d| d.date == owed.date);
            if !still_owed {
                return Vec::new();
            }
            let alert_id = AlertId::generate(self.ids.as_ref());
            let mut entries = vec![
                NewEntry::new(
                    EntryKind::SummaryProduced,
                    json!({"date": computed.date, "late": computed.late, "summary": computed}),
                ),
                NewEntry::new(
                    EntryKind::AlertRaised,
                    summary::alert_body(alert_id, &computed),
                ),
            ];
            if configured && state.settings.min_severity <= Severity::Info {
                entries.push(self.queued(
                    NotificationKind::Summary,
                    Some(alert_id),
                    Severity::Info,
                    self.composer.summary(&computed),
                ));
            }
            entries
        })?;
        Ok(())
    }

    /// Drop the oldest Info beyond the queue bound (FR-023).
    fn guard_overflow(&self) -> Result<(), StoreError> {
        self.store.transact(&self.instance_id, |state| {
            queue::overflow_victims(state)
                .into_iter()
                .map(|id| {
                    NewEntry::new(
                        EntryKind::NotificationFinal,
                        json!({"notification_id": id, "state": "dropped", "reason": "queue full"}),
                    )
                })
                .collect()
        })?;
        Ok(())
    }

    /// Send what is due, one step at a time, planning again after each (the rate window and the
    /// queue move as we go).
    async fn deliver(&self, view: &ChannelView) -> Result<(), StoreError> {
        let Some(channel) = view.channel.as_ref() else {
            return Ok(());
        };
        let secret = view.secret.as_ref().map(|s| s.expose_secret().to_owned());
        for _ in 0..(crate::alerts::thresholds::QUEUE_CAP * 2) {
            let now = self.clock.now();
            let state = self.store.snapshot()?;
            let Some(step) = queue::plan_sends(&state, now).into_iter().next() else {
                return Ok(());
            };
            match step {
                Step::Combine(ids) => self.combine(&state, &ids)?,
                Step::Send(id) => {
                    let Some(n) = state.notifications.get(&id) else {
                        return Ok(());
                    };
                    if let Err(class) = guard::check(&n.body, secret.as_deref()) {
                        self.block(id, class)?;
                        continue;
                    }
                    let attempt_no = n.attempts.len() as u32 + 1;
                    let started = stamp(now);
                    self.store.transact(&self.instance_id, |_| {
                        vec![NewEntry::new(
                            EntryKind::NotificationAttemptStarted,
                            json!({"notification_id": id, "attempt_no": attempt_no, "at": started}),
                        )]
                    })?;
                    let message = OutboundMessage {
                        text: n.body.clone(),
                    };
                    let result = channel.send(&message, ATTEMPT_TIMEOUT).await;
                    let after = self.clock.now();
                    let (outcome, next, give_up) = match result {
                        Ok(_) => (AttemptOutcome::Accepted, None, false),
                        Err(failure) => (
                            outcome_of(failure),
                            Some(after + queue::backoff(attempt_no)),
                            queue::gave_up(n, after),
                        ),
                    };
                    self.store.transact(&self.instance_id, |_| {
                        let mut entries = vec![NewEntry::new(
                            EntryKind::NotificationAttemptOutcome,
                            json!({
                                "notification_id": id,
                                "attempt_no": attempt_no,
                                "outcome": outcome,
                                "next_attempt_at": next.map(stamp),
                            }),
                        )];
                        if give_up {
                            entries.push(NewEntry::new(
                                EntryKind::NotificationFinal,
                                json!({
                                    "notification_id": id,
                                    "state": "not_delivered",
                                    "reason": "not delivered within 24 hours",
                                }),
                            ));
                        }
                        entries
                    })?;
                }
            }
        }
        Ok(())
    }

    /// The guard found forbidden content: do not send, record why (class only) and warn.
    fn block(&self, id: NotificationId, class: guard::FieldClass) -> Result<(), StoreError> {
        self.store.transact(&self.instance_id, |_| {
            let fields = DescriptionFields::ContentGuardBlocked {
                field_class: class.name().to_owned(),
            };
            vec![
                NewEntry::new(
                    EntryKind::NotificationFinal,
                    json!({"notification_id": id, "state": "blocked", "reason": class.name()}),
                ),
                NewEntry::new(
                    EntryKind::AlertRaised,
                    json!({
                        "alert_id": AlertId::generate(self.ids.as_ref()),
                        "alert_type": AlertType::ContentGuardBlocked,
                        "severity": AlertType::ContentGuardBlocked.severity(),
                        "scope": Scope::Account,
                        "subject": id.to_string(),
                        "description": fields,
                        "link": "/alerts",
                    }),
                ),
            ]
        })?;
        Ok(())
    }

    /// Replace the notifications over the per-minute allowance with one combined message.
    fn combine(&self, state: &AccountState, ids: &[NotificationId]) -> Result<(), StoreError> {
        let parts: Vec<_> = ids
            .iter()
            .filter_map(|id| state.notifications.get(id))
            .collect();
        let headlines: Vec<String> = parts
            .iter()
            .map(|n| n.body.lines().next().unwrap_or_default().to_owned())
            .collect();
        let severity = parts
            .iter()
            .map(|n| n.severity)
            .max()
            .unwrap_or(Severity::Info);
        let body = self.composer.combined(&headlines);
        self.store.transact(&self.instance_id, |_| {
            let mut entries: Vec<NewEntry> = parts
                .iter()
                .map(|n| Self::withdrawn(n.notification_id, "combined into one message"))
                .collect();
            entries.push(self.queued(NotificationKind::Combined, None, severity, body));
            entries
        })?;
        Ok(())
    }

    /// The channel-failure Warning after 15 minutes unreachable, and its clearing when a send
    /// succeeds again (FR-019). The channel-recovery notice is queued with the Warning so that it
    /// is the first thing sent once the channel works.
    fn channel_health(&self, view: &ChannelView) -> Result<(), StoreError> {
        if !view.status.is_configured() {
            return Ok(());
        }
        let now = self.clock.now();
        let key = crate::alerts::ConditionKey {
            alert_type: AlertType::ChannelFailure,
            scope: Scope::Account,
            subject: "channel".to_owned(),
        };
        self.store.transact(&self.instance_id, |state| {
            let unreachable = queue::unreachable_since(state);
            let active = state.active_alert(&key);
            match (unreachable, active) {
                (Some(since), None) if now - since > CHANNEL_FAILURE_AFTER => {
                    let alert_id = AlertId::generate(self.ids.as_ref());
                    let fields = DescriptionFields::ChannelFailure {
                        minutes: ((now - since).whole_minutes().max(0)) as u32,
                    };
                    let open = state
                        .notifications
                        .values()
                        .filter(|n| n.state.is_open())
                        .count();
                    let count = |f: fn(&NotificationState) -> bool| {
                        state
                            .notifications
                            .values()
                            .filter(|n| n.created_at >= since && f(&n.state))
                            .count()
                    };
                    let withdrawn = count(|s| matches!(s, NotificationState::Withdrawn { .. }));
                    let lost = count(|s| matches!(s, NotificationState::NotDelivered { .. }));
                    vec![
                        NewEntry::new(
                            EntryKind::AlertRaised,
                            json!({
                                "alert_id": alert_id,
                                "alert_type": AlertType::ChannelFailure,
                                "severity": AlertType::ChannelFailure.severity(),
                                "scope": Scope::Account,
                                "subject": "channel",
                                "description": fields,
                                "link": "/alerts",
                            }),
                        ),
                        self.queued(
                            NotificationKind::ChannelRecovery,
                            Some(alert_id),
                            Severity::Info,
                            self.composer.channel_recovery(
                                since,
                                now - since,
                                open,
                                withdrawn,
                                lost,
                            ),
                        ),
                    ]
                }
                (None, Some(alert)) => vec![NewEntry::new(
                    EntryKind::AlertCleared,
                    json!({
                        "alert_id": alert.alert_id,
                        "reason": crate::alerts::fold::ClearReason::ConditionAbsent,
                        "duration_s": (now - alert.raised_at).whole_seconds().max(0),
                        "seen_count": alert.seen_count,
                    }),
                )],
                _ => Vec::new(),
            }
        })?;
        Ok(())
    }

    /// The account-scoped health conditions (FR-031, FR-038): only the sender raises the clock
    /// offset and the exchange request limit, once per episode, and clears them when the figure is
    /// back within bounds. It also publishes the measurements as `health_measured`, at most once a
    /// minute, so every Instance's panel shows the same figures (research R16).
    fn account_health(&mut self) -> Result<(), StoreError> {
        let Some(source) = self.health.clone() else {
            return Ok(());
        };
        let measure = source();
        let mono = self.clock.monotonic();
        let write_now = self
            .health_written
            .is_none_or(|at| mono.saturating_sub(at) >= HEALTH_WRITE_EVERY);
        let now = self.clock.now();
        let page = format!("/instances/{}", self.instance_id);
        // (type, subject, whether the condition holds, the facts, the health item it links to)
        let conditions: [(AlertType, &str, bool, DescriptionFields, &str); 2] = [
            (
                AlertType::ClockOffset,
                "exchange",
                measure.clock_beyond_tolerance().is_some(),
                DescriptionFields::ClockOffset {
                    offset_ms: measure.clock_beyond_tolerance().unwrap_or(0),
                },
                "health-clock-offset",
            ),
            (
                AlertType::LimitAbove80,
                "exchange_request_limit",
                measure.request_limit_high(),
                DescriptionFields::LimitAbove80 {
                    limit: "exchange_request_limit".to_owned(),
                    share_percent: measure.request_share_percent().unwrap_or(0),
                },
                "health-request-limit",
            ),
        ];
        self.store.transact(&self.instance_id, |state| {
            let mut entries = Vec::new();
            if write_now {
                entries.push(NewEntry::new(
                    EntryKind::HealthMeasured,
                    json!({
                        "instance_id": self.instance_id.to_string(),
                        "at": stamp(measure.at),
                        "clock_offset_ms": measure.clock_offset_ms,
                        "request_used": measure.request_used,
                        "request_limit": measure.request_limit,
                    }),
                ));
            }
            for (alert_type, subject, holds, fields, item) in &conditions {
                let key = crate::alerts::ConditionKey {
                    alert_type: *alert_type,
                    scope: Scope::Account,
                    subject: (*subject).to_owned(),
                };
                match (holds, state.active_alert(&key)) {
                    (true, None) => entries.push(NewEntry::new(
                        EntryKind::AlertRaised,
                        json!({
                            "alert_id": AlertId::generate(self.ids.as_ref()),
                            "alert_type": alert_type,
                            "severity": alert_type.severity(),
                            "scope": Scope::Account,
                            "subject": subject,
                            "description": fields,
                            "link": format!("{page}#{item}"),
                        }),
                    )),
                    (false, Some(alert)) => entries.push(NewEntry::new(
                        EntryKind::AlertCleared,
                        json!({
                            "alert_id": alert.alert_id,
                            "reason": crate::alerts::fold::ClearReason::ConditionAbsent,
                            "duration_s": (now - alert.raised_at).whole_seconds().max(0),
                            "seen_count": alert.seen_count,
                        }),
                    )),
                    _ => {}
                }
            }
            entries
        })?;
        if write_now {
            self.health_written = Some(mono);
        }
        Ok(())
    }

    /// Run until `shutdown` turns true: tick every [`SENDER_TICK`] while the sender, otherwise try
    /// to take the lock every [`SENDER_RETRY`]. A failed tick is logged and retried.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        loop {
            let wait = match self.tick().await {
                Ok(Tick::Sent) => SENDER_TICK,
                Ok(Tick::NotSender) => SENDER_RETRY,
                Err(error) => {
                    tracing::warn!(%error, "the notification sender could not use the account log; retrying");
                    SENDER_TICK
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        let _ = self.release("stopped");
                        return;
                    }
                }
            }
        }
    }
}
