//! Shared helpers for settings tests (feature 011): a fake-clock advance to a candle close, a
//! dashboard POST client with the session secret, Origin and Host, a desk handle with an injected
//! token source and `IdGenerator`, and a reader for `operator_action` trail entries.
//!
//! Everything here works on types that exist before feature 011's own (the settings routes, the
//! `SettingsBook`); the helpers that need them are added with the tasks that introduce them.
//! Hermetic: manual clock, paused tokio time, loopback only.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

use actrader::approval::threshold::TokenSource;
use actrader::dashboard::control::ControlRoutes;
use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::market::driver::SharedMarket;
use serde_json::Value;
use time::OffsetDateTime;

use super::Response;
use super::approval::DashboardClient;
use super::control::{DeskRig, advance_candle};
use super::dashboard::{FixedSecret, Fixture, paper_file};
use super::execution::ExecRig;

/// Tokens `t1`, `t2`, ... so a test can name the confirm token it expects.
pub struct CountingTokens(AtomicU32);

impl CountingTokens {
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }
}

impl TokenSource for CountingTokens {
    fn next_token(&self) -> String {
        format!("t{}", self.0.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

/// Moves the fake clock (and the paused tokio clock) to the close of the candle that opened at
/// `open_time` and feeds that closed candle; returns the next candle's open time. A pending
/// settings change is promoted at this moment (data-model.md `SettingsBook.promote_at`).
pub async fn advance_to_candle_close(
    rig: &ExecRig,
    open_time: OffsetDateTime,
    ohlc: [&str; 4],
    volume: &str,
) -> OffsetDateTime {
    advance_candle(rig, open_time, ohlc, volume).await
}

/// A dashboard on loopback over a desk with an injected token source and the rig's
/// `IdGenerator`; `client` posts with the session secret, Origin and Host a real page sends.
pub struct SettingsRig {
    pub desk: DeskRig,
    pub client: DashboardClient,
    pub addr: SocketAddr,
    pub fixture: Fixture,
}

impl SettingsRig {
    /// A desk over a flat paper rig, served on a loopback port.
    pub async fn start() -> Self {
        Self::start_over(ExecRig::start()).await
    }

    pub async fn start_over(exec: ExecRig) -> Self {
        Self::start_failing_over(exec, 0).await
    }

    /// A rig whose trail fails the first `fail_first` append attempts.
    pub async fn start_failing(fail_first: u32) -> Self {
        Self::start_failing_over(ExecRig::start(), fail_first).await
    }

    async fn start_failing_over(exec: ExecRig, fail_first: u32) -> Self {
        let desk = DeskRig::start(exec, fail_first);
        let fixture = Fixture::new().with_paper_account(&paper_file("360", false));
        *desk.env.profiles_dir.lock().unwrap() = Some(fixture.paths.profiles_dir());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let record = actrader::store::read_record(
            &fixture
                .paths
                .record_file(&fixture.id.parse().expect("instance id")),
        )
        .expect("record");
        let market: SharedMarket = Arc::new(RwLock::new(None));
        let (source, _task) = actrader::dashboard::source::live(
            Arc::new(RwLock::new(record)),
            market,
            Arc::default(),
            fixture.records_dir(),
            desk.rig.harness.clock.clone(),
            actrader::dashboard::activity::ActivityLog::new(),
        );
        let routes = ControlRoutes::new(
            desk.desk.clone(),
            Arc::new(CountingTokens::new()),
            desk.rig.harness.ids.clone(),
            desk.rig.harness.clock.clone(),
        );
        let secret = SessionSecret::generate(&FixedSecret);
        let hex = secret.expose_hex();
        let app = actrader::dashboard::router_with_control(
            source,
            Guard::new(addr.port(), secret),
            Some(routes),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        Self {
            desk,
            client: DashboardClient::new(addr, hex),
            addr,
            fixture,
        }
    }

    /// `POST path` with a JSON body and the legitimate session secret, Origin and Host.
    pub async fn post(&self, path: &str, body: &Value) -> Response {
        self.client.post(path, body).await
    }

    /// `GET path` (the guard lets reads through without Origin or secret).
    pub async fn get(&self, path: &str) -> Response {
        self.client.get(path).await
    }

    /// The bodies of every `operator_action` entry on the trail, in order.
    pub fn operator_actions(&self) -> Vec<Value> {
        operator_actions(&self.desk)
    }
}

/// The bodies of every `operator_action` entry on the desk rig's trail, in order.
pub fn operator_actions(desk: &DeskRig) -> Vec<Value> {
    desk.trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .map(|(_, entry)| entry)
        .collect()
}

impl SettingsRig {
    /// A fresh one-time request id, drawn from the rig's injected generator.
    pub fn request_id(&self) -> String {
        use actrader::ids::IdGenerator as _;
        self.desk.rig.harness.ids.next_id().as_uuid().to_string()
    }

    /// `POST /api/settings/{key}` with a fresh request id; returns the response.
    pub async fn change(&self, key: &str, value: &str) -> Response {
        let id = self.request_id();
        self.change_with(key, value, &id).await
    }

    /// The same with a chosen request id.
    pub async fn change_with(&self, key: &str, value: &str, request_id: &str) -> Response {
        let body =
            serde_json::json!({ "request_id": request_id, "value": value, "confirm_token": null });
        self.post(&format!("/api/settings/{key}"), &body).await
    }

    /// The JSON of `GET /api/settings`.
    pub async fn settings_json(&self) -> Value {
        let response = self.get("/api/settings").await;
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str(&response.body).expect("json")
    }

    /// The `settings` row of `key` in `GET /api/settings`.
    pub async fn row(&self, key: &str) -> Value {
        self.settings_json().await["settings"]
            .as_array()
            .expect("settings")
            .iter()
            .find(|r| r["key"] == key)
            .cloned()
            .unwrap_or_else(|| panic!("no row {key}"))
    }
}

/// The parsed JSON body of a response.
pub fn json_of(response: &Response) -> Value {
    serde_json::from_str(&response.body).unwrap_or_else(|e| panic!("{e}: {}", response.body))
}
