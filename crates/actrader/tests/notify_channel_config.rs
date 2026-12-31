//! US2 (013): how the notification channel is configured and shown (quickstart #15-#16, FR-015,
//! FR-028). The destination is read from the secret store (or the environment) only: no channel
//! means dashboard-only alerts without a warning, a non-https address is a problem that names the
//! file and key, a changed or removed destination takes effect at the next send, only the last four
//! characters ever appear, and the address is in no log line and no account-log entry.
//!
//! Hermetic: a manual clock and scripted channels over a temporary data directory; the one real
//! send goes to a closed loopback port. The process-level tests spawn the binary against loopback
//! stubs only.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actrader::alerts::{AlertType, Severity};
use actrader::dashboard::notifications::NotificationSummary;
use actrader::notify::channel::{
    ChannelSource, ChannelStatus, ChannelView, FakeChannel, FixedChannelSource,
    NotificationChannel, SendFailure,
};
use actrader::notify::destination::{self, Resolved, SecretChannelSource};
use actrader::notify::sender::Sender;
use actrader::notify::{DeliveryStatus, delivery_status};
use actrader::paths::Paths;
use actrader::secrets::{NOTIFICATION_DESTINATION_ENV_VAR, NOTIFICATION_DESTINATION_KEY};
use common::approval::DashboardClient;
use common::fake_binance::FakeBinance;
use common::{Home, Response};
use notify_rig::{LINK_BASE, Rig};
use serde_json::{Value, json};

// Each address carries a token that must be found nowhere but the secret store.
const TOKEN_A: &str = "LEAKCHECK-aaaa-71f3";
const URL_A: &str = "https://hooks.example.test/services/T1/B1/LEAKCHECK-aaaa-71f3";
const TOKEN_B: &str = "LEAKCHECK-bbbb-c0d4";
const URL_B: &str = "https://hooks.example.test/services/T1/B2/LEAKCHECK-bbbb-c0d4";
const TOKEN_C: &str = "LEAKCHECK-cccc-5d02";
/// A closed loopback port: the one real send of this file fails to connect.
const URL_C: &str = "https://127.0.0.1:1/hook/LEAKCHECK-cccc-5d02";
const TOKEN_PLAIN: &str = "LEAKCHECK-pppp-9e41";
const URL_PLAIN: &str = "http://hooks.example.test/plain/LEAKCHECK-pppp-9e41";
const NOT_CONFIGURED: &str =
    "Notifications: No channel configured; alerts are shown in the dashboard only";

