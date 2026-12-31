//! A confirmation worked out against one value in force is refused when another is in force by
//! the time it is confirmed, and one that waited too long is refused (feature 011, user story 2:
//! FR-017).
//!
//! Hermetic: manual clock, paused tokio time, loopback only, no network.
mod common;

use std::time::Duration;

use actrader::clock::Clock;
use actrader::config::limits::LimitKey;
use actrader::domain::interval::Interval;
use common::settings::{SettingsRig, json_of};
use serde_json::json;

async fn shown_token(rig: &SettingsRig, key: &str, value: &str, request_id: &str) -> String {
    let body = json!({ "request_id": request_id, "value": value });
    let response = rig
        .post(&format!("/api/settings/{key}/preview"), &body)
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    json_of(&response)["confirmation"]["token"]
        .as_str()
        .expect("a loosening has a token")
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmation_is_stale_when_another_value_came_into_force_meanwhile() {
    let rig = SettingsRig::start().await;
    // Start one minute before a candle close, so the close comes within the token's validity.
    let clock = &rig.desk.rig.harness.clock;
    let close = Interval::H1.next_close_after(clock.now());
    clock.advance(
        Duration::try_from(close - clock.now() - time::Duration::minutes(1)).unwrap_or_default(),
    );
    // Screen A shows the cost of 3 % → 5 %.
    let on_a = rig.request_id();
    let token = shown_token(&rig, "instance_daily_loss", "5", &on_a).await;

    // Screen B tightens to 2 %, and the change comes into force at the next candle close.
    let response = rig.change("instance_daily_loss", "2").await;
    assert_eq!(response.status, 200, "{}", response.body);
    clock.advance(Duration::from_secs(60));
    rig.desk.desk.promote_due().await.expect("promoted");
    assert_eq!(
        rig.desk
            .desk
            .settings_in_force()
            .limit(LimitKey::InstanceDailyLoss),
        "2".parse().unwrap()
    );
    let recorded_before = rig.operator_actions().len();

    // Screen A confirms what it was shown.
    let body = json!({ "request_id": on_a, "value": "5", "confirm_token": token });
    let response = rig.post("/api/settings/instance_daily_loss", &body).await;
    assert_eq!(response.status, 409, "{}", response.body);
    let answer = json_of(&response);
    assert_eq!(answer["reason"], "stale");
    assert_eq!(answer["in_force_now"], "2");

    let actions = rig.operator_actions();
    assert_eq!(
        actions.len(),
        recorded_before + 1,
        "the refusal is recorded"
    );
    let last = actions.last().unwrap();
    assert_eq!(last["outcome"], "refused");
    assert_eq!(last["refusal"]["rule_id"], "setting-stale");
    assert!(rig.row("instance_daily_loss").await["pending"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_older_than_five_minutes_is_refused_and_nothing_is_recorded() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let token = shown_token(&rig, "instance_daily_loss", "5", &id).await;
    rig.desk
        .rig
        .harness
        .clock
        .advance(Duration::from_secs(5 * 60 + 1));

    let body = json!({ "request_id": id, "value": "5", "confirm_token": token });
    let response = rig.post("/api/settings/instance_daily_loss", &body).await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(json_of(&response)["reason"], "confirmation_required");
    assert!(
        json_of(&response)["message"]
            .as_str()
            .unwrap()
            .contains("expired")
    );
    assert!(rig.operator_actions().is_empty());
    assert!(rig.row("instance_daily_loss").await["pending"].is_null());
}
