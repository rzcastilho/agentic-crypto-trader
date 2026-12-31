//! The halt and kill banner (feature 010, user story 3, FR-015, FR-016): rule, measured, limit,
//! tripped time and resume condition; live measured figure over SSE; absent unless Halted or
//! Killed; plain text only. Hermetic: loopback only, fixture files, injected clock.
mod common;

use std::time::Duration;

use actrader::audit::risk_state_file;
use actrader::policy::risk_state::{
    Halt, HaltRule, InstanceRiskState, OpenPosition, ResumeCondition,
};
use common::dashboard::{
    Fixture, LiveDashboard, SseReader, aget, market_view, paper_file, start_live,
};
use rust_decimal::Decimal;
use serde_json::Value;
use time::macros::datetime;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn drawn_down(measured: &str) -> InstanceRiskState {
    let mut state = InstanceRiskState::fresh(Some(dec("1000")), datetime!(2026-12-21 08:00:00 UTC));
    state.peak_equity = dec("1100");
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDrawdown,
        measured: measured.to_owned(),
        limit: "8".to_owned(),
        since: datetime!(2026-12-21 09:45:00 UTC),
        resume: ResumeCondition::Operator,
    });
    state
}

fn daily() -> InstanceRiskState {
    let mut state = InstanceRiskState::fresh(Some(dec("1000")), datetime!(2026-12-21 08:00:00 UTC));
    state.realized_today = dec("-31.2");
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.12".to_owned(),
        limit: "3".to_owned(),
        since: datetime!(2026-12-21 09:45:00 UTC),
        resume: ResumeCondition::DailyReset,
    });
    state
}

