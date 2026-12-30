//! `AccountState`: everything the account log means, as a fold (data-model.md §4–§10).
//!
//! The fold is incremental: [`AccountState::apply`] advances the state by one entry, so a process
//! that already holds the state of the first N entries needs only the entries after N. Rebuilding
//! from the whole log and advancing entry by entry give the same state. Entries whose body cannot
//! be decoded are counted in `unreadable` and otherwise ignored; `actrader verify` reports them.

use std::collections::{BTreeMap, HashMap};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use super::store::{AccountEntry, EntryKind};
use super::{AlertId, AlertType, ConditionKey, NotificationId, Scope, Severity};

/// Why an alert stopped being active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClearReason {
    ConditionAbsent,
    InstanceStopped,
    NoInstanceRunning,
    SourceResolved,
}

/// Where an alert stands (data-model.md §4 "States").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertState {
    Active,
    Acknowledged,
    Dismissed,
    Resolved,
}

/// One alert episode: the fold of its `alert_raised`, `alert_seen`, `alert_cleared` and the
/// Operator's acknowledgement or dismissal.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub alert_id: AlertId,
    /// Account-log sequence of the `alert_raised` entry; the tie-break for ordering.
    pub seq: u64,
    pub key: ConditionKey,
    pub severity: Severity,
    /// The stored `DescriptionFields`; render with `describe`.
    pub description: Value,
    pub instance_label: Option<Value>,
    pub link: String,
    pub source_record: Option<String>,
    pub raised_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime,
    pub seen_count: u64,
    pub acknowledged_at: Option<OffsetDateTime>,
    pub dismissed_at: Option<OffsetDateTime>,
    pub cleared_at: Option<OffsetDateTime>,
    pub clear_reason: Option<ClearReason>,
    /// In memory only: false while the alert is held because the log could not be written
    /// (FR-034). Every alert the fold reads from the log is stored.
    pub stored: bool,
}

impl Alert {
    pub fn state(&self) -> AlertState {
        if self.cleared_at.is_some() {
            AlertState::Resolved
        } else if self.acknowledged_at.is_some() {
            AlertState::Acknowledged
        } else if self.dismissed_at.is_some() {
            AlertState::Dismissed
        } else {
            AlertState::Active
        }
    }

    /// Still suppressing duplicates (acknowledging or dismissing never stops suppression).
    pub fn is_active(&self) -> bool {
        self.cleared_at.is_none()
    }

    /// `cleared_at − raised_at`.
    pub fn duration(&self) -> Option<time::Duration> {
        self.cleared_at.map(|c| c - self.raised_at)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    Alert,
    Reminder,
    Recovery,
    Summary,
    ChannelRecovery,
    Combined,
    Test,
}

/// What one delivery attempt came to (data-model.md §7). Never the destination or a response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Accepted,
    CouldNotConnect,
    TimedOut,
    Refused { http: u16 },
    RateLimited,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryAttempt {
    pub attempt_no: u32,
    pub started_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub outcome: Option<AttemptOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationState {
    Queued,
    InFlight,
    Delivered { at: OffsetDateTime },
    NotDelivered { reason: String },
    Withdrawn { reason: String },
    Dropped,
    Blocked,
}

impl NotificationState {
    /// Still to be sent (queued or in flight).
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Queued | Self::InFlight)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub notification_id: NotificationId,
    pub kind: NotificationKind,
    pub alert_id: Option<AlertId>,
    pub severity: Severity,
    pub created_at: OffsetDateTime,
    pub body: String,
    pub state: NotificationState,
    pub attempts: Vec<DeliveryAttempt>,
    pub next_attempt_at: Option<OffsetDateTime>,
}

/// Account notification settings (data-model.md §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationSettings {
    pub min_severity: Severity,
    /// UTC hour of the daily summary, 0..=23.
    pub summary_hour: u8,
    pub last_visit_at: Option<OffsetDateTime>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            min_severity: Severity::Warning,
            summary_hour: 0,
            last_visit_at: None,
        }
    }
}

