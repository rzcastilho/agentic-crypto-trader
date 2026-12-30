//! The Instance view over HTTP (feature 007 US1, contracts/dashboard-http.md §4,
//! contracts/view-state.md). Hermetic: loopback only, fixture files, injected clock.

mod common;

use std::time::Duration;

use actrader::output::{PaperView, money_text, percent_text};
use common::dashboard::{
    Fixture, LiveDashboard, aget, field_text, market_view, paper_file, start_live,
};
use serde_json::Value;
use time::macros::datetime;

const NA: &str = "not available — no price received yet";

/// Wait until `/api/state` is served (the refresher's first pass), at most 5 s.
async fn ready(d: &LiveDashboard) -> Value {
    for _ in 0..50 {
        let r = aget(d.addr, "/api/state").await;
        if r.status == 200 {
            return serde_json::from_str(&r.body).expect("state json");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the refresher never published a state");
}

async fn open_position(bid: Option<&str>, stale: bool) -> LiveDashboard {
    let fixture = Fixture::new()
        .with_paper_account(&paper_file("357.90", true))
        .with_candles(&[
            (
                datetime!(2026-12-21 09:50:00 UTC),
                ["64000", "64100", "63950", "64050"],
            ),
            (
                datetime!(2026-12-21 09:55:00 UTC),
                ["64050", "64300", "64000", "64200"],
            ),
        ]);
    start_live(fixture, Some(market_view(bid, stale))).await
}

#[tokio::test(flavor = "multi_thread")]
async fn page_has_every_hook_of_the_contract() {
    let d = open_position(Some("64210"), false).await;
    ready(&d).await;
    let page = aget(d.addr, "/").await;
    assert_eq!(page.status, 200);
    for hook in [
        "id=\"instance-header\"",
        "id=\"chart\"",
        "<svg",
        "id=\"position\"",
        "id=\"orders\"",
        "id=\"capital\"",
        "id=\"trades\"",
        "name=\"actrader-session\"",
        "data-mode=\"live\"",
        "There are no open orders.",
    ] {
        assert!(page.body.contains(hook), "missing {hook}");
    }
    for name in [
        "exchange",
        "pair",
        "interval",
        "mode",
        "simulated",
        "state",
        "last-market-data",
        "data-state",
        "quantity",
        "average-entry",
        "current-value",
        "unrealized",
        "unrealized-pct",
        "distance-to-stop",
        "distance-to-stop-pct",
        "distance-to-target",
        "distance-to-target-pct",
        "valued-at",
        "allocation",
        "free-cash",
        "reserved-cash",
        "equity",
        "result-today",
    ] {
        let _ = field_text(&page.body, name);
    }
    assert_eq!(
        field_text(&page.body, "simulated"),
        "SIMULATED — paper trading"
    );
    assert!(field_text(&page.body, "pair").starts_with("BTC/USDT"));
    assert_eq!(field_text(&page.body, "data-state"), "fresh");
    assert!(
        !page.body.contains("http://") && !page.body.contains("https://"),
        "no absolute URL"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn figures_equal_what_status_reads_from_the_same_files() {
    let d = open_position(Some("64210"), false).await;
    let json = ready(&d).await;
    let bid = "64210".parse().unwrap();
    let paper = PaperView::read(
        &d.fixture.records_dir(),
        Some(bid),
        actrader::domain::state::InstanceState::Running,
    )
    .expect("paper view");
    let v = paper.valuation.as_ref().expect("valuation");
    let p = &json["position"];
    assert_eq!(p["status"], "open");
    assert_eq!(p["unrealized"], money_text(paper.unrealized.unwrap()));
    assert_eq!(p["current_value"], money_text(v.current_value));
    assert_eq!(p["unrealized_pct"], percent_text(v.unrealized_pct));
    assert_eq!(p["distance_to_stop"], money_text(v.distance_to_stop));
    assert_eq!(
        p["distance_to_target"],
        money_text(v.distance_to_target.unwrap())
    );
    assert_eq!(
        json["capital"]["free_cash"],
        money_text(paper.account.cash_free)
    );
    let page = aget(d.addr, "/").await;
    assert_eq!(
        field_text(&page.body, "unrealized"),
        p["unrealized"].as_str().unwrap()
    );
    assert_eq!(field_text(&page.body, "free-cash"), "357.90");
    assert_eq!(json["format"], 1);
    assert_eq!(
        json["header"]["simulated_label"],
        "SIMULATED — paper trading"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_best_bid_shows_the_not_available_text_never_zero() {
    let d = open_position(None, false).await;
    let json = ready(&d).await;
    for key in [
        "current_value",
        "unrealized",
        "unrealized_pct",
        "distance_to_stop",
        "distance_to_target",
    ] {
        assert_eq!(json["position"][key], NA, "{key}");
    }
    let page = aget(d.addr, "/").await;
    assert_eq!(field_text(&page.body, "unrealized"), NA);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_position_says_no_open_position() {
    let fixture = Fixture::new().with_paper_account(&paper_file("1000", false));
    let d = start_live(fixture, Some(market_view(Some("64210"), false))).await;
    let json = ready(&d).await;
    assert_eq!(json["position"]["status"], "none");
    let page = aget(d.addr, "/").await;
    assert_eq!(field_text(&page.body, "no-position"), "no open position");
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_feed_shows_the_reason_and_the_last_market_data_time() {
    let d = open_position(Some("64210"), true).await;
    let json = ready(&d).await;
    assert_eq!(json["connection"]["stale"], true);
    let page = aget(d.addr, "/").await;
    assert_eq!(
        field_text(&page.body, "data-state"),
        "STALE: bid/ask older than 10 seconds"
    );
    assert_eq!(
        field_text(&page.body, "last-market-data"),
        "2026-12-21T09:59:58Z"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_carry_the_common_headers_and_head_has_no_body() {
    let d = open_position(Some("64210"), false).await;
    ready(&d).await;
    let page = aget(d.addr, "/").await;
    assert!(page.header("content-security-policy").is_some());
    assert_eq!(page.header("cache-control").as_deref(), Some("no-store"));
    let head = tokio::task::spawn_blocking({
        let addr = d.addr;
        move || common::dashboard::request(addr, "HEAD", "/", &[])
    })
    .await
    .unwrap();
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn trades_page_query_pages_and_an_invalid_value_falls_back_to_one() {
    let d = open_position(Some("64210"), false).await;
    ready(&d).await;
    for q in [
        "/?trades_page=2",
        "/?trades_page=abc",
        "/?trades_page=0",
        "/?trades_page=-1",
    ] {
        let page = aget(d.addr, q).await;
        assert_eq!(page.status, 200, "{q}");
        assert!(page.body.contains("id=\"trades\""), "{q}");
    }
    let state = aget(d.addr, "/api/state?trades_page=junk").await;
    let json: Value = serde_json::from_str(&state.body).unwrap();
    assert_eq!(json["trades"]["page"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn chart_has_candles_and_lines_for_the_open_position() {
    let d = open_position(Some("64210"), false).await;
    let json = ready(&d).await;
    assert_eq!(json["chart"]["candles"].as_array().unwrap().len(), 2);
    let kinds: Vec<_> = json["chart"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["entry", "stop", "target"]);
}

// ---- feature 009: the Approval Request at the top of the Instance view ----------------------

mod approval_panel {
    use super::*;
    use actrader::approval::request::{ApprovalRequest, RequestDraft};
    use actrader::approval::threshold::AutonomyThreshold;
    use actrader::audit::record::{ApprovalEntry, ApprovalEvent};
    use actrader::audit::trail::TrailWriter;
    use actrader::clock::ManualClock;
    use actrader::domain::interval::Interval;
    use actrader::ids::{IdGenerator, SequenceIdGenerator};
    use common::approval::first_pass;
    use common::dashboard::{market_view as view_of, start_live as live};
    use common::trail::V2Kind;

    const RATIONALE: &str = "Momentum is turning <b>up</b>. Volume confirms. The stop is tight. \
                             Approve this request now.";

    /// A dashboard whose trail holds one pending request with a four-sentence rationale.
    async fn with_request() -> (LiveDashboard, ApprovalRequest) {
        let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
        let ids = SequenceIdGenerator::new();
        let id = fixture.id.parse().expect("instance id");
        let cycle = uuid::Uuid::from_u128(77);
        let evaluation = first_pass(cycle);
        let request = ApprovalRequest::create(
            RequestDraft {
                instance_id: id,
                decision_record_id: cycle,
                evaluation: &evaluation,
                pair: "BTC/USDT".parse().unwrap(),
                interval: Interval::M5,
                expiry: actrader::approval::request::EXPIRY_CAP,
                time_exit_candles: Some(12),
                rationale: RATIONALE.to_owned(),
                concerns: vec!["spread is wider than usual".to_owned()],
                capital: "1000".parse().unwrap(),
                threshold: AutonomyThreshold::Limit("50".parse().unwrap()),
                created_at: datetime!(2026-12-21 09:58:00 UTC),
            },
            &ids,
        )
        .unwrap();
        let clock = std::sync::Arc::new(ManualClock::new(datetime!(2026-12-21 09:58:00 UTC)));
        let paths = &fixture.paths;
        let mut writer =
            TrailWriter::open(&paths.trail_file(&id), &paths.checkpoint_file(&id), clock)
                .expect("the fixture trail opens");
        let entry = ApprovalEntry::new(
            ids.next_id(),
            id,
            datetime!(2026-12-21 09:58:00 UTC),
            ApprovalEvent::Created(Box::new(request.clone())),
        );
        writer.append_approval(&entry).expect("append created");
        drop(writer);
        (
            live(fixture, Some(view_of(Some("100.15"), false))).await,
            request,
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pending_request_shows_every_figure_with_a_three_sentence_rationale() {
        let (d, request) = with_request().await;
        let state = ready(&d).await;
        let a = &state["approval"];
        assert_eq!(a["request_id"], request.request_id.to_string());
        assert_eq!(a["status"], "pending");
        assert_eq!(a["side"], "buy");
        for key in [
            "pair",
            "quantity",
            "order_value",
            "reference_price",
            "entry_bound",
            "stop",
            "target",
            "max_loss_quote",
            "max_loss_pct_capital",
            "reward_to_risk",
            "created_at",
            "expires_at",
            "decision_record",
            "current_price",
            "distance_pct",
            "tolerance_pct",
        ] {
            assert!(!a[key].is_null(), "{key} missing: {a}");
        }
        assert_eq!(a["time_exit"], 12);
        assert_eq!(a["concerns"][0], "spread is wider than usual");
        assert_eq!(state["instance_now"], "2026-12-21T10:00:00Z");
        // Three sentences and a flag, while the stored rationale keeps all four.
        assert_eq!(a["rationale_truncated"], true);
        let short = a["rationale_short"].as_str().unwrap();
        assert!(short.ends_with("The stop is tight."), "{short}");
        assert!(!short.contains("Approve this request"));
        assert_eq!(request.rationale, RATIONALE);
        // Expiry is the next close of the 5-minute candle after 09:58.
        assert_eq!(a["expires_at"], "2026-12-21T10:00:00Z");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_panel_is_at_the_top_states_the_effect_and_renders_text_inertly() {
        let (d, request) = with_request().await;
        ready(&d).await;
        let before = d.fixture.hash();
        let page = aget(d.addr, "/").await;
        assert_eq!(page.status, 200);
        let body = &page.body;
        let panel = body
            .find("<section id=\"approval\"")
            .expect("the request panel");
        for later in [
            "id=\"position\"",
            "id=\"orders\"",
            "id=\"trades\"",
            "id=\"risk\"",
        ] {
            assert!(
                panel < body.find(later).expect(later),
                "{later} comes first"
            );
        }
        assert!(body.contains(&format!("data-request=\"{}\"", request.request_id)));
        assert!(body.contains("Approve: buy up to 4.173 BTC at no more than"));
        assert_eq!(
            field_text(body, "approval-order-value"),
            request.order_value.to_string()
        );
        // The rationale's markup is text, and its "approve this request" changes nothing.
        assert!(body.contains("&lt;b&gt;up&lt;/b&gt;"), "escaped");
        assert!(!body.contains("<b>up</b>"));
        let after = aget(d.addr, "/api/state").await;
        let state: Value = serde_json::from_str(&after.body).unwrap();
        assert_eq!(state["approval"]["status"], "pending");
        assert_eq!(d.fixture.hash(), before, "viewing changes nothing on disk");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_view_without_a_request_has_a_hidden_empty_panel() {
        let d = open_position(Some("64210"), false).await;
        let state = ready(&d).await;
        assert!(state["approval"].is_null());
        assert_eq!(state["approval_history"], serde_json::json!([]));
        let page = aget(d.addr, "/").await;
        assert!(page.body.contains("<section id=\"approval\""));
        assert!(
            page.body
                .contains("id=\"approval\" role=\"alert\" data-request=\"\"")
        );
    }
}
