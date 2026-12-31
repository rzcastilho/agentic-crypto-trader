//! Feature 014, contracts/dashboard-recovery-http.md (T029): the Instance page shows the recovery
//! panel with the four fixed lines and the offline history; `POST /instances/{id}/recovery/dismiss`
//! answers 303 and records `dismiss_recovery_summary` when nothing is unresolved, 409 for an
//! unresolved part or a summary that is not the latest, 403 without the session token; `api/state`
//! carries `liveness`, `offline`, `offline_periods` and `recovery`; after a successful recovery the
//! 013 health panel "reconciliation" item is healthy with the time of the last success.
//!
//! The finished recovery is written to the trail directly, as the recovery core writes it.
//! Hermetic: manual clock, sequence ids, loopback only.
mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration as StdDuration;

use actrader::alerts::store::AccountStore;
use actrader::approval::threshold::SequenceTokenSource;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{
    DetectedBy, OfflinePeriod, OfflineReason, RecoveryEntry, RecoveryEvent, RecoverySummary,
    SummaryApprovals, SummarySettings, SummarySkipped,
};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::control::desk::ControlDesk;
use actrader::dashboard::alerts_page::AlertsHandle;
use actrader::dashboard::control::ControlRoutes;
use actrader::dashboard::guard::{Guard, SESSION_HEADER, SessionSecret};
use actrader::domain::interval::Interval;
use actrader::domain::state::InstanceState;
use actrader::execution::task::SharedTrail;
use actrader::health::collect::HealthCollector;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::driver::SharedMarket;
use actrader::paths;
use common::Response;
use common::dashboard::{FixedSecret, Fixture, aget};
use serde_json::Value;
use time::OffsetDateTime;
use time::macros::datetime;

const NOW: OffsetDateTime = datetime!(2026-12-30 09:05:00 UTC);
const SINCE: OffsetDateTime = datetime!(2026-12-30 09:00:15 UTC);
const UNTIL: OffsetDateTime = datetime!(2026-12-30 09:03:41 UTC);

struct Rig {
    addr: SocketAddr,
    secret: String,
    fixture: Fixture,
    trail: SharedTrail,
    ids: Arc<SequenceIdGenerator>,
    instance: InstanceId,
    // Held so the control desk's channel stays open.
    _inbox: actrader::control::desk::DeskInbox,
}

fn period(ids: &SequenceIdGenerator) -> OfflinePeriod {
    OfflinePeriod {
        period_id: ids.next_id(),
        since: SINCE,
        until: UNTIL,
        duration_s: 206,
        reason: OfflineReason::InstanceNotRunning,
        missed_cycles: 3,
        detected_by: DetectedBy::Start,
    }
}

fn summary(
    ids: &SequenceIdGenerator,
    period: &OfflinePeriod,
    unreconciled: &[&str],
) -> RecoverySummary {
    RecoverySummary {
        summary_id: ids.next_id(),
        run_id: ids.next_id(),
        how_stopped: "unexpectedly".into(),
        offline_period_ref: Some(period.period_id),
        state_reached: InstanceState::Running,
        state_reason: "recovered".into(),
        position_change: "unchanged, stop confirmed".into(),
        fills_found: vec![],
        protection: None,
        orders: vec![],
        approvals: SummaryApprovals {
            expired: vec![],
            cancelled: vec![],
        },
        skipped: SummarySkipped {
            total: 3,
            first: Some(SINCE),
            last: Some(UNTIL),
            individually_recorded: 3,
        },
        settings: SummarySettings {
            resumed: true,
            not_applied: vec![],
        },
        reset_while_down: false,
        partial_records: vec![],
        unreconciled: unreconciled.iter().map(|s| (*s).to_owned()).collect(),
        pending: vec![],
        action_needed: None,
        part: 1,
    }
}

impl Rig {
    /// A live dashboard over an Instance whose trail the test writes; `with_alerts` adds the
    /// account store and a health collector, so the health panel exists.
    async fn start(with_alerts: bool) -> Self {
        let fixture = Fixture::new();
        paths::create_private_dir_all(&fixture.records_dir()).expect("records dir");
        let instance: InstanceId = fixture.id.parse().expect("instance id");
        let clock = Arc::new(ManualClock::new(NOW));
        let ids = Arc::new(SequenceIdGenerator::new());
        let checkpoint = fixture.paths.checkpoint_file(&instance);
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).expect("checkpoint");
        let writer = TrailWriter::open(
            &fixture.paths.trail_file(&instance),
            &checkpoint,
            clock.clone(),
        )
        .expect("trail writer");
        let trail: SharedTrail = Arc::new(Mutex::new(writer));

