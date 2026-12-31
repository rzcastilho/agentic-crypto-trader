//! US5 (012): `status` and `status --json` carry the AI spend against the cap (QS21).
//! Hermetic: a stopped Instance whose trail is seeded with usage entries of exact costs.

mod common;

use actrader::audit::spend_entry::SpendEventKind;
use common::spend::SpendTrail;
use common::trail::{checkpoint_path, trail_path};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};

/// A stopped Instance whose trail holds one cycle of three requests, stamped moments ago:
/// 0.10 + 0.20 + one of unknown cost; with `cap`, a start event that states it.
fn instance(cap: Option<&str>) -> (common::Home, String) {
    let home = common::Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let mut trail = SpendTrail::new(scratch.path());
    let at = OffsetDateTime::now_utc() - Duration::seconds(2);
    trail.append_cycle(at, ["0.10", "0.20", "unknown"]);
    if let Some(cap) = cap {
        trail.append_event(
            at,
            SpendEventKind::SettingsAtStart,
            json!({"cap": cap, "cap_source": "proposed from interval", "prices": {}}),
        );
    }
    std::fs::copy(&trail.trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&trail.checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id)
}

fn status(home: &common::Home, id: &str, json: bool) -> String {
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
fn the_json_carries_the_spend_object_with_decimals_as_strings() {
    let (home, id) = instance(Some("3.00"));
    let doc: Value = serde_json::from_str(&status(&home, &id, true)).unwrap();
    assert!(doc["instance"].is_object(), "existing fields stay");
    let spend = &doc["ai_spend"];
    assert!(["full", "partial", "not_enforced"].contains(&spend["enforcement"].as_str().unwrap()));
    assert!(spend["unpriced_tiers"].is_array());

    let today = &spend["today"];
    assert_eq!(today["spend"], "0.3");
    assert_eq!(today["requests"], 3);
    assert_eq!(today["unknown"], 1);
    assert_eq!(today["cap"], "3");
    assert_eq!(today["cap_source"], "proposed from interval");
    assert_eq!(today["pct_of_cap"], "10.00");
    assert!(today["resets_at"].as_str().unwrap().ends_with("T00:00:00Z"));

    let rolling = &spend["rolling_30d"];
    assert_eq!(rolling["spend"], "0.3");
    assert_eq!(rolling["warning_pct"], "2");
    assert_eq!(rolling["halt_pct"], "5");
    assert!(rolling["pct"].is_string() && rolling["allocation"].is_string());
    assert_eq!(spend["since_start"]["spend"], "0.3");
    assert_eq!(spend["since_start"]["requests"], 3);
    assert_eq!(spend["halts"], json!([]));
    assert_eq!(spend["warning"], false);
    assert!(
        spend.get("estimate").is_some(),
        "estimate is a key, null when unpriced"
    );
    // The tables of the costs page stay off `status`.
    assert!(spend.get("days").is_none() && spend.get("roles").is_none());
}

#[test]
fn the_human_lines_show_today_against_the_cap_and_the_unknown_requests() {
    let (home, id) = instance(Some("3.00"));
    let text = status(&home, &id, false);
    let line = text
        .lines()
        .find(|l| l.starts_with("AI spend today:"))
        .unwrap_or_else(|| panic!("no AI spend today line:\n{text}"));
    assert_eq!(
        line,
        "AI spend today: 0.30 / 3.00 USDT (10.00 %), resets 00:00 UTC   [1 request of unknown cost]"
    );
    assert!(text.contains("AI spend 30 days: 0.3 USDT"), "{text}");
}

#[test]
fn with_no_cap_the_line_says_so() {
    let (home, id) = instance(None);
    let text = status(&home, &id, false);
    assert!(
        text.contains("AI spend today: 0.30 USDT (no daily cap), resets 00:00 UTC"),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&status(&home, &id, true)).unwrap();
    assert_eq!(doc["ai_spend"]["today"]["cap"], Value::Null);
}
