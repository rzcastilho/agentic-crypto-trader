//! US3 (013): "Send test notification" (quickstart #17, SC-003, FR-022). Delivered, refused and
//! unreachable each show a result within 15 seconds; the message is labelled a test and carries no
//! Instance data; the minimum severity is bypassed; no alert and no queued notification is
//! created; the result is recorded as an account Operator Action `test_notification` and shown
//! beside the channel setting.
//!
//! Hermetic: scripted `FakeChannel`s and virtual time (`start_paused`); the dashboard is the real
//! router over a temporary account log, reached over loopback.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::alerts::Severity;
use actrader::notify::channel::{
    Accepted, ChannelStatus, ChannelView, FakeChannel, FixedChannelSource, SendFailure,
};
use actrader::notify::test_send::{self, TestResult, Timing};
use alerts_dash::AlertsDash;
use serde_json::Value;
use time::macros::datetime;

const NOW: time::OffsetDateTime = datetime!(2026-12-30 10:00:05 UTC);

fn view(channel: &FakeChannel) -> ChannelView {
    ChannelView {
        status: ChannelStatus::Configured {
            masked: "…abcd".to_owned(),
            fingerprint: "fp".to_owned(),
        },
        channel: Some(Arc::new(channel.clone())),
        secret: None,
    }
}

/// The route runs over real sockets, so its pacing is real time: the same three attempts, with
/// deadlines in milliseconds. The production pacing (4 s, 1 s, 15 s) is checked above in virtual
/// time and at process level below.
fn quick() -> Timing {
    Timing {
        attempts: 3,
        attempt_timeout: Duration::from_millis(200),
        gap: Duration::from_millis(10),
        total: Duration::from_secs(15),
    }
}

async fn dash_with(channel: &FakeChannel) -> (AlertsDash, FixedChannelSource) {
    let source = FixedChannelSource::new(view(channel));
    let dash =
        alerts_dash::live_with_channel_and_test_timing(Arc::new(source.clone()), quick()).await;
    (dash, source)
}

async fn press(dash: &AlertsDash) -> Value {
    let response = dash.post("/api/notifications/test").await;
    assert_eq!(response.status, 200, "{}", response.body);
    serde_json::from_str(&response.body).expect("JSON body")
}

/// The one recorded `test_notification` Operator Action.
fn recorded(dash: &AlertsDash) -> Value {
    let actions: Vec<Value> = dash
        .account
        .account_entries("operator_action")
        .into_iter()
        .map(|e| e["body"].clone())
        .filter(|b| b["action"] == "test_notification")
        .collect();
    assert_eq!(actions.len(), 1, "{actions:?}");
    actions[0].clone()
}

fn assert_no_alert_and_no_notification(dash: &AlertsDash) {
    let state = dash.store.snapshot().expect("snapshot");
    assert!(state.alerts.is_empty(), "a test creates no alert");
    assert!(
        state.notifications.is_empty(),
        "a test is not queued: {:?}",
        state.notifications
    );
    assert!(dash.account.account_entries("alert_raised").is_empty());
    assert!(
        dash.account
            .account_entries("notification_queued")
            .is_empty()
    );
}

// ---- the module: attempts, timing and wording ----