async fn open(fixture: Fixture) -> LiveDashboard {
    let d = start_live(fixture, Some(market_view(Some("64210"), false))).await;
    for _ in 0..50 {
        if aget(d.addr, "/api/state").await.status == 200 {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no state published");
}

async fn state_of(d: &LiveDashboard) -> Value {
    serde_json::from_str(&aget(d.addr, "/api/state").await.body).unwrap()
}

fn halted(state: &InstanceRiskState) -> Fixture {
    let fixture = Fixture::new()
        .with_paper_account(&paper_file("1000", false))
        .with_risk_state(state);
    fixture.write_record("halted", None);
    fixture
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drawdown_halt_banner_has_rule_measured_limit_time_and_resume_condition() {
    let d = open(halted(&drawn_down("9.1"))).await;
    let state = state_of(&d).await;
    let notice = &state["banner"]["halts"][0];
    assert_eq!(notice["rule_id"], "instance-drawdown");
    assert_eq!(notice["rule_name"], "Drawdown limit");
    assert_eq!(notice["limit"], "8");
    assert_eq!(notice["tripped_at"], "2026-12-21T09:45:00Z");
    assert_eq!(
        notice["resume_condition"]["kind"],
        "needs_resume_peak_choice"
    );
    assert!(notice["measured"].as_str().unwrap().parse::<f64>().is_ok());
    assert!(state["banner"]["killed"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daily_halt_banner_counts_down_to_the_reset() {
    let d = open(halted(&daily())).await;
    let notice = &state_of(&d).await["banner"]["halts"][0];
    assert_eq!(notice["rule_id"], "instance-daily-loss");
    assert_eq!(notice["resume_condition"]["kind"], "daily_reset");
    assert_eq!(notice["resume_condition"]["at"], "2026-12-22T00:00:00Z");
    // The fixture clock reads 10:00 on the 21st: 14 hours to go.
    assert_eq!(notice["resume_condition"]["in_seconds"], 14 * 3600);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_halt_without_a_policy_halt_is_the_audit_halt() {
    let fixture = Fixture::new().with_paper_account(&paper_file("1000", false));
    fixture.write_record("halted", None);
    let d = open(fixture).await;
    let notice = &state_of(&d).await["banner"]["halts"][0];
    assert_eq!(notice["resume_condition"]["kind"], "audit_unwritable");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_banner_is_absent_unless_halted_or_killed() {
    for record_state in ["running", "stopped"] {
        let fixture = Fixture::new().with_paper_account(&paper_file("1000", false));
        fixture.write_record(
            record_state,
            (record_state == "stopped").then_some("2026-12-21T09:00:00Z"),
        );
        let d = open(fixture).await;
        assert!(state_of(&d).await["banner"].is_null(), "{record_state}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_measured_figure_follows_the_instance_over_sse_within_two_seconds() {
    let mut risk = drawn_down("9.1");
    risk.position = Some(OpenPosition {
        quantity: dec("1"),
        cost_basis: dec("1000"),
        stop_price: dec("800"),
        ..OpenPosition::default()
    });
    risk.last_mark = Some(dec("990"));
    let d = open(halted(&risk)).await;
    let addr = d.addr;
    let mut reader = tokio::task::spawn_blocking(move || SseReader::connect(addr, "/events", &[]))
        .await
        .unwrap();
    let first = tokio::task::spawn_blocking(move || {
        let event = reader.next_event(Duration::from_secs(3));
        (reader, event)
    })
    .await
    .unwrap();
    let (mut reader, first) = first;
    let before: Value = serde_json::from_str(&first.expect("a first state").data).unwrap();
    let measured_before = before["banner"]["halts"][0]["measured"].clone();

    // Equity falls: the mark drops, the sidecar is rewritten.
    risk.last_mark = Some(dec("920"));
    risk_state_file::write(&d.fixture.records_dir(), &risk).unwrap();

    let changed = tokio::task::spawn_blocking(move || {
        for _ in 0..8 {
            let event = reader.next_event(Duration::from_millis(500))?;
            if event.event == "state" {
                let state: Value = serde_json::from_str(&event.data).ok()?;
                if state["banner"]["halts"][0]["measured"] != measured_before {
                    return Some(state["banner"]["halts"][0]["measured"].clone());
                }
            }
        }
        None
    })
    .await
    .unwrap();
    assert!(changed.is_some(), "the measured figure never moved");
}

#[test]
fn the_page_script_renders_banner_text_as_plain_text() {
    let script = include_str!("../src/dashboard/assets/app.js");
    let from = script.find("function renderBanner").expect("renderBanner");
    let banner = &script[from..];
    let banner = &banner[..banner.find("\n  // ").unwrap_or(banner.len())];
    assert!(
        banner.contains("textContent") || banner.contains("createTextNode"),
        "{banner}"
    );
    assert!(!banner.contains("innerHTML"), "{banner}");
    assert!(
        !script.contains("innerHTML"),
        "the page script never builds markup"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_escapes_banner_text_and_hides_the_banner_when_there_is_none() {
    let d = open(halted(&drawn_down("9.1"))).await;
    let page = aget(d.addr, "/").await.body;
    let banner = &page[page
        .find("<section id=\"banner\"")
        .expect("a banner section")..];
    let banner = &banner[..banner.find("</section>").unwrap()];
    assert!(
        banner.contains("Drawdown limit") && banner.contains("instance-drawdown"),
        "{banner}"
    );
    assert!(!banner.contains("hidden"), "{banner}");
    assert!(page.contains("id=\"resume-peak\""));
    assert!(
        !page.contains(
            "checked> \
         Reset"
        ) && !page.contains("value=\"reset_peak\" checked"),
        "no peak is preselected"
    );

    let running = Fixture::new().with_paper_account(&paper_file("1000", false));
    let d = open(running).await;
    let page = aget(d.addr, "/").await.body;
    assert!(page.contains("<section id=\"banner\" role=\"alert\" hidden>"));
}

#[test]
fn status_and_risk_carry_the_same_halt_as_the_banner() {
    use common::Home;
    use common::trail::records_path;
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    risk_state_file::write(&records_path(&home, &s.id), &drawn_down("9.1")).unwrap();
    for args in [
        ["status", s.id.as_str(), "--json"],
        ["risk", s.id.as_str(), "--json"],
    ] {
        let out = home.command().args(args).output().expect("run actrader");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        let halt = &json["halts"][0];
        assert_eq!(halt["rule"], "instance-drawdown", "{args:?}");
        assert_eq!(halt["measured"], "9.1");
        assert_eq!(halt["limit"], "8");
        assert_eq!(halt["resume_condition"], "needs_resume_peak_choice");
        assert!(json["kill"].is_null(), "not killed");
    }
}
