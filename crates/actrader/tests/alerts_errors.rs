//! US7 (013): every Operator-facing error text of the feature says what happened, what the system
//! did and what to do, and holds no credential, destination address or balance (quickstart #24,
//! SC-010, FR-033). Covered: the alert descriptions, the health guidance, the test-notification
//! results and the failed dashboard actions. Hermetic: loopback only, scripted channel.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::alerts::describe::{DescriptionFields, SpendPhase, describe, error_parts};
use actrader::alerts::{AlertType, OperatorError};
use actrader::health::window::OutcomeWindow;
use actrader::health::{
    AccountMeasure, AiInput, ExchangeInput, FreshnessInput, HealthInputs, NotificationInput,
    ReconciliationInput, assess,
};
use actrader::notify::channel::{ChannelStatus, ChannelView, FakeChannel, SendFailure};
use actrader::notify::test_send::{self, Timing};
use actrader::outcomes::RequestSample;
use serde_json::Value;
use time::macros::datetime;

/// What a destination or credential looks like; no text may carry it.
const DESTINATION: &str = "https://hooks.example.test/services/T0SECRET/B0SECRET/xyz9";
const FORBIDDEN: [&str; 4] = ["T0SECRET", "hooks.example.test", "xyz9", "ACTRADER_SECRET"];

fn assert_three_parts(what: &str, error: &OperatorError) {
    assert!(error.is_complete(), "{what}: a part is empty: {error:?}");
    let all = error.text();
    for forbidden in FORBIDDEN {
        assert!(!all.contains(forbidden), "{what}: shows {forbidden}: {all}");
    }
    // No balance figure: the texts name no amount of money.
    for money in ["USDT balance", "balance of", "$"] {
        assert!(!all.contains(money), "{what}: shows a balance: {all}");
    }
}

fn every_description() -> Vec<DescriptionFields> {
    use DescriptionFields as D;
    let pair = || "BTC/USDT".to_owned();
    vec![
        D::ApprovalPending { pair: pair() },
        D::UnprotectedPosition { pair: pair() },
        D::UnreconciledState,
        D::KillNotConfirmed,
        D::EntryHaltedInsufficientBalance { pair: pair() },
        D::PairSuspendedWithPosition { pair: pair() },
        D::AlertStoreUnwritable,
        D::Halt {
            rule: "daily_loss".to_owned(),
        },
        D::LimitAbove80 {
            limit: "daily loss".to_owned(),
            share_percent: 85,
        },
        D::StaleData {
            kinds: vec!["market".to_owned()],
            minutes: 10,
        },
        D::ExchangeDegraded {
            fail_share_percent: 30,
        },
        D::ClockOffset { offset_ms: 1_400 },
        D::SpendCap {
            phase: SpendPhase::Near,
        },
        D::SpendCap {
            phase: SpendPhase::Reached,
        },
        D::Spend30DayWarning,
        D::AgentLimitChangeAttempt {
            limit: "risk per trade".to_owned(),
        },
        D::ChannelFailure { minutes: 15 },
        D::ContentGuardBlocked {
            field_class: "credential".to_owned(),
        },
        D::Entry { pair: pair() },
        D::Exit { pair: pair() },
        D::BacktestFinished,
        D::DailySummary {
            date: "2026-12-30".to_owned(),
        },
        D::InstanceRecovered {
            pair: pair(),
            offline_seconds: 600,
        },
        D::InstanceStoppedUnexpectedly {
            pair: pair(),
            instance: "01HZ".to_owned(),
            offline_since: "2026-12-30T08:00:00Z".to_owned(),
        },
    ]
}

#[test]
fn every_alert_that_reports_a_problem_has_the_three_parts() {
    let mut problems = 0;
    let mut covered = std::collections::HashSet::new();
    for fields in every_description() {
        let alert_type = fields.alert_type();
        covered.insert(alert_type);
        match error_parts(&fields) {
            Some(error) => {
                problems += 1;
                assert_three_parts(alert_type.name(), &error);
                assert_eq!(error.what_happened, describe(&fields));
            }
            None => assert!(
                matches!(
                    alert_type,
                    AlertType::Entry
                        | AlertType::Exit
                        | AlertType::BacktestFinished
                        | AlertType::DailySummary
                        | AlertType::InstanceRecovered
                ),
                "{alert_type} reports a problem and has no three-part text"
            ),
        }
    }
    assert_eq!(covered.len(), AlertType::ALL.len(), "every type is checked");
    assert_eq!(problems, 19);
}

fn window(total: u32, failed: u32) -> OutcomeWindow {
    let mono = Duration::from_secs(10_000);
    let samples: Vec<RequestSample> = (0..total)
        .map(|i| RequestSample {
            at_mono: mono - Duration::from_secs(u64::from(i)),
            ok: i < total - failed,
            latency: Duration::from_millis(100),
        })
        .collect();
    OutcomeWindow::from_samples(&samples, mono)
}

