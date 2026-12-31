//! Notification-sender rig (feature 013, US2): one account store over a temporary data directory,
//! a manual clock, a scripted `FakeChannel` behind a `FixedChannelSource`, and helpers that seed
//! alerts and Operator settings into the account log the way the evaluator and the dashboard do.
//! Include with `#[path = "common/notify_rig.rs"] mod notify_rig;` after `mod common;`.
//! Hermetic: manual clock, no network.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use actrader::alerts::fold::{AccountState, Alert, Notification, NotificationKind};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::alerts::{AlertId, AlertType, Scope, Severity};
use actrader::ids::InstanceId;
use actrader::notify::channel::{
    ChannelStatus, ChannelView, FakeChannel, FixedChannelSource, NotificationChannel,
};
use actrader::notify::sender::Sender;
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::common::account::AccountHarness;

/// The dashboard origin every composed link starts with.
pub const LINK_BASE: &str = "http://127.0.0.1:7777";

/// The daily summary of the day before the harness start was already produced, so tests of other
/// stories that run past `00:05` UTC do not see a daily summary on a tick.
fn seed_started_summary(store: &AccountStore, instance: &InstanceId) {
    let date = "2026-12-29";
    store
        .transact(instance, |_| {
            vec![NewEntry::new(
                EntryKind::SummaryProduced,
                json!({"date": date, "late": false, "summary": {"date": date, "late": false, "instances": []}}),
            )]
        })
        .expect("seed the summary owed at the start");
}

pub struct Rig {
    pub account: AccountHarness,
    pub store: Arc<AccountStore>,
    pub channel: FakeChannel,
    pub source: FixedChannelSource,
    /// The Instance that runs the sender and writes the alerts.
    pub me: InstanceId,
    subject_counter: std::cell::Cell<u64>,
}

impl Rig {
    pub fn new() -> Self {
        let mut account = AccountHarness::new();
        let me = account.add_instance();
        let store = Arc::new(
            AccountStore::open(&account.paths, account.clock.clone()).expect("open the store"),
        );
        seed_started_summary(&store, &me);
        let channel = FakeChannel::new();
        let source = FixedChannelSource::with_channel(Arc::new(channel.clone()));
        Self {
            account,
            store,
            channel,
            source,
            me,
            subject_counter: std::cell::Cell::new(0),
        }
    }

    /// A sender over the rig's store. Only one may live at a time (it holds `sender.lock`).
    pub fn sender(&self) -> Sender {
        Sender::new(
            Arc::clone(&self.store),
            self.account.clock.clone(),
            self.account.ids.clone(),
            self.me,
            Arc::new(self.source.clone()),
            self.account.paths.clone(),
            LINK_BASE,
        )
    }

    pub fn now(&self) -> OffsetDateTime {
        use actrader::clock::Clock;
        self.account.clock.now()
    }

    pub fn advance(&self, by: Duration) {
        self.account.advance(by);
    }

    pub fn advance_secs(&self, secs: u64) {
        self.advance(Duration::from_secs(secs));
    }

    pub fn state(&self) -> Arc<AccountState> {
        self.store.snapshot().expect("snapshot")
    }

    /// The channel is configured in the account's view but there is nothing to send with: queued
    /// notifications stay queued.
    pub fn configured_without_channel(&self) {
        self.source.set(ChannelView {
            status: ChannelStatus::Configured {
                masked: "…test".to_owned(),
                fingerprint: "test".to_owned(),
            },
            channel: None,
            secret: None,
        });
    }

    /// The channel is configured with `channel`, and `secret` as the destination value the guard
    /// must keep out of every message.
    pub fn use_channel(&self, channel: Arc<dyn NotificationChannel>, secret: Option<&str>) {
        self.source.set(ChannelView {
            status: ChannelStatus::Configured {
                masked: "…test".to_owned(),
                fingerprint: "test".to_owned(),
            },
            channel: Some(channel),
            secret: secret.map(|s| Arc::new(secrecy::SecretString::from(s.to_owned()))),
        });
    }

    fn next_subject(&self) -> String {
        let n = self.subject_counter.get() + 1;
        self.subject_counter.set(n);
        format!("subject-{n}")
    }

    fn scope_of(&self, alert_type: AlertType) -> Scope {
        match alert_type.scope_kind() {
            actrader::alerts::ScopeKind::Account => Scope::Account,
            _ => Scope::Instance(self.me),
        }
    }

    fn raised_entry(
        &self,
        id: AlertId,
        alert_type: AlertType,
        subject: &str,
        description: &Value,
        link: &str,
    ) -> NewEntry {
        NewEntry::new(
            EntryKind::AlertRaised,
            json!({
                "alert_id": id,
                "alert_type": alert_type,
                "severity": alert_type.severity(),
                "scope": self.scope_of(alert_type),
                "subject": subject,
                "description": description,
                "link": link,
                "instance_label": {"name": "alpha", "mode": "paper", "pair": "BTC/USDT"},
            }),
        )
    }

    /// One alert, as the evaluator writes it; the subject is unique unless given.
    pub fn raise_with(
        &self,
        alert_type: AlertType,
        subject: Option<&str>,
        description: Value,
        link: &str,
    ) -> AlertId {
        let id = AlertId::generate(&*self.account.ids);
        let subject = subject.map_or_else(|| self.next_subject(), str::to_owned);
        self.store
            .transact(&self.me, |_| {
                vec![self.raised_entry(id, alert_type, &subject, &description, link)]
            })
            .expect("seed an alert");
        id
    }

    /// An alert of `alert_type` with a plausible description and link.
    pub fn raise(&self, alert_type: AlertType) -> AlertId {
        let (description, link) = sample(alert_type);
        self.raise_with(alert_type, None, description, &link)
    }

