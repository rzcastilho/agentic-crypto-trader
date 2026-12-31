//! US5 (012): the costs page and `/api/costs` show fees and AI spend against the caps (QS20).
//! Hermetic: loopback only, a trail seeded with usage entries of exact costs, a fixed clock.

mod common;

use std::net::SocketAddr;

use actrader::audit::spend_entry::SpendEventKind;
use actrader::audit::trades::{fold_trail, trade_costs};
use actrader::policy::risk_state::{Halt, HaltRule, InstanceRiskState, ResumeCondition};
use common::dashboard::{Fixture, aget, market_view, start_live};
use common::spend::SpendTrail;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::macros::datetime;

/// Day 20: 0.01 + 0.02 + 0.03 = 0.06. Day 21 (the page's day): 0.10 + 0.04 + unknown = 0.14.
/// A cap of 0.10 makes the day 140 % of it.
fn seeded(cap: Option<&str>) -> Fixture {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.records_dir()).unwrap();
    let mut trail = SpendTrail::new(&fixture.records_dir());
    trail.append_cycle(datetime!(2026-12-20 09:00:00 UTC), ["0.01", "0.02", "0.03"]);
    trail.append_cycle(
        datetime!(2026-12-21 09:00:00 UTC),
        ["0.10", "0.04", "unknown"],
    );
    if let Some(cap) = cap {
        trail.append_event(
            datetime!(2026-12-20 08:00:00 UTC),
            SpendEventKind::SettingsAtStart,
            json!({"cap": cap, "cap_source": "config file", "prices": {}}),
        );
    }
    fixture
}

async fn json_of(addr: SocketAddr) -> Value {
    let response = aget(addr, "/api/costs").await;
    assert_eq!(response.status, 200, "{}", response.body);
    serde_json::from_str(&response.body).unwrap()
}