        let record =
            actrader::store::read_record(&fixture.paths.record_file(&instance)).expect("record");
        let market: SharedMarket = Arc::new(RwLock::new(None));
        let (source, _task) = actrader::dashboard::source::live(
            Arc::new(RwLock::new(record)),
            market,
            Arc::default(),
            fixture.records_dir(),
            clock.clone(),
            actrader::dashboard::activity::ActivityLog::new(),
        );
        let config = ResolvedConfig::with_defaults("BTC/USDT".parse().expect("pair"), Interval::M5);
        let (handle, inbox) = ControlDesk::channel(Arc::new(
            actrader::config::settings::SettingsInForce::from_resolved(&config, NOW),
        ));
        let routes = ControlRoutes::new(
            handle,
            Arc::new(SequenceTokenSource::new()),
            ids.clone(),
            clock.clone(),
        );
        routes.set_recovery_trail(Arc::clone(&trail));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let secret = SessionSecret::generate(&FixedSecret);
        let hex = secret.expose_hex();
        let guard = Guard::new(addr.port(), secret);
        let alerts = with_alerts.then(|| {
            let store = Arc::new(
                AccountStore::open(&fixture.paths, clock.clone() as Arc<dyn Clock>)
                    .expect("account store"),
            );
            let health = Arc::new(HealthCollector::new(
                clock.clone() as Arc<dyn Clock>,
                fixture.paths.market_file(&instance),
                true,
            ));
            AlertsHandle::new(
                store,
                ids.clone() as Arc<dyn IdGenerator>,
                fixture.id.clone(),
            )
            .with_health(health)
        });
        let app = actrader::dashboard::router_with_alerts(source, guard, Some(routes), alerts);
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        Self {
            addr,
            secret: hex,
            fixture,
            trail,
            ids,
            instance,
            _inbox: inbox,
        }
    }

    /// Append one `recovery` entry the way the recovery core does.
    fn write(&self, event: RecoveryEvent) {
        let entry = RecoveryEntry::new(self.ids.next_id(), self.instance, NOW, event);
        self.trail
            .lock()
            .unwrap()
            .append_recovery(&entry)
            .expect("append recovery entry");
    }

    /// A finished recovery: its closed offline period and its summary.
    fn recovered(&self, unreconciled: &[&str]) -> RecoverySummary {
        let period = period(&self.ids);
        let summary = summary(&self.ids, &period, unreconciled);
        self.write(RecoveryEvent::OfflinePeriod(period));
        self.write(RecoveryEvent::Summary(summary.clone()));
        summary
    }

    fn dismiss_path(&self) -> String {
        format!("/instances/{}/recovery/dismiss", self.instance)
    }

    fn headers(&self, session: bool) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Host".to_owned(), self.addr.to_string()),
            ("Origin".to_owned(), format!("http://{}", self.addr)),
            (
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ];
        if session {
            headers.push((SESSION_HEADER.to_owned(), self.secret.clone()));
        }
        headers
    }

    /// `POST` the form `summary_id=<id>` to the dismiss route.
    async fn dismiss(&self, summary_id: &str, session: bool) -> Response {
        let (addr, path, headers) = (self.addr, self.dismiss_path(), self.headers(session));
        let body = format!("summary_id={summary_id}");
        tokio::task::spawn_blocking(move || raw_post(addr, &path, &body, &headers))
            .await
            .expect("join")
    }

    /// `POST` the (empty) form to the reconcile route.
    async fn reconcile(&self, session: bool) -> Response {
        let path = format!("/instances/{}/reconcile", self.instance);
        let (addr, headers) = (self.addr, self.headers(session));
        tokio::task::spawn_blocking(move || raw_post(addr, &path, "", &headers))
            .await
            .expect("join")
    }

    async fn page(&self) -> String {
        let response = aget(self.addr, "/").await;
        assert_eq!(response.status, 200, "{}", response.body);
        response.body
    }

    async fn state(&self) -> Value {
        let response = aget(self.addr, "/api/state").await;
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str(&response.body).expect("state is JSON")
    }

    /// The `dismiss_recovery_summary` Operator Actions on the trail.
    fn dismissals(&self) -> usize {
        std::fs::read_to_string(self.fixture.paths.trail_file(&self.instance))
            .expect("trail")
            .lines()
            .filter(|l| l.contains("dismiss_recovery_summary"))
            .count()
    }
}

