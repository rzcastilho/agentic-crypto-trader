//! Quickstart #28, FR-032 (alerts block): `status` and `status --json` carry the account's alert
//! counts and the needs-attention list (contracts/cli.md), read from the account store without
//! ever appending to it or creating it. Spawned binary, loopback stubs only.

mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::alerts::AlertId;
use actrader::alerts::describe::{DescriptionFields, SpendPhase};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::clock::ManualClock;
use actrader::ids::SequenceIdGenerator;
use actrader::paths::Paths;
use common::Home;
use common::account::START;
use serde_json::{Value, json};

fn status(home: &Home, id: &str, json: bool) -> String {
    let mut cmd = home.command();
    cmd.args(["status", id]);
    if json {
        cmd.arg("--json");
    }
    let out = cmd.output().expect("status");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn raised(
    id: AlertId,
    alert_type: &str,
    severity: &str,
    subject: &str,
    description: DescriptionFields,
    scope: Value,
) -> NewEntry {
    NewEntry::new(
        EntryKind::AlertRaised,
        json!({
            "alert_id": id, "alert_type": alert_type, "severity": severity, "scope": scope,
            "subject": subject, "description": description, "link": "/alerts",
            "instance_label": {"name": "x", "mode": "paper", "pair": "BTC/USDT"},
        }),
    )
}

/// Two active Action-required (one acknowledged), two active Warnings, one Warning cleared and
/// one Info point event; the Operator last visited between the first two and the rest. Returns the alert ids
/// as `(needs_attention, acknowledged)`.
fn seed(home: &Home, instance: &str) -> (AlertId, AlertId) {
    let paths = Paths::from_home(home.path());
    let clock = Arc::new(ManualClock::new(START));
    let store = AccountStore::open(&paths, clock.clone()).unwrap();
    let ids = SequenceIdGenerator::new();
    let scope = json!({ "instance": instance });
    let (approval, halt, unprotected, stale, info, spend) = (
        AlertId::generate(&ids),
        AlertId::generate(&ids),
        AlertId::generate(&ids),
        AlertId::generate(&ids),
        AlertId::generate(&ids),
        AlertId::generate(&ids),
    );
    let pair = || "BTC/USDT".to_owned();
    store
        .transact(&instance, |_| {
            vec![
                raised(
                    approval,
                    "approval_pending",
                    "action_required",
                    "req-1",
                    DescriptionFields::ApprovalPending { pair: pair() },
                    scope.clone(),
                ),
                raised(
                    halt,
                    "halt",
                    "warning",
                    "policy",
                    DescriptionFields::Halt { rule: "x".into() },
                    scope.clone(),
                ),
            ]
        })
        .unwrap();
    clock.advance(Duration::from_secs(60));
    store.record_last_visit(&instance).unwrap();
    clock.advance(Duration::from_secs(60));
    store
        .transact(&instance, |_| {
            vec![
                raised(
                    unprotected,
                    "unprotected_position",
                    "action_required",
                    "pos-1",
                    DescriptionFields::UnprotectedPosition { pair: pair() },
                    scope.clone(),
                ),
                raised(
                    stale,
                    "stale_data",
                    "warning",
                    "candles",
                    DescriptionFields::StaleData {
                        kinds: vec!["candles".into()],
                        minutes: 12,
                    },
                    scope.clone(),
                ),
                raised(
                    info,
                    "entry",
                    "info",
                    "t-1",
                    DescriptionFields::Entry { pair: pair() },
                    scope.clone(),
                ),
                raised(
                    spend,
                    "spend_cap",
                    "warning",
                    "daily_cap",
                    DescriptionFields::SpendCap {
                        phase: SpendPhase::Near,
                    },
                    json!("account"),
                ),
                NewEntry::new(
                    EntryKind::OperatorAction,
                    json!({"action_id": "1", "action": "alert_acknowledged", "alert_id": unprotected}),
                ),
                NewEntry::new(
                    EntryKind::AlertCleared,
                    json!({"alert_id": spend, "reason": "condition_absent", "duration_s": 0, "seen_count": 1}),
                ),
            ]
        })
        .unwrap();
    (approval, unprotected)
}

fn started() -> (Home, String) {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let id = s.id.clone();
    (home, id)
}

#[test]
fn json_carries_counts_since_last_visit_and_the_needs_attention_list() {
    let (home, id) = started();
    let (approval, _) = seed(&home, &id);
    let doc: Value = serde_json::from_str(&status(&home, &id, true)).unwrap();
    let alerts = &doc["alerts"];
    assert_eq!(alerts["action_required"], 2, "{alerts}");
    assert_eq!(alerts["warning"], 2, "{alerts}");
    // Point events (the entry) are born resolved, so nothing Info stays active.
    assert_eq!(alerts["info"], 0, "{alerts}");
    // Raised after the visit: unprotected, stale, entry and the (since cleared) spend cap.
    assert_eq!(alerts["since_last_visit"], 4, "{alerts}");
    let list = alerts["needs_attention"].as_array().unwrap();
    assert_eq!(
        list.len(),
        1,
        "an acknowledged alert is not listed: {alerts}"
    );
    assert_eq!(list[0]["alert_id"], approval.to_string());
    assert_eq!(list[0]["type"], "approval_pending");
    assert_eq!(list[0]["raised_at"], "2026-12-30T00:00:00Z");
}

#[test]
fn text_has_the_summary_line_and_one_line_per_needs_attention_alert() {
    let (home, id) = started();
    seed(&home, &id);
    let text = status(&home, &id, false);
    assert!(
        text.contains("Alerts: 2 action required, 2 warnings active (4 since last visit)"),
        "{text}"
    );
    let line = text
        .lines()
        .find(|l| l.contains("approval pending"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        line.trim_start().starts_with("‼ Action required"),
        "severity is a symbol and text: {line}"
    );
    assert!(line.contains("(BTC/USDT paper)"), "{line}");
    assert!(
        !text.contains("unprotected position"),
        "acknowledged alerts leave the list: {text}"
    );
}

#[test]
fn a_missing_account_log_is_an_empty_account_and_is_not_created() {
    let (home, id) = started();
    let log = Paths::from_home(home.path()).account_store_file();
    let existed = log.exists();
    let doc: Value = serde_json::from_str(&status(&home, &id, true)).unwrap();
    assert_eq!(
        doc["alerts"],
        json!({"action_required": 0, "warning": 0, "info": 0, "since_last_visit": 0,
               "needs_attention": []})
    );
    let text = status(&home, &id, false);
    assert!(
        text.contains("Alerts: none active (0 since last visit)"),
        "{text}"
    );
    assert_eq!(
        log.exists(),
        existed,
        "status must not create the account log"
    );
}

#[test]
fn status_never_appends_to_the_account_log() {
    let (home, id) = started();
    seed(&home, &id);
    let log = Paths::from_home(home.path()).account_store_file();
    let before = std::fs::read(&log).unwrap();
    status(&home, &id, false);
    status(&home, &id, true);
    assert_eq!(std::fs::read(&log).unwrap(), before);
}

#[test]
fn json_carries_the_health_block_with_seven_items_each_with_status_figure_and_time() {
    let (home, id) = started();
    let doc: Value = serde_json::from_str(&status(&home, &id, true)).unwrap();
    let health = &doc["health"];
    assert!(health["computed_at"].is_string(), "{health}");
    let items = health["items"].as_array().expect("items");
    let names: Vec<&str> = items.iter().map(|i| i["item"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "exchange",
            "data_freshness",
            "reconciliation",
            "ai_provider",
            "notification",
            "clock_offset",
            "request_limit"
        ]
    );
    for item in items {
        assert!(item["status"].is_string(), "{item}");
        assert!(item["symbol"].is_string(), "never colour alone: {item}");
        assert!(
            item["figure"].as_str().is_some_and(|f| !f.is_empty()),
            "{item}"
        );
        assert!(item.get("measured_at").is_some(), "{item}");
    }
    // A paper Instance has no reconciliation and no request-limit figure to show.
    let by = |name: &str| items.iter().find(|i| i["item"] == name).unwrap();
    assert_eq!(by("reconciliation")["status"], "not_applicable", "{health}");
    assert_eq!(by("request_limit")["status"], "not_applicable", "{health}");
    assert_eq!(by("notification")["status"], "not_applicable", "{health}");
    // `status` cannot see the Instance's AI requests, so it must not say that none was made.
    assert_eq!(
        by("ai_provider")["figure"],
        "not available to this command; a running Instance's dashboard shows it",
        "{health}"
    );
}

#[test]
fn text_has_a_health_block_with_a_symbol_and_text_per_item() {
    let (home, id) = started();
    let text = status(&home, &id, false);
    let block = text
        .split("Health:\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    let lines: Vec<&str> = block.lines().take(7).collect();
    for label in [
        "Exchange connectivity",
        "Data freshness",
        "Reconciliation",
        "AI provider",
        "Notifications",
        "Clock offset",
        "Request limit",
    ] {
        let line = lines
            .iter()
            .find(|l| l.contains(label))
            .unwrap_or_else(|| panic!("{label}: {text}"));
        let status_text = ["Healthy", "Degraded", "Failed", "Not applicable", "Unknown"];
        assert!(
            status_text.iter().any(|s| line.contains(s)),
            "status in words: {line}"
        );
    }
}

#[test]
fn the_health_block_never_appends_to_the_account_log() {
    let (home, id) = started();
    let log = Paths::from_home(home.path()).account_store_file();
    let before = std::fs::read(&log).ok();
    status(&home, &id, true);
    status(&home, &id, false);
    assert_eq!(std::fs::read(&log).ok(), before);
}