async fn stored(fixture: &Fixture) -> SocketAddr {
    fixture.write_record("stopped", Some("2026-12-21T09:30:00Z"));
    let id = fixture.id.parse().unwrap();
    let record = actrader::store::read_record(&fixture.paths.record_file(&id)).unwrap();
    let source = actrader::dashboard::source::stored(
        record,
        actrader::dashboard::source::Liveness::NotAlive,
        fixture.records_dir(),
        datetime!(2026-12-21 10:00:00 UTC),
    )
    .unwrap_or_else(|e| panic!("stored source: {}", e.render()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let secret =
        actrader::dashboard::guard::SessionSecret::generate(&common::dashboard::FixedSecret);
    let app = actrader::dashboard::router(
        source,
        actrader::dashboard::guard::Guard::new(addr.port(), secret),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

#[tokio::test(flavor = "multi_thread")]
async fn the_json_figures_match_the_stored_records() {
    let live = start_live(seeded(Some("0.10")), Some(market_view(Some("100"), false))).await;
    let costs = json_of(live.addr).await;

    assert_eq!(costs["mode"], "paper");
    assert_eq!(costs["quote"], "USDT");
    assert!(["full", "partial", "not_enforced"].contains(&costs["enforcement"].as_str().unwrap()));
    assert!(costs["unpriced_tiers"].is_array());

    let today = &costs["today"];
    assert_eq!(today["spend"], "0.14");
    assert_eq!(
        (today["requests"].as_u64(), today["unknown"].as_u64()),
        (Some(3), Some(1))
    );
    assert_eq!(today["cap"], "0.1");
    assert_eq!(today["pct_of_cap"], "140.00");
    assert_eq!(today["position_management"], true);
    assert_eq!(today["resets_at"], "2026-12-22T00:00:00Z");

    let rolling = &costs["rolling_30d"];
    assert_eq!(rolling["spend"], "0.2");
    assert_eq!(rolling["pct"], "0.02");
    assert_eq!(rolling["warning_pct"], "2");
    assert_eq!(rolling["halt_pct"], "5");
    assert_eq!(rolling["allocation"], "1000");
    assert_eq!(costs["since_start"]["spend"], "0.2");
    assert_eq!(costs["since_start"]["requests"], 6);

    // Newest day first; both have no fills.
    let days = costs["days"].as_array().unwrap();
    assert_eq!(days.len(), 2);
    assert_eq!(
        days[0],
        json!({"day": "2026-12-21", "fees": "0", "ai_spend": "0.14", "requests": 3, "unknown": 1})
    );
    assert_eq!(
        days[1],
        json!({"day": "2026-12-20", "fees": "0", "ai_spend": "0.06", "requests": 3, "unknown": 0})
    );

    // Per-role spend adds up to the total; no position, so nothing is attributed to a trade.
    let roles = costs["roles"].as_array().unwrap();
    let sum: Decimal = roles
        .iter()
        .map(|r| r["spend"].as_str().unwrap().parse::<Decimal>().unwrap())
        .sum();
    assert_eq!(sum, "0.2".parse::<Decimal>().unwrap());
    assert_eq!(costs["trades"], json!([]));
    assert_eq!(costs["not_attributed"]["spend"], "0.2");
    assert_eq!(costs["not_attributed"]["requests"], 6);

    let total = &costs["total_cost"];
    assert_eq!(total["amount"], "0.2");
    assert_eq!(total["pct_allocation"], "0.02");
    assert_eq!(total["pct_gross"], Value::Null);
    assert_eq!(total["gross_note"], "no position has closed yet");
    assert_eq!(costs["halts"], json!([]));
    assert_eq!(costs["warning"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_lists_its_sections_in_order_and_labels_a_day_above_the_cap() {
    let live = start_live(seeded(Some("0.10")), Some(market_view(Some("100"), false))).await;
    let page = aget(live.addr, "/costs").await;
    assert_eq!(page.status, 200);
    let html = &page.body;
    let at = |marker: &str| {
        html.find(marker)
            .unwrap_or_else(|| panic!("no {marker} in the page"))
    };
    let order = [
        "id=\"spend-banner\"",
        "id=\"today\"",
        "id=\"rolling\"",
        "id=\"days\"",
        "id=\"roles\"",
        "id=\"trades\"",
        "id=\"total\"",
    ];
    for pair in order.windows(2) {
        assert!(at(pair[0]) < at(pair[1]), "{} before {}", pair[0], pair[1]);
    }
    assert!(html.contains("data-field=\"position-management\""));
    assert!(html.contains("position management"));
    assert!(html.contains("data-controls=\"true\""));
    assert!(html.contains("[1 request of unknown cost]"));
    assert!(html.contains("140.00 % of the cap"));
    assert!(html.contains("data-day=\"2026-12-21\"") && html.contains("data-day=\"2026-12-20\""));
    assert!(html.contains("warning above 2 %") && html.contains("halt above 5 %"));
    assert!(html.contains("share of the gross result not shown: no position has closed yet"));
    // The Instance page links to it.
    // The page before the refresher publishes its first state is a skeleton without the link, so
    // wait (bounded) for the dashboard rather than racing it.
    let mut instance = aget(live.addr, "/").await;
    for _ in 0..50 {
        if instance.body.contains("href=\"/costs\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        instance = aget(live.addr, "/").await;
    }
    assert!(instance.body.contains("href=\"/costs\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_day_under_the_cap_is_not_labelled_position_management() {
    let live = start_live(seeded(Some("3.00")), Some(market_view(Some("100"), false))).await;
    let costs = json_of(live.addr).await;
    assert_eq!(costs["today"]["pct_of_cap"], "4.67");
    assert_eq!(costs["today"]["position_management"], false);
    let page = aget(live.addr, "/costs").await;
    assert!(!page.body.contains("data-field=\"position-management\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_cap_in_force_the_page_says_so() {
    let live = start_live(seeded(None), Some(market_view(Some("100"), false))).await;
    let costs = json_of(live.addr).await;
    assert_eq!(costs["today"]["cap"], Value::Null);
    assert_eq!(costs["today"]["pct_of_cap"], Value::Null);
    let page = aget(live.addr, "/costs").await;
    assert!(page.body.contains("no daily cap in force"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_stopped_instance_shows_the_same_figures_without_controls() {
    let fixture = seeded(Some("0.10"));
    let mut state = InstanceRiskState::fresh(
        Some(Decimal::from(1000)),
        datetime!(2026-12-21 00:00:00 UTC),
    );
    state.active_halts.push(Halt {
        rule: HaltRule::AiSpend30Day,
        measured: "5.5".to_owned(),
        limit: "5".to_owned(),
        since: datetime!(2026-12-21 09:00:00 UTC),
        resume: ResumeCondition::Operator,
    });
    let fixture = fixture.with_risk_state(&state);
    let addr = stored(&fixture).await;
    let costs = json_of(addr).await;
    assert_eq!(costs["today"]["spend"], "0.14");
    assert_eq!(costs["since_start"]["spend"], "0.2");
    assert_eq!(costs["halts"], json!(["ai-spend-30-day"]));

    let page = aget(addr, "/costs").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-controls=\"false\""));
    assert!(page.body.contains("data-field=\"read-only\""));
    assert!(page.body.contains("Halted: ai-spend-30-day"));
    assert!(
        !page.body.contains("resume-link"),
        "a stopped Instance has no control"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_resume_control_is_disabled_with_the_reason_while_the_data_is_stale() {
    let mut state = InstanceRiskState::fresh(
        Some(Decimal::from(1000)),
        datetime!(2026-12-21 00:00:00 UTC),
    );
    state.active_halts.push(Halt {
        rule: HaltRule::AiSpend30Day,
        measured: "5.5".to_owned(),
        limit: "5".to_owned(),
        since: datetime!(2026-12-21 09:00:00 UTC),
        resume: ResumeCondition::Operator,
    });
    // Fresh market data: the way to the resume is a link.
    let live = start_live(
        seeded(Some("3.00")).with_risk_state(&state),
        Some(market_view(Some("100"), false)),
    )
    .await;
    let costs = wait_for_halt(live.addr).await;
    assert_eq!(costs["halts"], json!(["ai-spend-30-day"]));
    let page = aget(live.addr, "/costs").await;
    assert!(page.body.contains("<a id=\"resume-link\""), "{}", page.body);

    // Stale market data: disabled, with the reason.
    let stale = start_live(
        seeded(Some("3.00")).with_risk_state(&state),
        Some(market_view(Some("100"), true)),
    )
    .await;
    wait_for_halt(stale.addr).await;
    let page = aget(stale.addr, "/costs").await;
    assert!(page.body.contains("data-controls=\"false\""));
    assert!(page.body.contains("aria-disabled=\"true\""));
    assert!(
        page.body
            .contains("Controls are disabled while the market data is stale")
    );
    assert!(page.body.contains("bid/ask older than 10 seconds"));
}

/// The refresher publishes the first state within a moment; wait for the halt to show.
async fn wait_for_halt(addr: SocketAddr) -> Value {
    for _ in 0..40 {
        let costs = json_of(addr).await;
        if costs["halts"] != json!([]) {
            return costs;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the halt never showed in /api/costs");
}

#[test]
fn fees_are_summed_per_utc_day_and_per_trade_from_the_fills() {
    let trail =
        std::path::Path::new("tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8/trail.jsonl");
    let trades = fold_trail(trail).unwrap();
    let costs = trade_costs(&trades);
    let fills: Vec<_> = trades
        .positions
        .iter()
        .flat_map(|p| p.orders.iter().flat_map(|o| &o.fills))
        .collect();
    assert!(!fills.is_empty(), "the fixture trail holds fills");
    let hand: Decimal = fills.iter().map(|f| f.fee_quote).sum();
    assert_eq!(costs.fees_total, hand);
    assert_eq!(costs.fees_by_day.values().copied().sum::<Decimal>(), hand);
    assert_eq!(costs.fees_by_trade.values().copied().sum::<Decimal>(), hand);
    for (day, fees) in &costs.fees_by_day {
        let expected: Decimal = fills
            .iter()
            .filter(|f| f.observed_at.to_offset(time::UtcOffset::UTC).date() == *day)
            .map(|f| f.fee_quote)
            .sum();
        assert_eq!(*fees, expected, "{day}");
    }
}
