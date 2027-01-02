//! US6 (013): the health panel (quickstart #22-#23, FR-029-FR-031, FR-029a). Deterministic
//! statuses from fixed thresholds; guidance for every unhealthy item; the Instance's evaluator
//! raises `exchange_degraded` once, only the sender raises the account-scoped clock and request
//! limit conditions (FR-038). Hermetic: manual clock, scripted samples, scripted channel.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use actrader::alerts::fold::{AlertState, ClearReason, NotificationKind};
use actrader::alerts::store::AccountStore;
use actrader::alerts::{AlertType, Scope, Severity};
use actrader::health::window::OutcomeWindow;
use actrader::health::{
    AccountMeasure, AiInput, ExchangeInput, FreshnessInput, HealthInputs, HealthItem, HealthReport,
    HealthStatus, NotificationInput, ReconciliationInput, assess,
};
use actrader::notify::sender::Tick;
use actrader::outcomes::RequestSample;
use alerts_eval::Eval;
use time::OffsetDateTime;
use time::macros::datetime;

const NOW: OffsetDateTime = datetime!(2026-12-30 12:00:00 UTC);
const MONO: Duration = Duration::from_secs(10_000);

/// `total` samples of which `failed` failed, each taking `latency`, all inside the window.
fn window(total: u32, failed: u32, latency: Duration) -> OutcomeWindow {
    let samples: Vec<RequestSample> = (0..total)
        .map(|i| RequestSample {
            at_mono: MONO - Duration::from_secs(u64::from(i)),
            // The failures are the oldest, so "the last three failed" is not true of them.
            ok: i < total - failed,
            latency,
        })
        .collect();
    OutcomeWindow::from_samples(&samples, MONO)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn healthy(paper: bool) -> HealthInputs {
    HealthInputs {
        paper,
        exchange: ExchangeInput {
            reachable: Some(true),
            window: window(100, 0, ms(120)),
            feed_down_polling: false,
            last_contact: Some(NOW),
        },
        freshness: vec![FreshnessInput {
            kind: "market".to_owned(),
            stale_for: Duration::ZERO,
            measured_at: NOW,
        }],
        reconciliation: (!paper).then_some(ReconciliationInput {
            matched: true,
            at: NOW,
        }),
        ai: AiInput {
            window: window(10, 0, ms(900)),
            last_known: Some((true, NOW)),
            separate_process: false,
        },
        notification: NotificationInput {
            configured: true,
            last_success: Some(NOW),
            pending_retries: 0,
            failing: false,
            sender: Some("alpha".to_owned()),
        },
        account: Some(AccountMeasure {
            at: NOW,
            clock_offset_ms: Some(40),
            request_used: Some(100),
            request_limit: Some(1200),
        }),
    }
}

fn status(inputs: &HealthInputs, item: HealthItem) -> HealthStatus {
    assess(inputs, NOW).item(item).status
}

#[test]
fn all_dependencies_healthy_shows_seven_items_with_symbol_text_figure_and_time() {
    let report = assess(&healthy(false), NOW);
    assert_eq!(report.items.len(), 7);
    for reading in &report.items {
        assert_eq!(reading.status, HealthStatus::Healthy, "{:?}", reading.item);
        assert!(!reading.status.symbol().is_empty());
        assert_eq!(reading.status.text(), "Healthy");
        assert!(
            !reading.figure.is_empty(),
            "{:?} has a figure",
            reading.item
        );
        assert!(
            reading.measured_at.is_some(),
            "{:?} has a time",
            reading.item
        );
        assert!(reading.guidance.is_none(), "healthy items need no guidance");
    }
}

#[test]
fn the_report_is_reproducible_from_the_same_inputs() {
    let inputs = healthy(false);
    assert_eq!(assess(&inputs, NOW), assess(&inputs, NOW));
}

#[test]
fn exchange_thresholds_are_exact() {
    let mut i = healthy(false);
    i.exchange.window = window(100, 19, ms(100));
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Healthy,
        "19 %"
    );
    i.exchange.window = window(100, 20, ms(100));
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Degraded,
        "20 %"
    );
    i.exchange.window = window(10, 0, ms(5_000));
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Healthy,
        "median 5 s"
    );
    i.exchange.window = window(10, 0, ms(5_001));
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Degraded,
        "median > 5 s"
    );
    i = healthy(false);
    i.exchange.feed_down_polling = true;
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Degraded,
        "feed down"
    );
    i.exchange.reachable = Some(false);
    assert_eq!(
        status(&i, HealthItem::Exchange),
        HealthStatus::Failed,
        "disconnected"
    );
}