#[test]
fn every_unhealthy_health_item_has_the_three_parts() {
    let now = datetime!(2026-12-30 12:00:00 UTC);
    let inputs = HealthInputs {
        paper: false,
        exchange: ExchangeInput {
            reachable: Some(false),
            window: window(100, 50),
            feed_down_polling: false,
            last_contact: Some(now),
        },
        freshness: vec![FreshnessInput {
            kind: "market".to_owned(),
            stale_for: Duration::from_secs(700),
            measured_at: now,
        }],
        reconciliation: Some(ReconciliationInput {
            matched: false,
            at: now,
        }),
        ai: AiInput {
            window: window(10, 10),
            last_known: Some((false, now)),
            separate_process: false,
        },
        notification: NotificationInput {
            configured: true,
            last_success: None,
            pending_retries: 3,
            failing: true,
            sender: Some("alpha".to_owned()),
        },
        account: Some(AccountMeasure {
            at: now,
            clock_offset_ms: Some(1_400),
            request_used: Some(1_000),
            request_limit: Some(1_200),
        }),
    };
    let report = assess(&inputs, now);
    let mut guided = 0;
    for reading in &report.items {
        let guidance = reading.guidance.as_ref().expect("guidance when unhealthy");
        assert_three_parts(reading.item.key(), &OperatorError::from(guidance));
        guided += 1;
    }
    assert_eq!(guided, 7);
}

fn view(channel: Option<&FakeChannel>, status: ChannelStatus) -> ChannelView {
    ChannelView {
        status,
        channel: channel.map(|c| Arc::new(c.clone()) as _),
        secret: Some(Arc::new(secrecy::SecretString::from(
            DESTINATION.to_owned(),
        ))),
    }
}

fn configured() -> ChannelStatus {
    ChannelStatus::Configured {
        masked: "…xyz9".to_owned(),
        fingerprint: "fp".to_owned(),
    }
}

#[tokio::test(start_paused = true)]
async fn every_failed_channel_result_has_the_three_parts_and_no_destination() {
    let now = datetime!(2026-12-30 10:00:05 UTC);
    let mut results = vec![
        view(None, ChannelStatus::NotConfigured),
        view(
            None,
            ChannelStatus::Invalid("the address is not https".to_owned()),
        ),
        view(None, configured()),
    ];
    for failure in [
        SendFailure::Refused { http: 500 },
        SendFailure::CouldNotConnect,
        SendFailure::TimedOut,
        SendFailure::RateLimited,
    ] {
        let channel = FakeChannel::new();
        channel.set_default(Err(failure));
        results.push(view(Some(&channel), configured()));
    }
    // A destination that never answers: the test stops at its time limit.
    let silent = FakeChannel::new();
    silent.set_delay(Duration::from_secs(60));
    results.push(view(Some(&silent), configured()));

    for (n, view) in results.iter().enumerate() {
        let outcome = test_send::send_test_with(view, now, Timing::default()).await;
        let error = outcome
            .result
            .error()
            .unwrap_or_else(|| panic!("result {n} is not a failure: {:?}", outcome.result));
        assert_three_parts(&format!("channel result {n}"), &error);
        for reason in &outcome.reasons {
            for forbidden in FORBIDDEN {
                assert!(!reason.contains(forbidden), "{reason}");
            }
        }
    }
}

fn assert_error_body(what: &str, body: &str) {
    let json: Value = serde_json::from_str(body).unwrap_or_else(|e| panic!("{what}: {e}: {body}"));
    let part = |key: &str| json[key].as_str().unwrap_or_default().to_owned();
    let error = OperatorError::new(
        part("what_happened"),
        part("what_system_did"),
        part("what_to_do"),
    );
    assert!(json["error"].is_string(), "{what}: no error code: {body}");
    assert_three_parts(what, &error);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_failed_dashboard_action_has_the_three_parts() {
    let dash = alerts_dash::live().await;

    let bad_filter = dash.get("/api/alerts?severity=bogus").await;
    assert_eq!(bad_filter.status, 400);
    assert_error_body("bad filter", &bad_filter.body);

    let unknown = dash.post("/api/alerts/not-an-id/acknowledge").await;
    assert!(unknown.status >= 400, "{}", unknown.body);
    assert_error_body("acknowledge of an unknown alert", &unknown.body);

    // The log cannot be used and nothing is held: the page and the data route say so, in three
    // parts, and name no path secret.
    let log = dash.account.paths.account_store_file();
    let kept = log.with_extension("kept");
    std::fs::rename(&log, &kept).unwrap();
    std::fs::create_dir(&log).unwrap();
    let data = dash.get("/api/alerts").await;
    assert_eq!(data.status, 500, "{}", data.body);
    assert_error_body("unusable log (data)", &data.body);
    let page = dash.get("/alerts").await;
    assert_eq!(page.status, 500);
    for field in ["what-happened", "what-to-do"] {
        assert!(
            page.body.contains(&format!("data-field=\"{field}\"")),
            "{field}"
        );
    }
    assert!(page.body.contains("Nothing was changed."));
    std::fs::remove_dir(&log).unwrap();
    std::fs::rename(&kept, &log).unwrap();
}