fn raw_post(addr: SocketAddr, path: &str, body: &str, headers: &[(String, String)]) -> Response {
    let mut text = format!("POST {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!(
        "Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ));
    let mut stream = TcpStream::connect_timeout(&addr, StdDuration::from_secs(3)).expect("connect");
    stream
        .set_read_timeout(Some(StdDuration::from_secs(5)))
        .expect("timeout");
    stream.write_all(text.as_bytes()).expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status code");
    Response {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn field(page: &str, name: &str) -> String {
    common::dashboard::field_text(page, name)
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[tokio::test]
async fn the_page_shows_the_four_fixed_lines_and_the_offline_history() {
    let rig = Rig::start(false).await;
    rig.recovered(&[]);
    let page = rig.page().await;

    assert!(page.contains("id=\"recovery\""), "{page}");
    assert!(field(&page, "recovery-offline").starts_with("offline:"));
    assert!(field(&page, "recovery-position").starts_with("position:"));
    assert!(field(&page, "recovery-state").starts_with("state:"));
    assert!(field(&page, "recovery-action-needed").starts_with("action needed:"));
    let order = [
        "recovery-offline",
        "recovery-position",
        "recovery-state",
        "recovery-action-needed",
    ]
    .map(|name| page.find(&format!("data-field=\"{name}\"")).unwrap());
    assert!(order.windows(2).all(|w| w[0] < w[1]), "fixed order");
    assert!(page.contains("unchanged, stop confirmed"));

    // The history lists the closed period with its since, until, duration, reason and misses.
    assert!(page.contains("id=\"offline-history\""), "{page}");
    assert!(page.contains("2026-12-30T09:00:15Z"));
    assert!(page.contains("2026-12-30T09:03:41Z"));
    assert!(page.contains("206 s"));
    assert!(page.contains("instance_not_running"));
    // Nothing unresolved: the dismiss control is there.
    assert!(page.contains("id=\"recovery-dismiss\""));
}

#[tokio::test]
async fn an_instance_that_never_recovered_shows_neither_panel_nor_history() {
    let rig = Rig::start(false).await;
    let page = rig.page().await;
    assert!(!page.contains("id=\"recovery\""));
    assert!(!page.contains("id=\"offline-history\""));
    let state = rig.state().await;
    assert_eq!(state["recovery"], Value::Null);
    assert_eq!(state["offline_periods"], serde_json::json!([]));
}

#[tokio::test]
async fn dismissing_the_latest_summary_is_recorded_and_hides_the_panel() {
    let rig = Rig::start(false).await;
    let summary = rig.recovered(&[]);

    let response = rig.dismiss(&summary.summary_id.to_string(), true).await;
    assert_eq!(response.status, 303, "{}", response.head);
    assert!(response.head.to_lowercase().contains("location: /"));
    assert_eq!(rig.dismissals(), 1, "the Operator Action is on the trail");

    let page = rig.page().await;
    assert!(!page.contains("id=\"recovery\""), "the panel is hidden");
    assert!(page.contains("id=\"offline-history\""), "the history stays");
    assert_eq!(rig.state().await["recovery"]["dismissed"], true);

    // A second dismissal of the same summary changes nothing and records nothing more.
    let again = rig.dismiss(&summary.summary_id.to_string(), true).await;
    assert_eq!(again.status, 303);
    assert_eq!(rig.dismissals(), 1);
}

#[tokio::test]
async fn an_unresolved_part_cannot_be_dismissed() {
    let rig = Rig::start(false).await;
    let summary = rig.recovered(&["quantity: records 1, venue 0.5"]);

    let page = rig.page().await;
    assert!(page.contains("id=\"recovery\""));
    assert!(
        !page.contains("id=\"recovery-dismiss\""),
        "no control: {page}"
    );
    assert!(page.contains("unresolved part"));

    let response = rig.dismiss(&summary.summary_id.to_string(), true).await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert!(
        response.body.contains("unresolved part"),
        "{}",
        response.body
    );
    assert!(response.body.contains("it stays until it is resolved"));
    assert_eq!(rig.dismissals(), 0);
    assert!(rig.page().await.contains("id=\"recovery\""));
}

#[tokio::test]
async fn only_the_latest_summary_can_be_dismissed() {
    let rig = Rig::start(false).await;
    let first = rig.recovered(&[]);
    let second = rig.recovered(&[]);

    let stale = rig.dismiss(&first.summary_id.to_string(), true).await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let unknown = rig
        .dismiss("00000000-0000-7000-8000-000000000000", true)
        .await;
    assert_eq!(unknown.status, 409);
    assert_eq!(rig.dismissals(), 0);

    let latest = rig.dismiss(&second.summary_id.to_string(), true).await;
    assert_eq!(latest.status, 303);
    assert_eq!(rig.dismissals(), 1);
}

#[tokio::test]
async fn a_dismissal_without_the_session_token_is_refused_and_records_nothing() {
    let rig = Rig::start(false).await;
    let summary = rig.recovered(&[]);
    let response = rig.dismiss(&summary.summary_id.to_string(), false).await;
    assert_eq!(response.status, 403, "{}", response.head);
    assert_eq!(rig.dismissals(), 0);
    assert!(rig.page().await.contains("id=\"recovery\""));
}

#[tokio::test]
async fn api_state_carries_the_liveness_offline_and_recovery_blocks() {
    let rig = Rig::start(false).await;
    let summary = rig.recovered(&["quantity: records 1, venue 0.5"]);
    let state = rig.state().await;

    assert_eq!(state["liveness"]["derived_failed"], false);
    assert!(state["liveness"].get("last_at").is_some());
    assert!(state.get("offline").is_some());
    let periods = state["offline_periods"]
        .as_array()
        .expect("offline_periods");
    assert_eq!(periods.len(), 1);
    assert_eq!(periods[0]["since"], "2026-12-30T09:00:15Z");
    assert_eq!(periods[0]["until"], "2026-12-30T09:03:41Z");
    assert_eq!(periods[0]["duration_s"], 206);
    assert_eq!(periods[0]["reason"], "instance_not_running");
    assert_eq!(periods[0]["missed_cycles"], 3);
    let recovery = &state["recovery"];
    assert_eq!(recovery["summary_id"], summary.summary_id.to_string());
    assert_eq!(recovery["state_reached"], "Running");
    assert_eq!(recovery["action_needed"], Value::Null);
    assert_eq!(
        recovery["unreconciled"][0],
        "quantity: records 1, venue 0.5"
    );
    assert_eq!(recovery["pending"], serde_json::json!([]));
    assert_eq!(recovery["dismissed"], false);
}

#[tokio::test]
async fn after_a_successful_recovery_the_reconciliation_item_is_healthy_with_the_time() {
    let rig = Rig::start(true).await;

    // Before any recovery the item is what the collector measures (paper: not applicable).
    let before: Value = serde_json::from_str(&aget(rig.addr, "/api/health").await.body).unwrap();
    let item = |body: &Value| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["item"] == "reconciliation")
            .cloned()
            .expect("reconciliation item")
    };
    assert_ne!(item(&before)["status"], "healthy");

    rig.recovered(&[]);
    let after: Value = serde_json::from_str(&aget(rig.addr, "/api/health").await.body).unwrap();
    let reading = item(&after);
    assert_eq!(reading["status"], "healthy", "{reading}");
    assert_eq!(reading["measured_at"], "2026-12-30T09:03:41Z");
    assert!(
        reading["figure"]
            .as_str()
            .unwrap()
            .contains("2026-12-30T09:03:41Z")
    );

    // The page's health section shows the same item.
    let page = rig.page().await;
    let start = page
        .find("data-health-item=\"reconciliation\"")
        .expect("item on the page");
    assert!(
        page[start..start + 400].contains("data-status=\"healthy\""),
        "{page}"
    );
}

#[tokio::test]
async fn a_recovery_with_an_unresolved_part_does_not_make_reconciliation_healthy() {
    let rig = Rig::start(true).await;
    rig.recovered(&["quantity: records 1, venue 0.5"]);
    let body: Value = serde_json::from_str(&aget(rig.addr, "/api/health").await.body).unwrap();
    let reading = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item"] == "reconciliation")
        .unwrap();
    assert_ne!(reading["status"], "healthy");
}

#[tokio::test]
async fn an_unresolved_part_offers_a_rerun_of_reconciliation_and_the_post_is_guarded() {
    let rig = Rig::start(false).await;
    rig.recovered(&["position.quantity: records 1, venue 0.5"]);

    let page = rig.page().await;
    assert!(page.contains("id=\"recovery-reconcile\""), "{page}");
    assert!(page.contains("Re-run reconciliation"), "{page}");
    assert!(!page.contains("id=\"recovery-dismiss\""), "{page}");

    // A request without the session token is refused; with it, the desk is asked and the page
    // is shown again.
    let refused = rig.reconcile(false).await;
    assert_eq!(refused.status, 403, "{}", refused.head);
    let accepted = rig.reconcile(true).await;
    assert_eq!(accepted.status, 303, "{}", accepted.body);
}

#[tokio::test]
async fn a_summary_with_nothing_unresolved_has_no_reconcile_button() {
    let rig = Rig::start(false).await;
    rig.recovered(&[]);
    assert!(!rig.page().await.contains("id=\"recovery-reconcile\""));
}
