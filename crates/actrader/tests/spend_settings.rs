//! US1 (012): a price change is recorded as an `AiPriceChange` Operator Action before it applies,
//! applies from the next cycle, and the price rows say prices are in the quote asset (QS4).
//! Hermetic.

mod common;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::config::ai::PriceKind;
use actrader::config::settings::{SettingKey, SettingValue};
use actrader::control::request::{Origin, SettingChange, SettingsOutcome};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::usage::PriceTable;
use actrader::gateway::{ContentParts, Gateway, GatewayConfig, PriorKind};
use common::settings::SettingsRig;
use common::spend::{clock_at, price_table};
use rust_decimal::Decimal;
use serde_json::json;
use std::sync::Arc;
use time::macros::datetime;

const STD_IN: SettingKey = SettingKey::Price(ModelTier::Standard, PriceKind::InputPerMtok);

fn change(rig: &SettingsRig, value: SettingValue) -> SettingChange {
    SettingChange {
        request_id: rig.request_id().parse().unwrap(),
        key: STD_IN,
        value,
        origin: Origin::CommandLine,
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    }
}

fn price(text: &str) -> SettingValue {
    SettingValue::Price(Some(text.parse::<Decimal>().unwrap()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_price_change_is_recorded_with_previous_and_new_before_it_applies() {
    let rig = SettingsRig::start().await;
    let outcome = rig
        .desk
        .desk
        .apply_setting(change(&rig, price("2")))
        .await
        .expect("the desk answers");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action_type"], "ai_price_change");
    assert_eq!(actions[0]["ai_spend"]["type"], "ai_price");
    assert_eq!(actions[0]["ai_spend"]["tier"], "standard");
    assert_eq!(actions[0]["ai_spend"]["previous"], "unknown");
    assert_eq!(actions[0]["ai_spend"]["new"], "2");
    assert!(actions[0]["settings"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_out_of_bounds_price_is_refused_and_changes_nothing() {
    let rig = SettingsRig::start().await;
    let outcome = rig
        .desk
        .desk
        .apply_setting(change(&rig, SettingValue::Price(Some(Decimal::from(-1)))))
        .await
        .expect("the desk answers");
    assert!(
        matches!(outcome, SettingsOutcome::Refused { .. }),
        "{outcome:?}"
    );
    let row = rig.row("price.standard.input").await;
    assert_eq!(row["value"], "unknown");
    assert_eq!(row["pending"], serde_json::Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_price_rows_carry_the_quote_asset_note() {
    let rig = SettingsRig::start().await;
    let settings = rig.settings_json().await;
    let rows = settings["settings"].as_array().unwrap();
    let note = "prices in quote asset; convert if your provider bills in another currency";
    let with_note: Vec<&str> = rows
        .iter()
        .filter(|r| r["currency_note"] == note)
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        with_note,
        [
            "price.standard.input",
            "price.standard.output",
            "price.advanced.input",
            "price.advanced.output"
        ]
    );
    assert!(
        rows.iter()
            .filter(|r| !r["key"].as_str().unwrap().starts_with("price."))
            .all(|r| r.get("currency_note").is_none())
    );
}

#[tokio::test]
async fn a_price_changed_mid_run_applies_from_the_next_cycle_and_old_records_stay() {
    let fake = Arc::new(ScriptedProvider::new());
    let clock = clock_at(datetime!(2026-12-20 16:05:00 UTC));
    let config = GatewayConfig {
        prices: price_table(),
        ..GatewayConfig::default()
    };
    let gateway = Gateway::new(fake.clone(), clock, config);
    let deadline = datetime!(2026-12-20 17:00:00 UTC);
    let ask = || async {
        fake.push(
            AgentRole::MarketAnalyst,
            Step::respond_with_units(json!({}), 1_000_000, 0),
        );
        let content = ContentParts::new("x").with(PriorKind::Snapshot, json!({}));
        gateway
            .invoke_as(
                AgentRole::MarketAnalyst,
                ModelTier::Standard,
                1,
                deadline,
                "{}",
                content,
            )
            .await
            .usage
    };
    let before = ask().await;
    assert_eq!(before[0].cost, "1");
    let mut next: PriceTable = price_table();
    next.standard.input_per_mtok = Some(Decimal::from(3));
    gateway.set_prices(next);
    let after = ask().await;
    assert_eq!(after[0].cost, "3");
    assert_eq!(before[0].cost, "1", "the earlier record is unchanged");
}