#[test]
fn ai_thresholds_are_exact_and_unavailable_means_the_last_three_failed() {
    let mut i = healthy(false);
    i.ai.window = window(100, 19, ms(100));
    assert_eq!(status(&i, HealthItem::AiProvider), HealthStatus::Healthy);
    i.ai.window = window(100, 20, ms(100));
    assert_eq!(status(&i, HealthItem::AiProvider), HealthStatus::Degraded);
    i.ai.window = window(4, 0, ms(60_000));
    assert_eq!(
        status(&i, HealthItem::AiProvider),
        HealthStatus::Healthy,
        "median 60 s"
    );
    i.ai.window = window(4, 0, ms(60_001));
    assert_eq!(status(&i, HealthItem::AiProvider), HealthStatus::Degraded);
    // Three failures in a row, most recent: unavailable.
    let recent_failures: Vec<RequestSample> = (0..3)
        .map(|n| RequestSample {
            at_mono: MONO - Duration::from_secs(n),
            ok: false,
            latency: ms(10),
        })
        .collect();
    i.ai.window = OutcomeWindow::from_samples(&recent_failures, MONO);
    assert_eq!(status(&i, HealthItem::AiProvider), HealthStatus::Failed);
    // No recent request: the last known result and its time are shown.
    i.ai.window = OutcomeWindow::from_samples(&[], MONO);
    i.ai.last_known = Some((true, NOW));
    let reading = assess(&i, NOW).item(HealthItem::AiProvider).clone();
    assert_eq!(reading.status, HealthStatus::Healthy);
    assert_eq!(reading.measured_at, Some(NOW));
    // The Instance itself knows that it has made no request; a separate process does not.
    i.ai.last_known = None;
    let reading = assess(&i, NOW).item(HealthItem::AiProvider).clone();
    assert_eq!(reading.status, HealthStatus::Unknown);
    assert_eq!(reading.figure, "no request made yet");
    i.ai.separate_process = true;
    let reading = assess(&i, NOW).item(HealthItem::AiProvider).clone();
    assert_eq!(reading.status, HealthStatus::Unknown);
    assert!(
        reading.figure.starts_with("not available to this command"),
        "{}",
        reading.figure
    );
}

#[test]
fn clock_and_request_limit_thresholds_are_exact() {
    let mut i = healthy(false);
    let set = |i: &mut HealthInputs, offset: i64, used: u32| {
        let a = i.account.as_mut().unwrap();
        a.clock_offset_ms = Some(offset);
        a.request_used = Some(used);
        a.request_limit = Some(1000);
    };
    set(&mut i, 1000, 799);
    assert_eq!(
        status(&i, HealthItem::ClockOffset),
        HealthStatus::Healthy,
        "1.000 s"
    );
    assert_eq!(
        status(&i, HealthItem::RequestLimit),
        HealthStatus::Healthy,
        "79.9 %"
    );
    set(&mut i, -1001, 800);
    assert_eq!(
        status(&i, HealthItem::ClockOffset),
        HealthStatus::Degraded,
        "-1.001 s"
    );
    assert_eq!(
        status(&i, HealthItem::RequestLimit),
        HealthStatus::Degraded,
        "80 %"
    );
}

#[test]
fn every_unhealthy_item_explains_what_is_happening_what_the_system_does_and_what_to_do() {
    let mut i = healthy(false);
    i.exchange.reachable = Some(false);
    i.freshness[0].stale_for = Duration::from_secs(700);
    i.reconciliation = Some(ReconciliationInput {
        matched: false,
        at: NOW,
    });
    i.ai.window = window(10, 10, ms(10));
    i.notification.failing = true;
    i.account.as_mut().unwrap().clock_offset_ms = Some(1_400);
    i.account.as_mut().unwrap().request_used = Some(1_000);
    let report = assess(&i, NOW);
    for reading in &report.items {
        assert_ne!(reading.status, HealthStatus::Healthy, "{:?}", reading.item);
        let g = reading
            .guidance
            .as_ref()
            .expect("guidance when not healthy");
        assert!(!g.happening.is_empty(), "{:?}", reading.item);
        assert!(!g.system_doing.is_empty(), "{:?}", reading.item);
        assert!(!g.operator_should.is_empty(), "{:?}", reading.item);
    }
}