// ---- captured logs (pattern of tests/dashboard_security.rs) ----

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
    type Writer = LogCapture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the process-wide capturing subscriber once (the sender and the server run on other
/// threads).
fn captured_logs() -> LogCapture {
    static CAPTURE: std::sync::OnceLock<LogCapture> = std::sync::OnceLock::new();
    CAPTURE
        .get_or_init(|| {
            let capture = LogCapture::default();
            tracing::subscriber::set_global_default(
                tracing_subscriber::fmt()
                    .with_env_filter(tracing_subscriber::EnvFilter::new("actrader=trace"))
                    .with_ansi(false)
                    .with_writer(capture.clone())
                    .finish(),
            )
            .expect("no other global subscriber in this test binary");
            capture
        })
        .clone()
}

fn logged(capture: &LogCapture) -> String {
    String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned()
}

/// Neither the addresses nor any token of them may be in a log line or in the raw account log.
fn assert_nothing_leaked(rig: &Rig, logs: &LogCapture) {
    let log = std::fs::read_to_string(rig.account.account_store_file()).unwrap_or_default();
    let lines = logged(logs);
    for needle in [
        URL_A,
        URL_B,
        URL_C,
        URL_PLAIN,
        TOKEN_A,
        TOKEN_B,
        TOKEN_C,
        TOKEN_PLAIN,
        "hooks.example.test",
    ] {
        assert!(!log.contains(needle), "{needle} is in alerts.jsonl:\n{log}");
        assert!(
            !lines.contains(needle),
            "{needle} is in a log line:\n{lines}"
        );
    }
}

// ---- a source that reads the secret store at every tick, with scripted channels ----

/// What the production source does (re-read the secret store at every call), with a scripted
/// channel per destination instead of a real webhook.
struct FileSource {
    paths: Paths,
    channels: Mutex<HashMap<String, FakeChannel>>,
}

impl FileSource {
    fn new(paths: Paths) -> Arc<Self> {
        Arc::new(Self {
            paths,
            channels: Mutex::new(HashMap::new()),
        })
    }

    /// The scripted channel behind one destination.
    fn fake(&self, destination: &str) -> FakeChannel {
        self.channels
            .lock()
            .unwrap()
            .entry(destination.to_owned())
            .or_default()
            .clone()
    }
}

impl ChannelSource for FileSource {
    fn current(&self) -> ChannelView {
        let resolved = destination::resolve(&self.paths, None);
        let status = resolved.status();
        match resolved {
            Resolved::Configured(d) => ChannelView {
                status,
                channel: Some(Arc::new(self.fake(d.expose())) as Arc<dyn NotificationChannel>),
                secret: Some(Arc::new(secrecy::SecretString::from(d.expose().to_owned()))),
            },
            _ => ChannelView {
                status,
                channel: None,
                secret: None,
            },
        }
    }
}

fn sender_over(rig: &Rig, source: Arc<dyn ChannelSource>) -> Sender {
    Sender::new(
        Arc::clone(&rig.store),
        rig.account.clock.clone(),
        rig.account.ids.clone(),
        rig.me,
        source,
        rig.account.paths.clone(),
        LINK_BASE,
    )
}

/// The `change` of every `channel_changed` entry, in order; each body is exactly that one key.
fn channel_changes(rig: &Rig) -> Vec<String> {
    rig.account
        .account_entries("channel_changed")
        .iter()
        .map(|entry| {
            let body = entry["body"].as_object().expect("a body");
            assert_eq!(
                body.len(),
                1,
                "a channel_changed entry carries no value: {body:?}"
            );
            body["change"].as_str().expect("a change").to_owned()
        })
        .collect()
}

fn delivery_of(rig: &Rig, alert: actrader::alerts::AlertId) -> DeliveryStatus {
    let state = rig.state();
    delivery_status(&state, &state.alerts[&alert])
}

// ---- quickstart #15: no channel, an invalid destination ----

#[tokio::test]
async fn no_channel_means_dashboard_only_alerts_and_no_warning() {
    let logs = captured_logs();
    let rig = Rig::new();
    let source = FileSource::new(rig.account.paths.clone());
    let mut sender = sender_over(&rig, source.clone());
    let alert = rig.raise(AlertType::ApprovalPending);

    sender.tick().await.expect("tick");
    // Long past the 15 minutes after which an unreachable channel is a Warning.
    for _ in 0..4 {
        rig.advance_secs(10 * 60);
        sender.tick().await.expect("tick");
    }

    assert!(matches!(
        destination::resolve(&rig.account.paths, None),
        Resolved::NotConfigured
    ));
    assert_eq!(
        destination::startup_line(&rig.account.paths, None, Severity::Warning),
        format!("{NOT_CONFIGURED}\n")
    );
    assert!(
        rig.account
            .account_entries("notification_queued")
            .is_empty()
    );
    assert!(
        rig.account
            .account_entries("notification_attempt_started")
            .is_empty()
    );
    assert!(
        channel_changes(&rig).is_empty(),
        "nothing changed: there was never a channel"
    );
    assert_eq!(
        rig.state().alerts.len(),
        1,
        "no warning, no channel-failure alert"
    );
    assert!(rig.alerts_of(AlertType::ChannelFailure).is_empty());
    assert_eq!(delivery_of(&rig, alert), DeliveryStatus::NotApplicable);
    assert_nothing_leaked(&rig, &logs);
}

#[tokio::test]
async fn a_non_https_destination_is_a_problem_naming_the_file_and_key() {
    let logs = captured_logs();
    let rig = Rig::new();
    let paths = rig.account.paths.clone();
    rig.account.write_destination(URL_PLAIN);

    let Resolved::Invalid(problem) = destination::resolve(&paths, None) else {
        panic!("a plain-http destination is not usable");
    };
    assert!(
        problem.starts_with("not configured: destination must start with https://"),
        "{problem}"
    );
    assert!(problem.contains(NOTIFICATION_DESTINATION_KEY), "{problem}");
    assert!(
        problem.contains(&paths.secrets_file().display().to_string()),
        "the file is named: {problem}"
    );
    assert!(
        problem.contains(NOTIFICATION_DESTINATION_ENV_VAR),
        "{problem}"
    );
    assert!(
        !problem.contains(TOKEN_PLAIN) && !problem.contains("hooks.example"),
        "{problem}"
    );
    assert_eq!(
        destination::startup_line(&paths, None, Severity::Warning),
        format!("Notifications: {problem}\n")
    );

    // The sender sends nothing, records the change (no value) and raises no warning.
    let source = FileSource::new(paths.clone());
    let mut sender = sender_over(&rig, source.clone());
    let alert = rig.raise(AlertType::ApprovalPending);
    sender.tick().await.expect("tick");
    rig.advance_secs(30 * 60);
    sender.tick().await.expect("tick");
    assert_eq!(channel_changes(&rig), ["invalid"]);
    assert!(
        rig.account
            .account_entries("notification_queued")
            .is_empty()
    );
    assert_eq!(delivery_of(&rig, alert), DeliveryStatus::NotApplicable);
    assert!(rig.alerts_of(AlertType::ChannelFailure).is_empty());

    // The Operator corrects the address; the alert still waiting for a channel goes out.
    rig.account.write_destination(URL_A);
    rig.advance_secs(2);
    sender.tick().await.expect("tick");
    assert_eq!(channel_changes(&rig), ["invalid", "configured"]);
    assert_eq!(source.fake(URL_A).sent().len(), 1);
    assert!(matches!(
        delivery_of(&rig, alert),
        DeliveryStatus::Delivered { .. }
    ));
    assert_nothing_leaked(&rig, &logs);
}

// ---- quickstart #16: changed and removed at re-read ----

#[tokio::test]
async fn a_changed_destination_is_used_at_the_next_send_and_a_removed_one_withdraws_what_waits() {
    let logs = captured_logs();
    let rig = Rig::new();
    let source = FileSource::new(rig.account.paths.clone());
    let mut sender = sender_over(&rig, source.clone());

    // The old destination refuses: the alert is pending after one attempt.
    source
        .fake(URL_A)
        .set_default(Err(SendFailure::Refused { http: 503 }));
    rig.account.write_destination(URL_A);
    let first = rig.raise(AlertType::ApprovalPending);
    sender.tick().await.expect("tick");
    assert_eq!(channel_changes(&rig), ["configured"]);
    assert!(matches!(
        delivery_of(&rig, first),
        DeliveryStatus::Pending { attempts: 1, .. }
    ));
    let summary = NotificationSummary::of(
        &rig.state(),
        destination::resolve(&rig.account.paths, None).status(),
    );
    let failure = summary
        .failure
        .as_ref()
        .expect("a delivery failure is shown");
    assert_eq!(failure.reason, "refused by the destination (HTTP 503)");
    assert_eq!(failure.attempts, 1);
    assert!(failure.next_retry_at.is_some());
    assert_eq!(summary.pending, 1);
    let cli = summary.cli_json();
    assert_eq!(cli["configured"], true);
    assert_eq!(cli["masked"], "…71f3");
    assert_eq!(cli["pending"], 1);
    assert_eq!(cli["failure"]["attempts"], 1);

    // The Operator changes the destination: the pending notification goes to the new one.
    source.fake(URL_B);
    rig.account.write_destination(URL_B);
    rig.advance_secs(31);
    sender.tick().await.expect("tick");
    assert_eq!(channel_changes(&rig), ["configured", "changed"]);
    assert_eq!(
        source.fake(URL_A).attempts(),
        1,
        "the old destination is not tried again"
    );
    assert_eq!(source.fake(URL_B).sent().len(), 1);
    assert!(matches!(
        delivery_of(&rig, first),
        DeliveryStatus::Delivered { .. }
    ));

    // The new destination refuses; then the Operator removes it: what waits is not sent.
    source
        .fake(URL_B)
        .set_default(Err(SendFailure::Refused { http: 500 }));
    let second = rig.raise(AlertType::UnprotectedPosition);
    rig.advance_secs(1);
    sender.tick().await.expect("tick");
    assert!(matches!(
        delivery_of(&rig, second),
        DeliveryStatus::Pending { attempts: 1, .. }
    ));
    let tries = source.fake(URL_B).attempts();
    std::fs::remove_file(rig.account.paths.secrets_file()).expect("remove the secret store");
    rig.advance_secs(1);
    sender.tick().await.expect("tick");
    assert_eq!(channel_changes(&rig), ["configured", "changed", "removed"]);
    assert_eq!(delivery_of(&rig, second), DeliveryStatus::Withdrawn);
    let finals = rig.account.account_entries("notification_final");
    let last = finals.last().expect("a final entry");
    assert_eq!(last["body"]["state"], "withdrawn");
    assert_eq!(last["body"]["reason"], "not sent: channel removed");

    // Later alerts are dashboard-only; the removed destination is never tried and no warning
    // is raised for it.
    let third = rig.raise(AlertType::Halt);
    rig.advance_secs(20 * 60);
    sender.tick().await.expect("tick");
    assert_eq!(delivery_of(&rig, third), DeliveryStatus::NotApplicable);
    assert_eq!(source.fake(URL_B).attempts(), tries);
    assert!(rig.alerts_of(AlertType::ChannelFailure).is_empty());
    assert_eq!(
        destination::startup_line(&rig.account.paths, None, Severity::Warning),
        format!("{NOT_CONFIGURED}\n")
    );
    assert_nothing_leaked(&rig, &logs);
}

// ---- the mask ----

#[test]
fn the_masked_destination_shows_only_its_last_four_characters() {
    let logs = captured_logs();
    assert_eq!(destination::mask(URL_A), "…71f3");
    assert_eq!(destination::mask(URL_B), "…c0d4");

    let rig = Rig::new();
    rig.account.write_destination(URL_A);
    let resolved = destination::resolve(&rig.account.paths, None);
    let debug = format!("{resolved:?}");
    assert!(
        !debug.contains(TOKEN_A) && !debug.contains("hooks.example"),
        "{debug}"
    );
    let ChannelStatus::Configured {
        masked,
        fingerprint,
    } = resolved.status()
    else {
        panic!("a https destination is configured");
    };
    assert_eq!(masked, "…71f3");
    assert_eq!(masked.chars().count(), 5);
    assert!(!fingerprint.contains(TOKEN_A) && fingerprint != URL_A);
    assert_eq!(
        destination::startup_line(&rig.account.paths, None, Severity::Warning),
        "Notifications: configured (…71f3), minimum Warning\n"
    );
    assert_eq!(
        destination::startup_line(&rig.account.paths, None, Severity::Info),
        "Notifications: configured (…71f3), minimum Info\n"
    );

    // The secret store comes first; the environment is the fallback.
    let empty = Rig::new();
    let Resolved::Configured(from_env) =
        destination::resolve(&empty.account.paths, Some(URL_B.into()))
    else {
        panic!("the environment carries a https destination");
    };
    assert_eq!(from_env.masked(), "…c0d4");
    let Resolved::Configured(from_file) =
        destination::resolve(&rig.account.paths, Some(URL_B.into()))
    else {
        panic!("the store carries a https destination");
    };
    assert_eq!(from_file.masked(), "…71f3");
    assert_nothing_leaked(&rig, &logs);
}

// ---- the address is in no log line and no log entry, through every step ----

#[tokio::test]
async fn the_destination_appears_in_no_log_line_and_no_account_log_entry() {
    let logs = captured_logs();
    let rig = Rig::new();
    let paths = rig.account.paths.clone();

    // Configure, send successfully, change, remove (the scripted channel).
    let source = FileSource::new(paths.clone());
    let mut sender = sender_over(&rig, source.clone());
    rig.account.write_destination(URL_A);
    rig.raise(AlertType::ApprovalPending);
    sender.tick().await.expect("tick");
    assert_eq!(source.fake(URL_A).sent().len(), 1, "send success");
    rig.account.write_destination(URL_B);
    source.fake(URL_B).set_default(Err(SendFailure::TimedOut));
    rig.raise(AlertType::Halt);
    rig.advance_secs(1);
    sender.tick().await.expect("tick");
    assert_eq!(source.fake(URL_B).attempts(), 1, "send failure");
    std::fs::remove_file(paths.secrets_file()).expect("remove");
    rig.advance_secs(1);
    sender.tick().await.expect("tick");
    sender.release("test").expect("release the sender lock");
    drop(sender);
    assert_eq!(channel_changes(&rig), ["configured", "changed", "removed"]);

    // The production source, whose send really fails (nothing listens on the loopback port).
    rig.account.write_destination(URL_C);
    let pending = rig.raise(AlertType::StaleData);
    let mut real = sender_over(&rig, Arc::new(SecretChannelSource::new(paths.clone())));
    rig.advance_secs(1);
    real.tick().await.expect("tick");
    let state = rig.state();
    let own = state
        .notifications
        .values()
        .find(|n| n.alert_id == Some(pending))
        .expect("the alert was queued for the real channel");
    assert_eq!(own.attempts.len(), 1, "one real attempt was made");
    assert!(
        own.attempts[0]
            .outcome
            .is_some_and(|o| o != actrader::alerts::fold::AttemptOutcome::Accepted),
        "{own:?}"
    );
    let outcomes = rig.account.account_entries("notification_attempt_outcome");
    assert!(!outcomes.is_empty());
    rig.advance_secs(60);
    real.tick().await.expect("tick");
    assert_nothing_leaked(&rig, &logs);
}

// ---- the dashboard: settings page, status route, minimum severity ----

fn view(status: ChannelStatus) -> Arc<FixedChannelSource> {
    Arc::new(FixedChannelSource::new(ChannelView {
        status,
        channel: None,
        secret: None,
    }))
}

fn configured(url: &str) -> ChannelStatus {
    ChannelStatus::Configured {
        masked: destination::mask(url),
        fingerprint: destination::fingerprint(url),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_page_lists_the_channel_under_the_dependencies_with_what_is_sent_to_it() {
    let logs = captured_logs();
    let dash = alerts_dash::stopped_with_channel(view(configured(URL_A))).await;
    let page = dash.get("/settings").await;
    assert_eq!(page.status, 200, "{}", page.body);
    for text in [
        "Notifications (account-wide)",
        "configured (<span data-field=\"notify-masked\">…71f3</span>)",
        "Minimum severity sent",
        "data-dependency=\"notification-channel\"",
        "notification channel",
        "receives: severity, type, description, Instance label, time, dashboard link, approval proposal summary",
    ] {
        assert!(
            page.body.contains(text),
            "{text} missing from:\n{}",
            page.body
        );
    }
    // The destination is configured outside the dashboard: no input for it, and it is never shown.
    assert!(!page.body.contains("<input"), "{}", page.body);
    for secret in [URL_A, TOKEN_A, "hooks.example.test"] {
        assert!(!page.body.contains(secret), "{secret} is on the page");
    }

    let none = alerts_dash::stopped_with_channel(view(ChannelStatus::NotConfigured)).await;
    let page = none.get("/settings").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("not configured"), "{}", page.body);
    assert!(page.body.contains("shown in the dashboard only"));
    assert!(page.body.contains(NOTIFICATION_DESTINATION_KEY));
    assert!(page.body.contains(NOTIFICATION_DESTINATION_ENV_VAR));
    assert!(
        page.body
            .contains(&none.account.paths.secrets_file().display().to_string()),
        "the file to edit is named: {}",
        page.body
    );
    assert!(
        page.body
            .contains("data-dependency=\"notification-channel\"")
    );

    let problem = "not configured: destination must start with https:// (edit notification_destination in /x/secrets.toml)";
    let bad = alerts_dash::stopped_with_channel(view(ChannelStatus::Invalid(problem.into()))).await;
    let page = bad.get("/settings").await;
    assert!(
        page.body.contains("destination must start with https://"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("notification_destination in /x/secrets.toml")
    );
    assert!(!logged(&logs).contains(TOKEN_A));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_status_route_reports_the_channel_without_the_address() {
    let dash = alerts_dash::live_with_channel(view(configured(URL_A))).await;
    let response = dash.get("/api/notifications/status").await;
    assert_eq!(response.status, 200, "{}", response.body);
    let status: Value = serde_json::from_str(&response.body).expect("JSON");
    assert_eq!(status["configured"], true);
    assert_eq!(status["masked"], "…71f3");
    assert_eq!(status["pending"], 0);
    assert_eq!(status["not_delivered"], 0);
    assert_eq!(status["dropped"], 0);
    assert_eq!(status["failure"], Value::Null);
    assert!(status.get("problem").is_none());
    for secret in [URL_A, TOKEN_A] {
        assert!(!response.body.contains(secret));
    }

    let none = alerts_dash::live_with_channel(view(ChannelStatus::NotConfigured)).await;
    let status: Value =
        serde_json::from_str(&none.get("/api/notifications/status").await.body).expect("JSON");
    assert_eq!(status["configured"], false);
    assert!(status.get("masked").is_none() && status.get("problem").is_none());

    let problem = "not configured: destination must start with https:// (edit notification_destination in /x/secrets.toml)";
    let bad = alerts_dash::live_with_channel(view(ChannelStatus::Invalid(problem.into()))).await;
    let status: Value =
        serde_json::from_str(&bad.get("/api/notifications/status").await.body).expect("JSON");
    assert_eq!(status["configured"], false);
    assert_eq!(status["problem"], problem);

    // Without a state of the channel the dashboard says it has none.
    let bare = alerts_dash::live().await;
    let status: Value =
        serde_json::from_str(&bare.get("/api/notifications/status").await.body).expect("JSON");
    assert_eq!(status["configured"], false);
}

fn error_parts(response: &Response) {
    let body: Value = serde_json::from_str(&response.body).expect("JSON error");
    for part in ["what_happened", "what_system_did", "what_to_do"] {
        assert!(
            body[part].as_str().is_some_and(|t| !t.is_empty()),
            "{part}: {body}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_minimum_severity_route_records_an_operator_action_and_refuses_bad_requests() {
    let dash = alerts_dash::live_with_channel(view(configured(URL_A))).await;
    let client = DashboardClient::new(dash.addr, dash.secret.clone());
    let path = "/api/settings/notify.min_severity";

    let ok = client.post(path, &json!({"value": "info"})).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let body: Value = serde_json::from_str(&ok.body).expect("JSON");
    assert_eq!(body["previous"], "warning");
    assert_eq!(body["new"], "info");
    assert!(body["at"].is_string());
    assert_eq!(
        dash.store.snapshot().unwrap().settings.min_severity,
        Severity::Info
    );
    let actions = dash.account.account_entries("operator_action");
    assert_eq!(actions.len(), 1, "{actions:?}");
    let action = &actions[0]["body"];
    assert_eq!(action["action"], "notification_setting_changed");
    assert_eq!(action["key"], "notify.min_severity");
    assert_eq!(action["previous"], "warning");
    assert_eq!(action["new"], "info");
    assert_eq!(action["outcome"], "recorded");
    assert!(action["action_id"].is_string() && action["dashboard_instance_id"].is_string());

    let again = client
        .post(path, &json!({"value": "action_required"}))
        .await;
    let body: Value = serde_json::from_str(&again.body).expect("JSON");
    assert_eq!(
        (body["previous"].as_str(), body["new"].as_str()),
        (Some("info"), Some("action_required"))
    );

    // The page shows the value in force and the current choice.
    let page = dash.get("/alerts").await;
    assert_eq!(page.status, 200);
    let status: Value =
        serde_json::from_str(&dash.get("/api/notifications/status").await.body).expect("JSON");
    assert_eq!(status["min_severity"], "action_required");

    // Bad values and bodies: 400 in three parts, nothing recorded.
    let before = dash.account.read_account_log().len();
    for bad in [
        json!({"value": "loud"}),
        json!({"value": ""}),
        json!({"value": 3}),
        json!({}),
        json!({"value": "info", "extra": 1}),
    ] {
        let response = client.post(path, &bad).await;
        assert_eq!(response.status, 400, "{bad}: {}", response.body);
        error_parts(&response);
    }
    assert_eq!(dash.account.read_account_log().len(), before);

    // The request guard: no token, no change.
    let mut headers = client.headers();
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("x-actrader-session"));
    let refused = client
        .post_with(path, &json!({"value": "info"}), headers)
        .await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(
        dash.store.snapshot().unwrap().settings.min_severity,
        Severity::ActionRequired
    );

    // A reopened stopped Instance cannot change it.
    let stopped = alerts_dash::stopped_with_channel(view(configured(URL_A))).await;
    let client = DashboardClient::new(stopped.addr, stopped.secret.clone());
    let response = client.post(path, &json!({"value": "info"})).await;
    assert_eq!(response.status, 409, "{}", response.body);
    error_parts(&response);
    assert!(
        stopped
            .account
            .account_entries("operator_action")
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_alert_shows_its_delivery_status_and_attempts() {
    let rig = Rig::new();
    let source = FileSource::new(rig.account.paths.clone());
    let mut sender = sender_over(&rig, source.clone());
    rig.account.write_destination(URL_A);
    source
        .fake(URL_A)
        .set_default(Err(SendFailure::CouldNotConnect));
    let alert = rig.raise(AlertType::ApprovalPending);
    let quiet = rig.raise(AlertType::Entry);
    sender.tick().await.expect("tick");

    // The same account log behind a dashboard (the dashboard reads the file; the rig wrote it).
    let dash = alerts_dash::live().await;
    std::fs::copy(
        rig.account.account_store_file(),
        dash.account.account_store_file(),
    )
    .expect("copy the log");
    let view = dash.api_alerts("").await;
    let find = |id: actrader::alerts::AlertId| {
        view["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["alert_id"] == id.to_string())
            .cloned()
            .expect("the alert is listed")
    };
    let pending = find(alert);
    assert_eq!(pending["delivery"]["status"], "pending");
    assert_eq!(pending["delivery"]["attempts"], 1);
    assert!(pending["delivery"]["next_attempt_at"].is_string());
    assert!(
        pending["delivery"]["text"]
            .as_str()
            .unwrap()
            .contains("waiting to be sent"),
        "{pending}"
    );
    let info = find(quiet);
    assert_eq!(info["delivery"]["status"], "not_applicable");
    assert_eq!(info["delivery"]["attempts"], 0);

    let page = dash.get("/alerts").await;
    assert!(
        page.body.contains("data-delivery=\"pending\""),
        "{}",
        page.body
    );
    assert!(page.body.contains("waiting to be sent (1 attempts)"));
    let detail = dash.get(&format!("/alerts/{alert}")).await;
    assert!(detail.body.contains("data-delivery=\"pending\""));
    assert!(detail.body.contains("could not connect"), "{}", detail.body);
}

// ---- process level: the startup line, the settings page and `status` of a real Instance ----

fn write_secret_destination(home: &Home, url: &str) {
    let file = Paths::from_home(home.path()).secrets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        format!("{NOTIFICATION_DESTINATION_KEY} = \"{url}\"\n"),
    )
    .unwrap();
    actrader::paths::tighten_permissions(&file).unwrap();
}

fn notifications_line(summary: &str) -> &str {
    summary
        .lines()
        .find(|l| l.starts_with("Notifications:"))
        .unwrap_or_else(|| panic!("no Notifications: line in:\n{summary}"))
}

#[test]
fn the_startup_summary_says_whether_a_channel_is_configured() {
    // Not configured: dashboard only.
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    assert_eq!(notifications_line(&started.summary), NOT_CONFIGURED);

    // Configured in the secret store: masked, with the minimum severity (Warning by default).
    let home = Home::new();
    write_secret_destination(&home, URL_C);
    let started = home.start(&["BTC/USDT", "1h"]);
    assert_eq!(
        notifications_line(&started.summary),
        "Notifications: configured (…5d02), minimum Warning"
    );
    assert!(!started.summary.contains("LEAKCHECK") && !started.summary.contains("127.0.0.1:1/"));

    // Configured in the environment.
    let home = Home::new().with_env(NOTIFICATION_DESTINATION_ENV_VAR, URL_C);
    let started = home.start(&["BTC/USDT", "1h"]);
    assert_eq!(
        notifications_line(&started.summary),
        "Notifications: configured (…5d02), minimum Warning"
    );

    // A destination that is not https: the problem, with the file and key.
    let home = Home::new();
    write_secret_destination(&home, URL_PLAIN);
    let started = home.start(&["BTC/USDT", "1h"]);
    let line = notifications_line(&started.summary);
    assert!(
        line.starts_with("Notifications: not configured: destination must start with https://"),
        "{line}"
    );
    assert!(line.contains(NOTIFICATION_DESTINATION_KEY), "{line}");
    assert!(
        line.contains(
            &Paths::from_home(home.path())
                .secrets_file()
                .display()
                .to_string()
        ),
        "{line}"
    );
    assert!(!started.summary.contains("LEAKCHECK") && !started.summary.contains("hooks.example"));
}

#[test]
fn the_settings_page_and_the_status_route_of_a_running_instance_show_the_channel() {
    // The clock agrees with the exchange and the feed is live, so the running Instance has no
    // health alert to add to the account log while `status` is checked against it.
    let exchange = FakeBinance::start();
    exchange.set_clock_skew(0);
    let home = Home::new()
        .with_rest_url(&exchange.url)
        .with_stream_url(&exchange.ws_url);
    write_secret_destination(&home, URL_C);
    let started = home.start(&["BTC/USDT", "1h"]);

    let page = started.get("/settings");
    assert_eq!(page.status, 200);
    for text in [
        "Notifications (account-wide)",
        "…5d02",
        "data-dependency=\"notification-channel\"",
        "receives: severity, type, description, Instance label, time, dashboard link, approval proposal summary",
    ] {
        assert!(
            page.body.contains(text),
            "{text} missing from:\n{}",
            page.body
        );
    }
    assert!(!page.body.contains("LEAKCHECK") && !page.body.contains("127.0.0.1:1/"));

    let status: Value =
        serde_json::from_str(&started.get("/api/notifications/status").body).expect("JSON");
    assert_eq!(status["configured"], true);
    assert_eq!(status["masked"], "…5d02");

    // `status` reads the same: only the masked form, and it never appends to the account log.
    let log = Paths::from_home(home.path()).account_store_file();
    // The Instance itself writes its health measurements there, at most once a minute: let the
    // first one land.
    let measured = || {
        std::fs::read_to_string(&log)
            .is_ok_and(|text| text.contains("\"kind\":\"health_measured\""))
    };
    assert!(
        exchange.wait_until(Duration::from_secs(20), |_| measured()),
        "no health measurement was written"
    );
    let before = std::fs::read(&log).expect("account log");
    let doc: Value = serde_json::from_str(&status_of(&home, &started.id, true)).expect("JSON");
    assert_eq!(doc["notifications"]["configured"], true, "{doc}");
    assert_eq!(doc["notifications"]["masked"], "…5d02");
    assert_eq!(doc["notifications"]["pending"], 0);
    assert_eq!(doc["notifications"]["failure"], Value::Null);
    let text = status_of(&home, &started.id, false);
    assert!(text.contains("Notifications: configured (…5d02)"), "{text}");
    assert!(!text.contains("LEAKCHECK"));
    assert_eq!(
        String::from_utf8_lossy(&std::fs::read(&log).expect("account log")),
        String::from_utf8_lossy(&before)
    );
}

#[test]
fn status_of_an_instance_without_a_channel_says_so() {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let doc: Value = serde_json::from_str(&status_of(&home, &started.id, true)).expect("JSON");
    assert_eq!(doc["notifications"]["configured"], false, "{doc}");
    assert!(doc["notifications"].get("masked").is_none());
    let text = status_of(&home, &started.id, false);
    assert!(text.contains(NOT_CONFIGURED), "{text}");

    let home = Home::new();
    write_secret_destination(&home, URL_PLAIN);
    let started = home.start(&["BTC/USDT", "1h"]);
    let doc: Value = serde_json::from_str(&status_of(&home, &started.id, true)).expect("JSON");
    assert_eq!(doc["notifications"]["configured"], false, "{doc}");
    assert!(
        doc["notifications"]["problem"]
            .as_str()
            .is_some_and(|p| p.contains("destination must start with https://")),
        "{doc}"
    );
    assert!(!doc.to_string().contains("LEAKCHECK"));
}

fn status_of(home: &Home, id: &str, json: bool) -> String {
    let mut cmd = home.command();
    cmd.args(["status", id]);
    if json {
        cmd.arg("--json");
    }
    let out = cmd.output().expect("status");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}