/// The latest "Send test notification" as the account log records it (data-model.md §13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTest {
    pub at: OffsetDateTime,
    /// `delivered`, `failed` or `still_trying`.
    pub result: String,
    pub attempts: u32,
    /// The plain reason of each failed attempt.
    pub reasons: Vec<String>,
}

/// Which process sends notifications, as the latest `sender_changed`/`sender_released` say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderState {
    pub instance_id: String,
    pub since: OffsetDateTime,
}

/// The whole account, folded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountState {
    pub alerts: HashMap<AlertId, Alert>,
    /// The one active alert per condition key.
    pub active: HashMap<ConditionKey, AlertId>,
    pub notifications: BTreeMap<NotificationId, Notification>,
    pub settings: NotificationSettings,
    pub sender: Option<SenderState>,
    /// Latest `test_notification` Operator Action.
    pub last_test: Option<LastTest>,
    /// Latest `channel_changed` (`configured`, `changed`, `removed`, `invalid`).
    pub channel_change: Option<String>,
    /// Latest `health_measured` body.
    pub health: Option<Value>,
    /// UTC date (`YYYY-MM-DD`) of the latest `summary_produced`.
    pub last_summary_date: Option<String>,
    /// Every `summary_produced`, by the day it covers: `(late, typed DailySummary)`.
    pub summaries: BTreeMap<String, (bool, Value)>,
    /// Per Instance: the last trail sequence whose point event has been raised.
    pub source_cursors: HashMap<String, u64>,
    /// Entries applied; equals the log's last `seq`.
    pub entries: u64,
    /// Entries whose body could not be decoded.
    pub unreadable: u64,
}

#[derive(Deserialize)]
struct Raised {
    alert_id: AlertId,
    alert_type: AlertType,
    severity: Severity,
    scope: Scope,
    subject: String,
    description: Value,
    #[serde(default)]
    instance_label: Option<Value>,
    link: String,
    #[serde(default)]
    source_record: Option<String>,
}

#[derive(Deserialize)]
struct Seen {
    alert_id: AlertId,
    seen_count: u64,
    #[serde(with = "time::serde::rfc3339")]
    last_seen_at: OffsetDateTime,
}

#[derive(Deserialize)]
struct Cleared {
    alert_id: AlertId,
    reason: ClearReason,
    #[serde(default)]
    seen_count: Option<u64>,
}

#[derive(Deserialize)]
struct OperatorAction {
    action: String,
    #[serde(default)]
    alert_id: Option<AlertId>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    new: Option<Value>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    attempts: Option<u32>,
    #[serde(default)]
    reasons: Vec<String>,
}

#[derive(Deserialize)]
struct LastVisit {
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
}

#[derive(Deserialize)]
struct Queued {
    notification_id: NotificationId,
    kind: NotificationKind,
    #[serde(default)]
    alert_id: Option<AlertId>,
    severity: Severity,
    body: String,
}

#[derive(Deserialize)]
struct AttemptStarted {
    notification_id: NotificationId,
    attempt_no: u32,
}

#[derive(Deserialize)]
struct AttemptResult {
    notification_id: NotificationId,
    attempt_no: u32,
    outcome: AttemptOutcome,
    #[serde(default, with = "time::serde::rfc3339::option")]
    next_attempt_at: Option<OffsetDateTime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FinalKind {
    Delivered,
    NotDelivered,
    Withdrawn,
    Dropped,
    Blocked,
}

#[derive(Deserialize)]
struct Final {
    notification_id: NotificationId,
    state: FinalKind,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Sender {
    instance_id: String,
}

#[derive(Deserialize)]
struct Channel {
    change: String,
}

#[derive(Deserialize)]
struct Summary {
    date: String,
    #[serde(default)]
    late: bool,
    #[serde(default)]
    summary: Value,
}

#[derive(Deserialize)]
struct Cursor {
    instance_id: String,
    trail_seq: u64,
}

fn decode<T: DeserializeOwned>(entry: &AccountEntry) -> Option<T> {
    serde_json::from_str(entry.body.get()).ok()
}

impl AccountState {
    /// Advance the state by one entry.
    pub fn apply(&mut self, entry: &AccountEntry) {
        self.entries = entry.seq;
        if self.apply_body(entry).is_none() {
            self.unreadable += 1;
        }
    }

