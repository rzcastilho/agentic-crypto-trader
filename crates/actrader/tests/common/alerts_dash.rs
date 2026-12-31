//! Dashboard-over-the-account-store helpers for the alert centre tests (feature 013): a live or a
//! stored dashboard that serves the account store of a temporary data directory, and a seeder
//! that appends `alert_raised` / `alert_cleared` entries the way the evaluator does.
//! Include with `#[path = "common/alerts_dash.rs"] mod alerts_dash;` after `mod common;`.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use actrader::alerts::AlertId;
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::clock::FixedClock;
use actrader::dashboard::alerts_page::AlertsHandle;
use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::dashboard::source::{self, Liveness};
use actrader::ids::{IdGenerator, InstanceId};
use actrader::notify::channel::ChannelSource;
use serde_json::{Value, json};

use crate::common::Response;
use crate::common::account::AccountHarness;
use crate::common::dashboard::{FixedSecret, Fixture, request};

pub struct AlertsDash {
    pub addr: SocketAddr,
    pub secret: String,
    pub account: AccountHarness,
    pub store: Arc<AccountStore>,
    pub fixture: Fixture,
    /// The Instance behind the dashboard.
    pub writer: InstanceId,
}

impl AlertsDash {
    /// Seed one alert; `scope` is the Instance it belongs to.
    pub fn raise(
        &self,
        scope: InstanceId,
        alert_type: &str,
        severity: &str,
        subject: &str,
        description: Value,
        link: &str,
    ) -> AlertId {
        let id = AlertId::generate(&*self.account.ids);
        self.store
            .transact(&self.writer, |_| {
                vec![NewEntry::new(
                    EntryKind::AlertRaised,
                    json!({
                        "alert_id": id, "alert_type": alert_type, "severity": severity,
                        "scope": {"instance": scope}, "subject": subject,
                        "description": description, "link": link,
                        "instance_label": {"name": "alpha", "mode": "paper", "pair": "BTC/USDT"},
                    }),
                )]
            })
            .expect("seed an alert");
        id
    }

    pub fn clear(&self, id: AlertId) {
        self.store
            .transact(&self.writer, |_| {
                vec![NewEntry::new(
                    EntryKind::AlertCleared,
                    json!({"alert_id": id, "reason": "source_resolved"}),
                )]
            })
            .expect("clear an alert");
    }

    pub async fn get(&self, path: &str) -> Response {
        let (addr, path) = (self.addr, path.to_owned());
        tokio::task::spawn_blocking(move || request(addr, "GET", &path, &[]))
            .await
            .expect("join")
    }

    /// A state-changing request with the right Origin and session token.
    pub async fn post(&self, path: &str) -> Response {
        let (addr, path, secret) = (self.addr, path.to_owned(), self.secret.clone());
        tokio::task::spawn_blocking(move || {
            let origin = format!("http://{addr}");
            request(
                addr,
                "POST",
                &path,
                &[("Origin", &origin), ("x-actrader-session", &secret)],
            )
        })
        .await
        .expect("join")
    }

    pub async fn api_alerts(&self, query: &str) -> Value {
        let response = self.get(&format!("/api/alerts{query}")).await;
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str(&response.body).expect("JSON")
    }
}

fn handle(
    account: &AccountHarness,
    writer: InstanceId,
    channel: Option<Arc<dyn ChannelSource>>,
    test_timing: Option<actrader::notify::test_send::Timing>,
) -> (Arc<AccountStore>, AlertsHandle) {
    let store = Arc::new(
        AccountStore::open(&account.paths, account.clock.clone()).expect("open the account store"),
    );
    let ids: Arc<dyn IdGenerator> = account.ids.clone();
    let alerts = AlertsHandle::new(Arc::clone(&store), ids, writer.to_string());
    let alerts = match channel {
        Some(channel) => alerts.with_channel(channel, &account.paths),
        None => alerts,
    };
    let alerts = match test_timing {
        Some(timing) => alerts.with_test_timing(timing),
        None => alerts,
    };
    (store, alerts)
}

/// A live dashboard (running Instance) over the account store.
pub async fn live() -> AlertsDash {
    live_with(None, None).await
}

/// A live dashboard whose notification channel state comes from `channel`.
pub async fn live_with_channel(channel: Arc<dyn ChannelSource>) -> AlertsDash {
    live_with(Some(channel), None).await
}

/// [`live_with_channel`] whose test notification is paced by `timing` (real time, so a test of a
/// failing channel need not wait for the production 15 s).
pub async fn live_with_channel_and_test_timing(
    channel: Arc<dyn ChannelSource>,
    timing: actrader::notify::test_send::Timing,
) -> AlertsDash {
    live_with(Some(channel), Some(timing)).await
}

async fn live_with(
    channel: Option<Arc<dyn ChannelSource>>,
    test_timing: Option<actrader::notify::test_send::Timing>,
) -> AlertsDash {
    let fixture = Fixture::new();
    let account = AccountHarness::new();
    let writer: InstanceId = fixture.id.parse().expect("instance id");
    let (store, alerts) = handle(&account, writer, channel, test_timing);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let record = actrader::store::read_record(&fixture.paths.record_file(&writer)).unwrap();
    let (source, _task) = source::live(
        Arc::new(RwLock::new(record)),
        Arc::new(RwLock::new(None)),
        Arc::default(),
        fixture.records_dir(),
        Arc::new(FixedClock::new(
            time::macros::datetime!(2026-12-30 00:00:00 UTC),
        )),
        actrader::dashboard::activity::ActivityLog::new(),
    );
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router_with_alerts(
        source,
        Guard::new(addr.port(), secret),
        None,
        Some(alerts),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    AlertsDash {
        addr,
        secret: hex,
        account,
        store,
        fixture,
        writer,
    }
}

/// A dashboard over a reopened stopped Instance (no controls).
pub async fn stopped() -> AlertsDash {
    stopped_with(None).await
}

/// A stopped Instance's dashboard whose notification channel state comes from `channel`.
pub async fn stopped_with_channel(channel: Arc<dyn ChannelSource>) -> AlertsDash {
    stopped_with(Some(channel)).await
}

async fn stopped_with(channel: Option<Arc<dyn ChannelSource>>) -> AlertsDash {
    let test_timing = None;
    let fixture = Fixture::new();
    fixture.write_record("stopped", Some("2026-12-21T09:30:00Z"));
    let account = AccountHarness::new();
    let writer: InstanceId = fixture.id.parse().expect("instance id");
    let (store, alerts) = handle(&account, writer, channel, test_timing);
    let record = actrader::store::read_record(&fixture.paths.record_file(&writer)).unwrap();
    let source = source::stored(
        record,
        Liveness::NotAlive,
        fixture.records_dir(),
        time::macros::datetime!(2026-12-30 00:00:00 UTC),
    )
    .unwrap_or_else(|e| panic!("stored source: {}", e.render()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router_with_alerts(
        source,
        Guard::new(addr.port(), secret),
        None,
        Some(alerts),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    AlertsDash {
        addr,
        secret: hex,
        account,
        store,
        fixture,
        writer,
    }
}

pub fn approval(pair: &str) -> Value {
    json!({"type": "approval_pending", "pair": pair})
}

pub fn halt(rule: &str) -> Value {
    json!({"type": "halt", "rule": rule})
}

pub fn entry(pair: &str) -> Value {
    json!({"type": "entry", "pair": pair})
}
