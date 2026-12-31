//! The settings page (feature 011, user story 1): every setting listed with value, default,
//! bounds, source and explanation; a stopped Instance's page is read-only; history is paged.
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use common::dashboard::{Fixture, paper_file};
use common::settings::{SettingsRig, json_of};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn the_page_lists_ten_limits_the_strategy_and_four_tiers_with_their_facts() {
    let rig = SettingsRig::start().await;
    let page = rig.settings_json().await;
    assert_eq!(page["controls"], true);
    let rows = page["settings"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        20,
        "ten limits, one strategy, four tiers, four prices, the read-only 30-day thresholds"
    );

    let risk = rig.row("risk_per_trade").await;
    assert_eq!(risk["value"], "1");
    assert_eq!(risk["default"], "1");
    assert_eq!(risk["tightest"], "0.1");
    assert_eq!(risk["loosest"], "2");
    assert_eq!(risk["source"]["kind"], "default");
    assert_eq!(risk["pending"], serde_json::Value::Null);
    assert!(!risk["explanation"].as_str().unwrap().is_empty());
    assert!(
        risk["fixed_rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "stops can only be tightened")
    );

    let strategy = rig.row("strategy_profile").await;
    assert_eq!(strategy["value"], "trend_following");
    assert_eq!(strategy["options"].as_array().unwrap().len(), 4);
    let tier = rig.row("tier.news_analyst").await;
    assert_eq!(tier["value"], "standard");
    assert!(page["autonomy_threshold"]["value"].is_string());

    // The same facts are on the server-rendered page.
    let html = rig.get("/settings").await;
    assert_eq!(html.status, 200);
    for text in [
        "risk per trade",
        "Default 1;",
        "tightest 0.1",
        "Source: default",
    ] {
        assert!(html.body.contains(text), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn account_level_and_unknown_keys_are_not_settings_of_the_page() {
    let rig = SettingsRig::start().await;
    for key in [
        "account_daily_loss",
        "account_drawdown",
        "pair_exposure",
        "nonsense",
    ] {
        let response = rig.change(key, "1").await;
        assert_eq!(response.status, 404, "{key}: {}", response.body);
    }
    assert!(rig.operator_actions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_instance_shows_its_settings_read_only_and_refuses_every_change() {
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    fixture.write_record("stopped", Some("2026-12-20T17:00:00Z"));
    let id = fixture.id.parse().expect("instance id");
    let record = actrader::store::read_record(&fixture.paths.record_file(&id)).expect("record");
    let source = actrader::dashboard::source::stored(
        record,
        actrader::dashboard::source::Liveness::NotAlive,
        fixture.records_dir(),
        time::macros::datetime!(2026-12-21 10:00:00 UTC),
    )
    .unwrap_or_else(|e| panic!("stored source: {}", e.render()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let secret =
        actrader::dashboard::guard::SessionSecret::generate(&common::dashboard::FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router(
        source,
        actrader::dashboard::guard::Guard::new(addr.port(), secret),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = common::approval::DashboardClient::new(addr, hex);

    let page = json_of(&client.get("/api/settings").await);
    assert_eq!(page["controls"], false);
    assert_eq!(page["settings"].as_array().unwrap().len(), 20);
    let refused = client
        .post(
            "/api/settings/risk_per_trade",
            &json!({"request_id": "0198f0f0-0000-7000-8000-000000000001", "value": "0.5"}),
        )
        .await;
    assert_eq!(refused.status, 409);
    assert_eq!(json_of(&refused)["error"], "read_only");
}

#[tokio::test(flavor = "multi_thread")]
async fn history_is_paged_at_fifty_newest_first() {
    let rig = SettingsRig::start().await;
    // 52 recorded refusals (out of bounds): each is a history row.
    for n in 0..52 {
        let response = rig
            .change("risk_per_trade", &format!("3.{:02}", n % 100))
            .await;
        assert_eq!(response.status, 422, "{}", response.body);
    }
    let first = rig.settings_json().await["history"].clone();
    assert_eq!(first["pages"], 2);
    assert_eq!(first["entries"].as_array().unwrap().len(), 50);
    let second = json_of(&rig.get("/api/settings?page=2").await)["history"].clone();
    assert_eq!(second["page"], 2);
    assert_eq!(second["entries"].as_array().unwrap().len(), 2);
    // Newest first: the last value sent leads the first page.
    assert_eq!(first["entries"][0]["new"], "3.51%");
}
