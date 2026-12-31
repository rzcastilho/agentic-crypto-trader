//! Never a blank, misleading or silently outdated page (feature 007 US4, FR-022 to FR-025,
//! FR-032, research D13/D14). Hermetic: loopback only, fixture files, injected clock (10:00:00 UTC
//! on a 5 m Instance, so the first cycle is at 10:05:00).

mod common;

use std::time::Duration;

use actrader::market::snapshot::{MarketView, WarmUpSeriesView};
use common::dashboard::{
    Fixture, LiveDashboard, aget, field_text, market_view, paper_file, start_live,
};
use common::trail::{V2Kind, modify_line};

/// Wait until `/api/state` is served (the refresher's first pass), at most 5 s.
async fn ready(d: &LiveDashboard) {
    for _ in 0..50 {
        if aget(d.addr, "/api/state").await.status == 200 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the refresher never published a state");
}

async fn page_of(fixture: Fixture, market: Option<MarketView>) -> (LiveDashboard, String) {
    let d = start_live(fixture, market).await;
    ready(&d).await;
    let body = aget(d.addr, "/").await.body;
    (d, body)
}

fn attr(body: &str, name: &str) -> String {
    let marker = format!("{name}=\"");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("no {name} in page"))
        + marker.len();
    body[start..start + body[start..].find('"').expect("closing quote")].to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_cycle_is_announced_with_its_time_and_a_countdown() {
    let (_d, body) = page_of(Fixture::new(), Some(market_view(Some("64210"), false))).await;
    assert!(body.contains("id=\"first-cycle\""), "{body}");
    assert_eq!(
        field_text(&body, "first-cycle-at"),
        "2026-12-21 10:05:00 UTC"
    );
    assert_eq!(attr(&body, "data-countdown-to"), "2026-12-21T10:05:00Z");
    assert_eq!(attr(&body, "data-server-now"), "2026-12-21T10:00:00Z");
    assert!(
        body.contains("the agent team looks at the market and decides to enter or take no action")
    );
    assert!(!body.contains("id=\"no-action-note\""));
    assert!(!body.contains("id=\"integrity-warning\""));
    assert!(!body.contains("id=\"final-state\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_warm_up_promises_no_time() {
    let mut market = market_view(Some("64210"), false);
    market.warm_up.complete = false;
    market.warm_up.estimate_seconds = Some(3600);
    market.warm_up.series.push(WarmUpSeriesView {
        interval: "5m".parse().expect("interval"),
        closed: 120,
        remaining: 80,
    });
    let (_d, body) = page_of(Fixture::new(), Some(market)).await;
    assert!(body.contains("id=\"first-cycle\""));
    assert!(
        body.contains("data-field=\"first-cycle-warm-up\""),
        "{body}"
    );
    assert!(body.contains("warm-up:"));
    assert!(!body.contains("data-countdown-to"), "no time is promised");
}

#[tokio::test(flavor = "multi_thread")]
async fn cycles_without_a_trade_explain_that_no_action_is_normal() {
    let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
    let (_d, body) = page_of(fixture, Some(market_view(Some("64210"), false))).await;
    assert!(body.contains("id=\"no-action-note\""), "{body}");
    assert!(body.contains("take no action is normal"));
    assert!(body.contains("href=\"/records/latest\""));
    assert!(!body.contains("id=\"first-cycle\""), "a record exists");
}

#[tokio::test(flavor = "multi_thread")]
async fn panels_without_data_are_skeletons_never_blank() {
    let (_d, body) = page_of(Fixture::new(), None).await;
    assert!(
        body.contains("<div class=\"skeleton\" aria-busy=\"true\">"),
        "{body}"
    );
    assert!(body.contains("loading — last data at unknown"));
    assert!(body.contains("id=\"chart\"") && body.contains("id=\"capital\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_integrity_check_warns_everywhere_and_hides_nothing() {
    let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
    let trail = fixture.records_dir().join("trail.jsonl");
    modify_line(&trail, 0, |line| {
        line.replace("\"reasoned\"", "\"tampered\"")
    });
    let record = fixture.trail().record_ids[0].to_string();
    let id = fixture.id.clone();
    let (d, body) = page_of(fixture, Some(market_view(Some("64210"), false))).await;
    let warning = format!("record integrity check failed at entry 1 — run: actrader verify {id}");
    assert!(body.contains("id=\"integrity-warning\""), "{body}");
    assert!(body.contains(&warning), "{body}");
    let page = aget(d.addr, &format!("/records/{record}")).await;
    assert_eq!(page.status, 200, "the record is still shown");
    assert!(page.body.contains(&warning));
    assert!(page.body.contains("id=\"decision-record\""));
    let state = aget(d.addr, "/api/state").await.body;
    assert!(state.contains("\"first_failing_seq\":1"), "{state}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_intact_trail_shows_no_warning() {
    let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
    let (_d, body) = page_of(fixture, Some(market_view(Some("64210"), false))).await;
    assert!(!body.contains("id=\"integrity-warning\""), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_instance_shows_its_final_state_read_only() {
    let fixture = Fixture::new().with_paper_account(&paper_file("357.90", true));
    fixture.write_record("stopped", Some("2026-12-21T09:30:00Z"));
    let (_d, body) = page_of(fixture, Some(market_view(Some("64210"), false))).await;
    assert!(body.contains("id=\"final-state\""), "{body}");
    assert_eq!(field_text(&body, "stop-reason"), "stopped");
    assert!(body.contains("final stored state, as of 2026-12-21T09:30:00Z"));
    assert!(body.contains("simulated position remains open and is no longer monitored"));
    assert!(
        !body.contains("id=\"feed-toggle\""),
        "no control on a stopped page"
    );
    assert!(!body.contains("id=\"first-cycle\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_instance_without_a_position_says_nothing_remains_open() {
    let fixture = Fixture::new();
    fixture.write_record("stopped", Some("2026-12-21T09:30:00Z"));
    let (_d, body) = page_of(fixture, None).await;
    assert!(body.contains("id=\"final-state\""));
    assert!(!body.contains("no longer monitored"));
}

#[test]
fn the_five_second_silence_rule_is_in_the_script_and_the_banner_starts_hidden() {
    let js = include_str!("../src/dashboard/assets/app.js");
    assert!(js.contains("var SILENCE_MS = 5000;"));
    assert!(js.contains("stale since"));
    assert!(js.contains("last known"));
    assert!(
        js.contains("addEventListener('stopped'"),
        "the stopped event is handled"
    );
    assert!(js.contains("data-countdown-to"));
    let css = include_str!("../src/dashboard/assets/app.css");
    assert!(css.contains("prefers-reduced-motion"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_disconnected_banner_is_in_the_page_hidden() {
    let (_d, body) = page_of(Fixture::new(), Some(market_view(Some("64210"), false))).await;
    assert!(
        body.contains("<div id=\"disconnected\" role=\"alert\" hidden>"),
        "{body}"
    );
}

// ---- feature 009 US2.8: the threshold control says why it cannot be used ---------------------

async fn threshold_state(d: &LiveDashboard) -> serde_json::Value {
    let state: serde_json::Value =
        serde_json::from_str(&aget(d.addr, "/api/state").await.body).expect("state json");
    state["threshold"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_threshold_control_is_enabled_for_a_running_instance_with_rules() {
    let (d, body) = page_of(Fixture::new(), Some(market_view(Some("64210"), false))).await;
    let t = threshold_state(&d).await;
    assert_eq!(t["enabled"], true, "{t}");
    assert_eq!(t["value"], "unlimited");
    assert_eq!(t["source"], "default");
    assert!(t["allowed_decimals"].is_u64(), "{t}");
    assert_eq!(field_text(&body, "threshold-value"), "unlimited");
    assert_eq!(field_text(&body, "threshold-disabled"), "");
    assert!(body.contains("id=\"threshold-form\""), "{body}");
    assert!(!body.contains(
        "id=\"threshold-input\" type=\"text\" inputmode=\"decimal\" autocomplete=\"off\" disabled"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_threshold_control_is_disabled_with_a_reason_until_the_rules_are_loaded() {
    let (d, body) = page_of(Fixture::new(), None).await;
    let t = threshold_state(&d).await;
    assert_eq!(t["enabled"], false, "{t}");
    assert!(t["allowed_decimals"].is_null());
    let reason = field_text(&body, "threshold-disabled");
    assert!(reason.contains("trading rules are not loaded"), "{reason}");
    assert!(body.contains("autocomplete=\"off\" disabled"), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_threshold_control_is_disabled_with_a_reason_when_the_instance_is_stopped() {
    let fixture = Fixture::new().with_paper_account(&paper_file("357.90", true));
    fixture.write_record("stopped", Some("2026-12-21T09:30:00Z"));
    let (d, body) = page_of(fixture, Some(market_view(Some("64210"), false))).await;
    let t = threshold_state(&d).await;
    assert_eq!(t["enabled"], false, "{t}");
    let reason = field_text(&body, "threshold-disabled");
    assert!(reason.contains("not running"), "{reason}");
    // The value and its history stay visible.
    assert_eq!(field_text(&body, "threshold-value"), "unlimited");
    assert!(body.contains("id=\"threshold-history\""));
}

#[test]
fn a_disconnected_page_locks_the_threshold_control_and_dismiss_sends_nothing() {
    let js = include_str!("../src/dashboard/assets/app.js");
    assert!(js.contains("function lockThreshold"));
    assert!(js.contains("setTimeout(lockThreshold"));
    // The confirmation text is the server's and goes in as text, never markup.
    assert!(js.contains("getElementById('threshold-confirm-text').textContent = b.text"));
    let dismiss = js
        .split("getElementById('threshold-confirm-no')")
        .nth(1)
        .expect("dismiss handler");
    let dismiss = &dismiss[..dismiss.find("});").unwrap()];
    assert!(!dismiss.contains("fetch("), "{dismiss}");
}

/// FR-018 (feature 011): the settings page locks every control while the stream is stale or
/// disconnected, shows the dashboard's own explanation, and a submit on a locked control sends
/// nothing and queues nothing.
#[test]
fn a_disconnected_page_locks_every_settings_control_and_a_locked_submit_sends_nothing() {
    let js = include_str!("../src/dashboard/assets/app.js");
    assert!(js.contains("function lockSettings"));
    assert!(js.contains("setTimeout(lockSettings"));
    assert!(js.contains(".setting-form input, .setting-form button"));
    // The explanation text is the dashboard's, shown where the result goes, and goes in as text.
    assert!(js.contains("Live updates stopped"));
    let submit = js
        .split("function submitSetting")
        .nth(1)
        .expect("submit handler");
    let submit = &submit[..submit.find("window.fetch(").expect("one fetch")];
    // Everything before the first request is the lock check: it returns before any fetch.
    assert!(
        submit.contains("if (settingsLocked()) { lockSettings(); return; }"),
        "{submit}"
    );
    // Nothing is stored for later: no timer, no queue, no storage.
    let whole = js.split("function submitSetting").nth(1).unwrap();
    let whole = &whole[..whole.find("function refreshSettings").unwrap()];
    for forbidden in ["setTimeout", "localStorage", "queue", "retry"] {
        assert!(!whole.contains(forbidden), "{forbidden}");
    }
}

/// A page opened before any request exists renders the card empty, so the script must name the
/// asset in the reduced-quantity label when a request arrives.
#[test]
fn the_page_script_names_the_asset_of_a_request_that_arrives_after_the_page_loaded() {
    let page = include_str!("../src/dashboard/instance_page.rs");
    assert!(
        page.contains("data-field=\\\"approval-base\\\""),
        "no element to fill"
    );
    let js = include_str!("../src/dashboard/assets/app.js");
    assert!(js.contains("setField('approval-base'"), "never filled");
    // Card values are addressed by `data-field`; none of them has an id to look up.
    for name in ["approval-pair", "approval-entry-bound"] {
        let by_id = format!("getElementById('{name}')");
        assert!(!js.contains(&by_id), "{by_id} finds nothing");
    }
}