    /// `count` alerts of one type written in a single transaction (distinct subjects).
    pub fn raise_many(&self, alert_type: AlertType, count: usize) -> Vec<AlertId> {
        let ids: Vec<AlertId> = (0..count)
            .map(|_| AlertId::generate(&*self.account.ids))
            .collect();
        let (description, link) = sample(alert_type);
        let subjects: Vec<String> = (0..count).map(|_| self.next_subject()).collect();
        self.store
            .transact(&self.me, |_| {
                ids.iter()
                    .zip(&subjects)
                    .map(|(id, subject)| {
                        self.raised_entry(*id, alert_type, subject, &description, &link)
                    })
                    .collect()
            })
            .expect("seed alerts");
        ids
    }

    /// A `halt` alert whose rule text is `rule` (the one field of a message the Operator-facing
    /// text interpolates).
    pub fn raise_halt(&self, rule: &str) -> AlertId {
        self.raise_with(
            AlertType::Halt,
            None,
            json!({"type": "halt", "rule": rule}),
            "/halt",
        )
    }

    pub fn clear(&self, id: AlertId) {
        self.store
            .transact(&self.me, |_| {
                vec![NewEntry::new(
                    EntryKind::AlertCleared,
                    json!({"alert_id": id, "reason": "source_resolved"}),
                )]
            })
            .expect("clear an alert");
    }

    /// The Operator changes the minimum severity: an account Operator Action.
    pub fn set_min_severity(&self, new: &str) {
        let previous = self.state().settings.min_severity;
        let action_id = AlertId::generate(&*self.account.ids);
        self.store
            .transact(&self.me, |_| {
                vec![NewEntry::new(
                    EntryKind::OperatorAction,
                    json!({
                        "action": "notification_setting_changed",
                        "key": "notify.min_severity",
                        "previous": previous,
                        "new": new,
                        "action_id": action_id,
                        "dashboard_instance_id": self.me.to_string(),
                        "outcome": "recorded",
                    }),
                )]
            })
            .expect("record the setting change");
    }

    /// A notification queued by hand (kind, severity and body as given), for bodies the
    /// composer would never produce.
    pub fn queue_raw(&self, kind: NotificationKind, severity: Severity, body: &str) {
        let id = actrader::alerts::NotificationId::generate(&*self.account.ids);
        self.store
            .transact(&self.me, |_| {
                vec![NewEntry::new(
                    EntryKind::NotificationQueued,
                    json!({
                        "notification_id": id,
                        "kind": kind,
                        "alert_id": null,
                        "severity": severity,
                        "body": body,
                    }),
                )]
            })
            .expect("queue a notification");
    }

    /// Notifications of one alert, oldest first.
    pub fn notifications_of(&self, alert: AlertId, kind: NotificationKind) -> Vec<Notification> {
        let state = self.state();
        let mut found: Vec<Notification> = state
            .notifications
            .values()
            .filter(|n| n.alert_id == Some(alert) && n.kind == kind)
            .cloned()
            .collect();
        found.sort_by_key(|n| (n.created_at, n.notification_id));
        found
    }

    /// Every notification of a kind, oldest first.
    pub fn all_of(&self, kind: NotificationKind) -> Vec<Notification> {
        let state = self.state();
        let mut found: Vec<Notification> = state
            .notifications
            .values()
            .filter(|n| n.kind == kind)
            .cloned()
            .collect();
        found.sort_by_key(|n| (n.created_at, n.notification_id));
        found
    }

    /// The alerts of one type, in log order.
    pub fn alerts_of(&self, alert_type: AlertType) -> Vec<Alert> {
        self.state()
            .alerts_in_order()
            .into_iter()
            .filter(|a| a.key.alert_type == alert_type)
            .cloned()
            .collect()
    }

    /// The one alert of a type; panics unless there is exactly one.
    pub fn only_alert(&self, alert_type: AlertType) -> Alert {
        let mut found = self.alerts_of(alert_type);
        assert_eq!(found.len(), 1, "exactly one {alert_type} alert: {found:?}");
        found.remove(0)
    }

    pub fn alert(&self, id: AlertId) -> Alert {
        self.state().alerts.get(&id).cloned().expect("the alert")
    }
}

/// A plausible description and link per alert type, for the types the notification tests use.
pub fn sample(alert_type: AlertType) -> (Value, String) {
    match alert_type {
        AlertType::ApprovalPending => (
            json!({"type": "approval_pending", "pair": "BTC/USDT"}),
            "/approval/req-1".to_owned(),
        ),
        AlertType::Halt => (
            json!({"type": "halt", "rule": "daily_loss"}),
            "/halt".to_owned(),
        ),
        AlertType::Entry => (
            json!({"type": "entry", "pair": "BTC/USDT"}),
            "/trail".to_owned(),
        ),
        AlertType::Exit => (
            json!({"type": "exit", "pair": "BTC/USDT"}),
            "/trail".to_owned(),
        ),
        AlertType::StaleData => (
            json!({"type": "stale_data", "kinds": ["candles"], "minutes": 10}),
            "/health".to_owned(),
        ),
        AlertType::UnprotectedPosition => (
            json!({"type": "unprotected_position", "pair": "BTC/USDT"}),
            "/positions".to_owned(),
        ),
        other => panic!("no sample description for {other}"),
    }
}

/// Texts of the messages the destination accepted that start with `prefix`.
pub fn sent_starting(channel: &FakeChannel, prefix: &str) -> Vec<String> {
    channel
        .sent()
        .into_iter()
        .filter(|t| t.starts_with(prefix))
        .collect()
}
