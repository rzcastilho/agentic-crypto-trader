//! A hermetic notification rig for feature 013 (US2 backlog, content, webhook and sender tests):
//! an account harness with a manual clock, one Instance, a scripted `FakeChannel` behind a
//! `FixedChannelSource`, and helpers to seed alerts into the account log the way the evaluator
//! does and to read the fold back.
//! Include with `#[path = "common/notify_wire_rig.rs"] mod rig;` after `mod common;`.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use actrader::alerts::describe::DescriptionFields;
use actrader::alerts::fold::{AccountState, Notification, NotificationKind};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::alerts::{AlertId, AlertType, Scope};
use actrader::clock::Clock;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::notify::channel::{ChannelSource, FakeChannel, FixedChannelSource};
use actrader::notify::sender::Sender;
use serde_json::{Value, json};

use crate::common::account::AccountHarness;

/// The dashboard link base every test message carries.
pub const BASE: &str = "http://127.0.0.1:7777";

pub struct Rig {
    pub account: AccountHarness,
    pub store: Arc<AccountStore>,
    pub instance: InstanceId,
    pub channel: FakeChannel,
    pub source: FixedChannelSource,
}

impl Rig {
    /// One Instance, a channel that accepts everything.
    pub fn new() -> Self {
        let mut account = AccountHarness::new();
        let instance = account.add_instance();
        let clock: Arc<dyn Clock> = account.clock.clone();
        let store = Arc::new(AccountStore::open(&account.paths, clock).expect("account store"));
        let channel = FakeChannel::new();
        let source = FixedChannelSource::with_channel(Arc::new(channel.clone()));
        Self {
            account,
            store,
            instance,
            channel,
            source,
        }
    }

    /// Mark the daily summary of the day before the harness start as produced, for tests of other
    /// stories that run past `00:05` UTC and must not see a daily summary on a tick.
    pub fn summary_already_produced(&self) {
        let date = "2026-12-29";
        self.store
            .transact(&self.instance, |_| {
                vec![NewEntry::new(
                    EntryKind::SummaryProduced,
                    json!({"date": date, "late": false, "summary": {"date": date, "late": false, "instances": []}}),
                )]
            })
            .expect("seed the summary");
    }

    /// A sender for the rig's Instance over the rig's store.
    pub fn sender(&self) -> Sender {
        self.sender_for(self.instance, Arc::clone(&self.store), self.source.clone())
    }

    /// A sender for another Instance with its own store handle over the same data directory.
    pub fn other_sender(&self, instance: InstanceId) -> Sender {
        let clock: Arc<dyn Clock> = self.account.clock.clone();
        let store = Arc::new(AccountStore::open(&self.account.paths, clock).expect("store"));
        self.sender_for(instance, store, self.source.clone())
    }

    pub fn sender_for(
        &self,
        instance: InstanceId,
        store: Arc<AccountStore>,
        source: impl ChannelSource + 'static,
    ) -> Sender {
        let clock: Arc<dyn Clock> = self.account.clock.clone();
        let ids: Arc<dyn IdGenerator> = self.account.ids.clone();
        Sender::new(
            store,
            clock,
            ids,
            instance,
            Arc::new(source),
            self.account.paths.clone(),
            BASE,
        )
    }

    pub fn advance(&self, by: Duration) {
        self.account.advance(by);
    }

    pub fn secs(&self, s: u64) {
        self.advance(Duration::from_secs(s));
    }

    pub fn state(&self) -> Arc<AccountState> {
        self.store.snapshot().expect("snapshot")
    }

    /// Seed one alert for the rig's Instance (the evaluator's `alert_raised` entry).
    pub fn raise(
        &self,
        alert_type: AlertType,
        subject: &str,
        description: DescriptionFields,
        link: &str,
        label: Option<Value>,
    ) -> AlertId {
        let id = AlertId::generate(&*self.account.ids);
        let scope = serde_json::to_value(Scope::Instance(self.instance)).unwrap();
        self.store
            .transact(&self.instance, |_| {
                let mut body = json!({
                    "alert_id": id, "alert_type": alert_type,
                    "severity": alert_type.severity(), "scope": scope,
                    "subject": subject, "description": description, "link": link,
                });
                if let Some(label) = label {
                    body["instance_label"] = label;
                }
                vec![NewEntry::new(EntryKind::AlertRaised, body)]
            })
            .expect("seed an alert");
        id
    }

    pub fn raise_approval(&self, request: &str, pair: &str) -> AlertId {
        self.raise(
            AlertType::ApprovalPending,
            request,
            DescriptionFields::ApprovalPending { pair: pair.into() },
            &format!("/approval/{request}"),
            Some(json!({"name": "alpha", "mode": "paper", "pair": pair})),
        )
    }

    pub fn raise_halt(&self, rule: &str) -> AlertId {
        self.raise(
            AlertType::Halt,
            rule,
            DescriptionFields::Halt { rule: rule.into() },
            "/",
            Some(json!({"name": "alpha", "mode": "paper", "pair": "BTC/USDT"})),
        )
    }

    /// A point event (born resolved).
    pub fn raise_entry(&self, trade: &str, pair: &str) -> AlertId {
        self.raise(
            AlertType::Entry,
            trade,
            DescriptionFields::Entry { pair: pair.into() },
            "/",
            None,
        )
    }

    pub fn clear(&self, id: AlertId) {
        self.store
            .transact(&self.instance, |_| {
                vec![NewEntry::new(
                    EntryKind::AlertCleared,
                    json!({"alert_id": id, "reason": "source_resolved"}),
                )]
            })
            .expect("clear an alert");
    }

    /// The Operator sets the minimum severity: `info`, `warning`, `action_required`.
    pub fn set_min_severity(&self, text: &str) {
        self.store
            .transact(&"dashboard", |_| {
                vec![NewEntry::new(
                    EntryKind::OperatorAction,
                    json!({
                        "action": "notification_setting_changed",
                        "key": "notify.min_severity",
                        "new": text,
                    }),
                )]
            })
            .expect("setting");
    }

    /// Every notification of the fold, in id (creation) order.
    pub fn notifications(&self) -> Vec<Notification> {
        self.state().notifications.values().cloned().collect()
    }

    pub fn notifications_of(&self, kind: NotificationKind) -> Vec<Notification> {
        self.notifications()
            .into_iter()
            .filter(|n| n.kind == kind)
            .collect()
    }
}