#[test]
fn paper_mode_shows_not_applicable_not_healthy_and_never_a_figure_it_does_not_have() {
    let mut i = healthy(true);
    i.account.as_mut().unwrap().request_used = None;
    i.account.as_mut().unwrap().request_limit = None;
    let report = assess(&i, NOW);
    assert_eq!(
        report.item(HealthItem::Reconciliation).status,
        HealthStatus::NotApplicable
    );
    assert_eq!(
        report.item(HealthItem::RequestLimit).status,
        HealthStatus::NotApplicable
    );
    assert!(
        report
            .item(HealthItem::Reconciliation)
            .figure
            .contains("not applicable")
    );
    // A missing measurement is unknown, never healthy.
    let mut j = healthy(false);
    j.account = None;
    assert_eq!(status(&j, HealthItem::ClockOffset), HealthStatus::Unknown);
    j.exchange.reachable = None;
    j.exchange.window = OutcomeWindow::from_samples(&[], MONO);
    assert_eq!(status(&j, HealthItem::Exchange), HealthStatus::Unknown);
}

#[test]
fn the_notification_item_shows_failure_last_success_and_pending_retries() {
    let mut i = healthy(false);
    i.notification.pending_retries = 3;
    let reading = assess(&i, NOW).item(HealthItem::Notification).clone();
    assert_eq!(reading.status, HealthStatus::Degraded);
    assert!(reading.figure.contains("3 pending"), "{}", reading.figure);
    assert!(
        reading.figure.contains("2026-12-30"),
        "last success: {}",
        reading.figure
    );
    i.notification.configured = false;
    assert_eq!(
        status(&i, HealthItem::Notification),
        HealthStatus::NotApplicable
    );
}

fn report_with_degraded_exchange(share: u32) -> HealthReport {
    let mut i = healthy(false);
    i.exchange.window = window(100, share, ms(100));
    assess(&i, NOW)
}

#[tokio::test]
async fn an_exchange_at_thirty_percent_failures_raises_one_warning_and_one_recovery() {
    let e = Eval::new();
    let report = report_with_degraded_exchange(30);
    e.set(|s| s.set_health(&report));
    for _ in 0..50 {
        e.evaluate();
        e.rig.advance(Duration::from_secs(5));
    }
    let raised = e.alerts_of(AlertType::ExchangeDegraded);
    assert_eq!(raised.len(), 1, "one alert for the episode");
    assert_eq!(raised[0].severity, Severity::Warning);
    assert_eq!(raised[0].key.scope, Scope::Instance(e.rig.me));
    assert!(
        raised[0].link.contains("health"),
        "the health item stays reachable: {}",
        raised[0].link
    );

    let mut sender = e.rig.sender();
    sender.tick().await.expect("tick");
    e.set(|s| s.set_health(&report_with_degraded_exchange(0)));
    e.evaluate();
    let cleared = &e.alerts_of(AlertType::ExchangeDegraded)[0];
    assert_eq!(cleared.state(), AlertState::Resolved);
    assert_eq!(cleared.clear_reason, Some(ClearReason::ConditionAbsent));
    sender.tick().await.expect("tick");
    assert_eq!(e.count(cleared.alert_id, NotificationKind::Alert), 1);
    assert_eq!(e.count(cleared.alert_id, NotificationKind::Recovery), 1);
}

#[test]
fn ai_degradation_and_unavailability_raise_no_alert_of_any_type() {
    let e = Eval::new();
    let mut i = healthy(false);
    i.ai.window = window(10, 10, ms(10));
    let report = assess(&i, NOW);
    assert_eq!(
        report.item(HealthItem::AiProvider).status,
        HealthStatus::Failed
    );
    e.set(|s| s.set_health(&report));
    e.evaluate();
    assert!(e.rig.account.account_entries("alert_raised").is_empty());
}

#[test]
fn the_evaluator_never_raises_the_account_scoped_health_alerts() {
    let e = Eval::new();
    let mut i = healthy(false);
    i.account.as_mut().unwrap().clock_offset_ms = Some(1_400);
    i.account.as_mut().unwrap().request_used = Some(1_150);
    let report = assess(&i, NOW);
    e.set(|s| s.set_health(&report));
    e.evaluate();
    assert!(e.alerts_of(AlertType::ClockOffset).is_empty());
    assert!(e.alerts_of(AlertType::LimitAbove80).is_empty());
}

fn measure(offset_ms: i64, used: u32) -> AccountMeasure {
    AccountMeasure {
        at: NOW,
        clock_offset_ms: Some(offset_ms),
        request_used: Some(used),
        request_limit: Some(1200),
    }
}