#[tokio::test(start_paused = true)]
async fn a_working_channel_is_delivered_at_the_first_attempt() {
    let channel = FakeChannel::new();
    let started = tokio::time::Instant::now();
    let outcome = test_send::send_test(&view(&channel), NOW).await;
    assert_eq!(outcome.result, TestResult::Delivered);
    assert_eq!(outcome.attempts, 1);
    assert!(started.elapsed() <= Duration::from_secs(15));
    assert_eq!(channel.attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_message_is_labelled_a_test_and_carries_no_instance_data() {
    let channel = FakeChannel::new();
    test_send::send_test(&view(&channel), NOW).await;
    let sent = channel.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].starts_with("[TEST]"), "{}", sent[0]);
    assert!(sent[0].contains("2026-12-30 10:00:05 UTC"), "{}", sent[0]);
    for forbidden in ["Instance:", "alpha", "BTC/USDT", "paper", "Open:"] {
        assert!(!sent[0].contains(forbidden), "{forbidden} in {}", sent[0]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_refusing_destination_fails_after_three_attempts_with_reason_and_guidance() {
    let channel = FakeChannel::new();
    channel.set_default(Err(SendFailure::Refused { http: 500 }));
    let started = tokio::time::Instant::now();
    let outcome = test_send::send_test(&view(&channel), NOW).await;
    let TestResult::Failed {
        reason,
        system_did,
        what_to_do,
    } = &outcome.result
    else {
        panic!("{:?}", outcome.result);
    };
    assert_eq!(reason, "refused by the destination (HTTP 500)");
    assert!(system_did.contains("3 times"), "{system_did}");
    assert!(what_to_do.contains("destination"), "{what_to_do}");
    assert_eq!(outcome.attempts, 3);
    assert_eq!(channel.attempts(), 3);
    assert_eq!(outcome.reasons.len(), 3);
    // Three attempts, one second apart.
    assert_eq!(started.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn a_silent_destination_times_out_within_fifteen_seconds() {
    let channel = FakeChannel::new();
    channel.set_delay(Duration::from_secs(600));
    let started = tokio::time::Instant::now();
    let outcome = test_send::send_test(&view(&channel), NOW).await;
    let TestResult::Failed { reason, .. } = &outcome.result else {
        panic!("{:?}", outcome.result);
    };
    assert_eq!(reason, "timed out");
    assert_eq!(outcome.attempts, 3);
    assert!(
        started.elapsed() <= Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_later_attempt_that_is_accepted_stops_the_test() {
    let channel = FakeChannel::new();
    channel.script([Err(SendFailure::CouldNotConnect), Ok(Accepted)]);
    let outcome = test_send::send_test(&view(&channel), NOW).await;
    assert_eq!(outcome.result, TestResult::Delivered);
    assert_eq!(outcome.attempts, 2);
    assert_eq!(channel.sent().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_test_that_runs_out_of_time_is_still_trying_and_is_not_retried() {
    let channel = FakeChannel::new();
    channel.set_default(Err(SendFailure::CouldNotConnect));
    let timing = Timing {
        total: Duration::from_secs(5),
        ..Timing::default()
    };
    let outcome = test_send::send_test_with(&view(&channel), NOW, timing).await;
    let TestResult::StillTrying {
        reason, what_to_do, ..
    } = &outcome.result
    else {
        panic!("{:?}", outcome.result);
    };
    assert_eq!(reason, "could not connect");
    assert!(what_to_do.contains("again"), "{what_to_do}");
    // Nothing keeps trying in the background.
    let attempts = channel.attempts();
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(channel.attempts(), attempts);
}

#[tokio::test(start_paused = true)]
async fn no_channel_and_an_unusable_address_fail_without_any_attempt() {
    let none = ChannelView {
        status: ChannelStatus::NotConfigured,
        channel: None,
        secret: None,
    };
    let outcome = test_send::send_test(&none, NOW).await;
    let TestResult::Failed {
        reason, what_to_do, ..
    } = &outcome.result
    else {
        panic!("{:?}", outcome.result);
    };
    assert!(reason.contains("no channel"), "{reason}");
    assert!(
        what_to_do.contains("notification_destination"),
        "{what_to_do}"
    );
    assert_eq!(outcome.attempts, 0);

    let invalid = ChannelView {
        status: ChannelStatus::Invalid(
            "not configured: destination must start with https:// (edit notification_destination in secrets.toml)"
                .to_owned(),
        ),
        channel: None,
        secret: None,
    };
    let outcome = test_send::send_test(&invalid, NOW).await;
    let TestResult::Failed { reason, .. } = &outcome.result else {
        panic!("{:?}", outcome.result);
    };
    assert!(reason.contains("https://"), "{reason}");
    assert_eq!(outcome.attempts, 0);
}

#[tokio::test(start_paused = true)]
async fn the_content_guard_still_applies_to_a_test() {
    let channel = FakeChannel::new();
    let mut guarded = view(&channel);
    // A destination that happens to equal the test text can never be sent.
    guarded.secret = Some(Arc::new(secrecy::SecretString::from("[TEST]".to_owned())));
    let outcome = test_send::send_test(&guarded, NOW).await;
    assert!(
        matches!(outcome.result, TestResult::Failed { .. }),
        "{:?}",
        outcome.result
    );
    assert_eq!(channel.attempts(), 0);
}

// ---- the route: result, Operator Action, no alert, bypass of the minimum ----

#[tokio::test(flavor = "multi_thread")]
async fn pressing_the_button_shows_delivered_and_records_an_operator_action() {
    let channel = FakeChannel::new();
    let (dash, _) = dash_with(&channel).await;
    let body = press(&dash).await;
    assert_eq!(body["result"], "delivered", "{body}");
    assert!(
        body["at"].as_str().is_some_and(|at| at.ends_with('Z')),
        "{body}"
    );

    let action = recorded(&dash);
    assert_eq!(action["result"], "delivered");
    assert_eq!(action["attempts"], 1);
    assert!(action["action_id"].is_string());
    assert!(action["dashboard_instance_id"].is_string());
    assert_no_alert_and_no_notification(&dash);
    assert_eq!(channel.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusing_destination_shows_failed_with_the_three_parts() {
    let channel = FakeChannel::new();
    channel.set_default(Err(SendFailure::Refused { http: 404 }));
    let (dash, _) = dash_with(&channel).await;
    let body = press(&dash).await;
    assert_eq!(body["result"], "failed", "{body}");
    assert_eq!(body["reason"], "refused by the destination (HTTP 404)");
    assert!(body["system_did"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(body["what_to_do"].as_str().is_some_and(|s| !s.is_empty()));

    let action = recorded(&dash);
    assert_eq!(action["result"], "failed");
    assert_eq!(action["attempts"], 3);
    assert_eq!(action["reasons"].as_array().map(Vec::len), Some(3));
    assert_no_alert_and_no_notification(&dash);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_destination_answers_within_fifteen_seconds() {
    let channel = FakeChannel::new();
    channel.set_delay(Duration::from_secs(600));
    let (dash, _) = dash_with(&channel).await;
    let started = std::time::Instant::now();
    let body = press(&dash).await;
    assert!(
        started.elapsed() <= Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(body["result"], "failed", "{body}");
    assert_eq!(body["reason"], "timed out");
    assert_eq!(recorded(&dash)["result"], "failed");
    assert_no_alert_and_no_notification(&dash);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_test_bypasses_the_minimum_severity() {
    let channel = FakeChannel::new();
    let (dash, _) = dash_with(&channel).await;
    let writer = dash.writer;
    dash.store
        .set_min_severity(&writer, &*dash.account.ids, Severity::ActionRequired)
        .expect("raise the minimum");
    let body = press(&dash).await;
    assert_eq!(body["result"], "delivered", "{body}");
    assert_eq!(channel.sent().len(), 1);
    assert_no_alert_and_no_notification(&dash);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_destination_is_read_again_for_each_test() {
    let first = FakeChannel::new();
    first.set_default(Err(SendFailure::CouldNotConnect));
    let (dash, source) = dash_with(&first).await;
    assert_eq!(press(&dash).await["result"], "failed");

    let second = FakeChannel::new();
    source.set(view(&second));
    assert_eq!(press(&dash).await["result"], "delivered");
    assert_eq!(second.sent().len(), 1);

    source.set(ChannelView {
        status: ChannelStatus::NotConfigured,
        channel: None,
        secret: None,
    });
    let body = press(&dash).await;
    assert_eq!(body["result"], "failed");
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|r| r.contains("no channel"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_result_is_shown_beside_the_channel_setting_and_in_the_status_route() {
    let channel = FakeChannel::new();
    let (dash, _) = dash_with(&channel).await;
    let before = dash.get("/api/notifications/status").await;
    let before: Value = serde_json::from_str(&before.body).expect("JSON");
    assert_eq!(before["last_test"], Value::Null, "{before}");

    press(&dash).await;
    let status: Value =
        serde_json::from_str(&dash.get("/api/notifications/status").await.body).expect("JSON");
    assert_eq!(status["last_test"]["result"], "delivered", "{status}");
    assert_eq!(status["last_test"]["attempts"], 1, "{status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_page_shows_the_last_test_result() {
    let channel = FakeChannel::new();
    let source = FixedChannelSource::new(view(&channel));
    let dash = alerts_dash::stopped_with_channel(Arc::new(source)).await;
    let before = dash.get("/settings").await;
    assert_eq!(before.status, 200, "{}", before.body);
    assert!(before.body.contains("data-field=\"notify-test-last\""));
    assert!(
        before.body.contains("No test has been sent"),
        "{}",
        before.body
    );
    // A stopped Instance's page cannot send one.
    assert!(!before.body.contains("notify-test-send"), "{}", before.body);

    let writer = dash.writer;
    dash.store
        .record_test_notification(
            &writer,
            &*dash.account.ids,
            "failed",
            3,
            &vec!["could not connect".to_owned(); 3],
        )
        .expect("record");
    let after = dash.get("/settings").await;
    assert!(
        after.body.contains("Last test: failed: could not connect"),
        "{}",
        after.body
    );
    assert!(after.body.contains("3 attempt(s)"), "{}", after.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_instances_dashboard_cannot_send_a_test() {
    let channel = FakeChannel::new();
    let dash =
        alerts_dash::stopped_with_channel(Arc::new(FixedChannelSource::new(view(&channel)))).await;
    let response = dash.post("/api/notifications/test").await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(channel.attempts(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_the_session_token_is_refused() {
    let channel = FakeChannel::new();
    let (dash, _) = dash_with(&channel).await;
    let addr = dash.addr;
    let response = tokio::task::spawn_blocking(move || {
        let origin = format!("http://{addr}");
        common::dashboard::request(
            addr,
            "POST",
            "/api/notifications/test",
            &[("Origin", &origin)],
        )
    })
    .await
    .expect("join");
    assert_eq!(response.status, 403, "{}", response.body);
    assert_eq!(channel.attempts(), 0);
}

// ---- process level: a real Instance, the production pacing, a closed loopback port ----

#[test]
fn a_running_instance_shows_the_button_and_a_failed_test_names_the_reason_within_fifteen_seconds() {
    // The exchange's clock agrees with the machine's, so the clock-offset Warning (US6) is not
    // raised and the log holds only what the test itself caused.
    let exchange = common::fake_binance::FakeBinance::start();
    exchange.set_clock_skew(0);
    let home = common::Home::new()
        .with_rest_url(exchange.url.clone())
        .with_stream_url(exchange.ws_url.clone());
    let file = actrader::paths::Paths::from_home(home.path()).secrets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "notification_destination = \"https://127.0.0.1:1/hook/TESTCHECK-77aa\"\n",
    )
    .unwrap();
    actrader::paths::tighten_permissions(&file).unwrap();
    let started = home.start(&["BTC/USDT", "1h"]);

    let page = started.get("/settings");
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Send test notification"),
        "{}",
        page.body
    );
    assert!(page.body.contains("No test has been sent"), "{}", page.body);

    let marker = "name=\"actrader-session\" content=\"";
    let at = page.body.find(marker).expect("session meta") + marker.len();
    let token = page.body[at..at + 64].to_owned();
    let addr = started.address;
    let origin = format!("http://{addr}");
    let began = std::time::Instant::now();
    let response = common::dashboard::request(
        addr,
        "POST",
        "/api/notifications/test",
        &[("Origin", &origin), ("x-actrader-session", &token)],
    );
    assert!(
        began.elapsed() <= Duration::from_secs(15),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).expect("JSON");
    assert_eq!(body["result"], "failed", "{body}");
    assert_eq!(body["reason"], "could not connect", "{body}");
    assert!(
        !response.body.contains("TESTCHECK"),
        "the address is never echoed"
    );

    // No alert, and the result is recorded and shown beside the setting.
    let log = std::fs::read_to_string(
        actrader::paths::Paths::from_home(home.path()).account_store_file(),
    )
    .unwrap_or_default();
    assert!(log.contains("\"action\":\"test_notification\""), "{log}");
    assert!(!log.contains("TESTCHECK"), "{log}");
    assert!(!log.contains("notification_queued"), "{log}");
    let page = started.get("/settings");
    assert!(
        page.body.contains("Last test: failed: could not connect"),
        "{}",
        page.body
    );
    let alerts: Value = serde_json::from_str(&started.get("/api/alerts").body).expect("JSON");
    let none = alerts["alerts"]
        .as_array()
        .is_some_and(|a| a.iter().all(|alert| alert["type"] != "notification_test"));
    assert!(none, "{alerts}");
}