    fn apply_body(&mut self, entry: &AccountEntry) -> Option<()> {
        let at = entry.at;
        match entry.kind {
            EntryKind::AlertRaised => {
                let b: Raised = decode(entry)?;
                let key = ConditionKey {
                    alert_type: b.alert_type,
                    scope: b.scope,
                    subject: b.subject,
                };
                // One active alert per key: a second raise for a live condition is ignored.
                if self.active.contains_key(&key) {
                    return Some(());
                }
                let point = key.alert_type.is_point_event();
                let alert = Alert {
                    alert_id: b.alert_id,
                    seq: entry.seq,
                    key: key.clone(),
                    severity: b.severity,
                    description: b.description,
                    instance_label: b.instance_label,
                    link: b.link,
                    source_record: b.source_record,
                    raised_at: at,
                    last_seen_at: at,
                    seen_count: 1,
                    acknowledged_at: None,
                    dismissed_at: None,
                    cleared_at: point.then_some(at),
                    clear_reason: point.then_some(ClearReason::SourceResolved),
                    stored: true,
                };
                if !point {
                    self.active.insert(key, b.alert_id);
                }
                self.alerts.insert(b.alert_id, alert);
            }
            EntryKind::AlertSeen => {
                let b: Seen = decode(entry)?;
                let alert = self.alerts.get_mut(&b.alert_id)?;
                alert.seen_count = alert.seen_count.max(b.seen_count);
                alert.last_seen_at = b.last_seen_at;
            }
            EntryKind::AlertCleared => {
                let b: Cleared = decode(entry)?;
                let alert = self.alerts.get_mut(&b.alert_id)?;
                if alert.cleared_at.is_none() {
                    alert.cleared_at = Some(at);
                    alert.clear_reason = Some(b.reason);
                    if let Some(n) = b.seen_count {
                        alert.seen_count = alert.seen_count.max(n);
                    }
                    if self.active.get(&alert.key) == Some(&b.alert_id) {
                        self.active.remove(&alert.key);
                    }
                }
            }
            EntryKind::OperatorAction => {
                let b: OperatorAction = decode(entry)?;
                match b.action.as_str() {
                    "alert_acknowledged" => {
                        let alert = self.alerts.get_mut(&b.alert_id?)?;
                        if alert.severity == Severity::ActionRequired
                            && alert.acknowledged_at.is_none()
                        {
                            alert.acknowledged_at = Some(at);
                        }
                    }
                    "alert_dismissed" => {
                        let alert = self.alerts.get_mut(&b.alert_id?)?;
                        if alert.severity != Severity::ActionRequired
                            && alert.dismissed_at.is_none()
                        {
                            alert.dismissed_at = Some(at);
                        }
                    }
                    "notification_setting_changed" => match b.key.as_deref()? {
                        "notify.min_severity" => {
                            self.settings.min_severity = serde_json::from_value(b.new?).ok()?;
                        }
                        "notify.summary_hour" => {
                            let hour = b.new?.as_u64().filter(|h| *h < 24)?;
                            self.settings.summary_hour = hour as u8;
                        }
                        _ => {}
                    },
                    "test_notification" => {
                        self.last_test = Some(LastTest {
                            at,
                            result: b.result?,
                            attempts: b.attempts.unwrap_or(0),
                            reasons: b.reasons,
                        });
                    }
                    _ => {}
                }
            }
            EntryKind::LastVisit => {
                let b: LastVisit = decode(entry)?;
                self.settings.last_visit_at = Some(b.at);
            }
            EntryKind::NotificationQueued => {
                let b: Queued = decode(entry)?;
                self.notifications.insert(
                    b.notification_id,
                    Notification {
                        notification_id: b.notification_id,
                        kind: b.kind,
                        alert_id: b.alert_id,
                        severity: b.severity,
                        created_at: at,
                        body: b.body,
                        state: NotificationState::Queued,
                        attempts: Vec::new(),
                        next_attempt_at: None,
                    },
                );
            }
            EntryKind::NotificationAttemptStarted => {
                let b: AttemptStarted = decode(entry)?;
                let n = self.notifications.get_mut(&b.notification_id)?;
                n.state = NotificationState::InFlight;
                n.next_attempt_at = None;
                n.attempts.push(DeliveryAttempt {
                    attempt_no: b.attempt_no,
                    started_at: at,
                    finished_at: None,
                    outcome: None,
                });
            }
            EntryKind::NotificationAttemptOutcome => {
                let b: AttemptResult = decode(entry)?;
                let n = self.notifications.get_mut(&b.notification_id)?;
                if let Some(a) = n.attempts.iter_mut().find(|a| a.attempt_no == b.attempt_no) {
                    a.finished_at = Some(at);
                    a.outcome = Some(b.outcome);
                }
                if b.outcome == AttemptOutcome::Accepted {
                    n.state = NotificationState::Delivered { at };
                    n.next_attempt_at = None;
                } else {
                    n.state = NotificationState::Queued;
                    n.next_attempt_at = b.next_attempt_at;
                }
            }
            EntryKind::NotificationFinal => {
                let b: Final = decode(entry)?;
                let n = self.notifications.get_mut(&b.notification_id)?;
                let reason = b.reason.unwrap_or_default();
                n.state = match b.state {
                    FinalKind::Delivered => NotificationState::Delivered { at },
                    FinalKind::NotDelivered => NotificationState::NotDelivered { reason },
                    FinalKind::Withdrawn => NotificationState::Withdrawn { reason },
                    FinalKind::Dropped => NotificationState::Dropped,
                    FinalKind::Blocked => NotificationState::Blocked,
                };
                n.next_attempt_at = None;
            }
            EntryKind::SenderChanged => {
                let b: Sender = decode(entry)?;
                self.sender = Some(SenderState {
                    instance_id: b.instance_id,
                    since: at,
                });
            }
            EntryKind::SenderReleased => {
                let b: Sender = decode(entry)?;
                if self
                    .sender
                    .as_ref()
                    .is_some_and(|s| s.instance_id == b.instance_id)
                {
                    self.sender = None;
                }
            }
            EntryKind::ChannelChanged => {
                let b: Channel = decode(entry)?;
                self.channel_change = Some(b.change);
            }
            EntryKind::HealthMeasured => {
                self.health = Some(decode(entry)?);
            }
            EntryKind::SummaryProduced => {
                let b: Summary = decode(entry)?;
                if self
                    .last_summary_date
                    .as_deref()
                    .is_none_or(|d| d < b.date.as_str())
                {
                    self.last_summary_date = Some(b.date.clone());
                }
                self.summaries.insert(b.date, (b.late, b.summary));
            }
            EntryKind::SourceCursor => {
                let b: Cursor = decode(entry)?;
                let cursor = self.source_cursors.entry(b.instance_id).or_insert(0);
                *cursor = (*cursor).max(b.trail_seq);
            }
        }
        Some(())
    }

    /// Alerts in log order (`seq`).
    pub fn alerts_in_order(&self) -> Vec<&Alert> {
        let mut all: Vec<&Alert> = self.alerts.values().collect();
        all.sort_by_key(|a| a.seq);
        all
    }

    /// The active alert of a condition, if any.
    pub fn active_alert(&self, key: &ConditionKey) -> Option<&Alert> {
        self.active.get(key).and_then(|id| self.alerts.get(id))
    }

    /// Notifications still to send, in backlog order: the channel-recovery notice first, then
    /// severity descending, then newest first (data-model.md §5 "Queue invariants"; the same
    /// order as `notify::queue::order`).
    pub fn queue(&self) -> Vec<&Notification> {
        let mut open: Vec<&Notification> = self
            .notifications
            .values()
            .filter(|n| n.state.is_open())
            .collect();
        let first = |n: &Notification| n.kind == NotificationKind::ChannelRecovery;
        open.sort_by(|a, b| {
            first(b)
                .cmp(&first(a))
                .then(b.severity.cmp(&a.severity))
                .then(b.created_at.cmp(&a.created_at))
                .then(b.notification_id.cmp(&a.notification_id))
        });
        open
    }
}