#[tokio::test]
async fn only_the_sender_raises_clock_offset_and_the_request_limit_once_each() {
    let rig = notify_rig::Rig::new();
    let measured = Arc::new(Mutex::new(measure(1_400, 1_000)));
    let source = {
        let measured = Arc::clone(&measured);
        Arc::new(move || measured.lock().unwrap().clone())
    };
    let mut sender = rig.sender().with_health_source(source.clone());
    assert!(matches!(sender.tick().await.unwrap(), Tick::Sent));

    // A second process over the same data directory is not the sender: it raises nothing.
    let other_store = Arc::new(
        AccountStore::open(&rig.account.paths, rig.account.clock.clone()).expect("second handle"),
    );
    let mut other = actrader::notify::sender::Sender::new(
        other_store,
        rig.account.clock.clone(),
        rig.account.ids.clone(),
        rig.account.instances()[0],
        Arc::new(rig.source.clone()),
        rig.account.paths.clone(),
        notify_rig::LINK_BASE,
    )
    .with_health_source(source);
    assert!(matches!(other.tick().await.unwrap(), Tick::NotSender));

    for _ in 0..20 {
        rig.advance_secs(5);
        sender.tick().await.unwrap();
    }
    let state = rig.state();
    let count = |t: AlertType| {
        state
            .alerts
            .values()
            .filter(|a| a.key.alert_type == t)
            .count()
    };
    assert_eq!(count(AlertType::ClockOffset), 1, "one clock alert");
    assert_eq!(count(AlertType::LimitAbove80), 1, "one request-limit alert");
    let limit = state
        .alerts
        .values()
        .find(|a| a.key.alert_type == AlertType::LimitAbove80)
        .unwrap();
    assert_eq!(limit.key.scope, Scope::Account);
    assert_eq!(limit.key.subject, "exchange_request_limit");

    // Back within bounds: both clear, each with one recovery notice.
    *measured.lock().unwrap() = measure(300, 100);
    for _ in 0..3 {
        rig.advance_secs(5);
        sender.tick().await.unwrap();
    }
    let state = rig.state();
    for alert in state.alerts.values() {
        assert_eq!(
            alert.state(),
            AlertState::Resolved,
            "{:?}",
            alert.key.alert_type
        );
        let recoveries = rig.notifications_of(alert.alert_id, NotificationKind::Recovery);
        assert_eq!(recoveries.len(), 1, "{:?}", alert.key.alert_type);
    }
}

#[tokio::test]
async fn the_sender_writes_account_health_at_most_once_a_minute() {
    let rig = notify_rig::Rig::new();
    let mut sender = rig
        .sender()
        .with_health_source(Arc::new(|| measure(40, 100)));
    for _ in 0..11 {
        sender.tick().await.unwrap();
        rig.advance_secs(5);
    }
    assert_eq!(rig.account.account_entries("health_measured").len(), 1);
    rig.advance_secs(60);
    sender.tick().await.unwrap();
    assert_eq!(rig.account.account_entries("health_measured").len(), 2);
}

#[test]
fn a_running_instance_serves_the_panel_on_its_page_and_at_api_health() {
    let home = common::Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);

    let api = started.get("/api/health");
    assert_eq!(api.status, 200, "{}", api.body);
    let doc: serde_json::Value = serde_json::from_str(&api.body).expect("json");
    assert_eq!(doc["instance_id"], started.id.as_str());
    assert!(doc["computed_at"].is_string(), "{doc}");
    let items = doc["items"].as_array().expect("items");
    assert_eq!(items.len(), 7);
    for item in items {
        assert!(
            item["symbol"].is_string() && item["status_text"].is_string(),
            "{item}"
        );
        if item["status"] != "healthy" && item["status"] != "not_applicable" {
            let g = &item["guidance"];
            assert!(
                g["happening"].is_string()
                    && g["system_doing"].is_string()
                    && g["operator_should"].is_string(),
                "unhealthy items explain themselves: {item}"
            );
        }
    }

    // The page is a skeleton until the first state is published; wait for the real one.
    let mut page = started.get("/");
    for _ in 0..50 {
        if page.body.contains("id=\"health\"") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        page = started.get("/");
    }
    assert!(page.body.contains("id=\"health\""), "{}", page.body);
    for anchor in [
        "health-exchange",
        "health-clock-offset",
        "health-request-limit",
    ] {
        assert!(page.body.contains(&format!("id=\"{anchor}\"")), "{anchor}");
    }
    assert!(!page.body.contains("<script>alert"), "escaped");
}
