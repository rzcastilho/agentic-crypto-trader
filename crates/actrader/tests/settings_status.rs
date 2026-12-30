//! US6 (011), `status`: the strategy profile and tier rows with their sources, and a pending
//! change as `pending: <value>, takes effect about HH:MM UTC` (FR-034). The pending value is
//! read from the persisted lifecycle snapshot.

mod common;

use std::path::PathBuf;

use common::Home;
use serde_json::{Value, json};

fn record_file(home: &Home, id: &str) -> PathBuf {
    home.path()
        .join("state/instances")
        .join(format!("{id}.json"))
}

/// Put a snapshot with one pending strategy profile change into the Instance's record file.
fn patch_snapshot(home: &Home, id: &str) {
    let path = record_file(home, id);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["settings_snapshot"] = json!({
        "in_force_from": "2026-12-30T09:00:00Z",
        "in_force": [{"key": "strategy_profile", "value": "trend_following@1",
                      "source": {"kind": "default"}}],
        "pending": [{"key": "strategy_profile", "value": "breakout@1",
                     "action_id": "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a",
                     "changed_at": "2026-12-30T10:05:00Z"}],
        "promote_at": "2026-12-30T10:30:00Z",
    });
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
}

fn status(home: &Home, id: &str, json: bool) -> String {
    let mut command = home.command();
    command.args(["status", id]);
    if json {
        command.arg("--json");
    }
    let out = command.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn status_shows_the_strategy_profile_and_tier_rows_with_sources() {
    let home = Home::new();
    let s = home.start(&[
        "BTC/USDT",
        "1h",
        "--strategy-profile",
        "breakout",
        "--tier",
        "news_analyst=advanced",
    ]);
    let text = status(&home, &s.id, false);
    let line = |label: &str| {
        text.lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("no {label} row in:\n{text}"))
            .to_owned()
    };
    assert!(line("strategy profile").contains("breakout"), "{text}");
    assert!(line("strategy profile").ends_with("command line"), "{text}");
    assert!(line("tier news_analyst").contains("advanced"), "{text}");
    assert!(line("tier strategist").ends_with("default"), "{text}");
    // Nothing pending: no pending text anywhere.
    assert!(!text.contains("pending:"), "{text}");
}

#[test]
fn a_pending_value_is_shown_with_the_time_it_takes_effect() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    patch_snapshot(&home, &s.id);
    let text = status(&home, &s.id, false);
    assert!(
        text.contains("pending: breakout@1, takes effect about 10:30 UTC"),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&status(&home, &s.id, true)).unwrap();
    let rows = doc["instance"]["settings"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["key"] == "strategy_profile")
        .unwrap();
    assert_eq!(row["pending"]["value"], "breakout@1");
    assert_eq!(row["pending"]["takes_effect"], "about 10:30 UTC");
    assert_eq!(row["pending"]["never_took_effect"], false);
    let other = rows.iter().find(|r| r["key"] == "risk_per_trade").unwrap();
    assert_eq!(other["pending"], Value::Null);
}

#[test]
fn after_a_stop_before_promotion_the_pending_value_never_took_effect() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let stop = home.command().args(["stop", &s.id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    patch_snapshot(&home, &s.id);
    let text = status(&home, &s.id, false);
    assert!(
        text.contains("pending: breakout@1, never took effect"),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&status(&home, &s.id, true)).unwrap();
    let rows = doc["instance"]["settings"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["key"] == "strategy_profile")
        .unwrap();
    assert_eq!(row["pending"]["never_took_effect"], true);
    assert_eq!(row["pending"]["takes_effect"], Value::Null);
}
