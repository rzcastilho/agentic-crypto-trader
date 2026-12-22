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
