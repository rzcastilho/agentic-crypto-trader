//! A loosening states its cost in the quote currency and needs the confirmation the preview
//! issued; a dismissed one records nothing (feature 011, user story 2: US2-AS1–AS7).
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use common::settings::{SettingsRig, json_of};
use serde_json::{Value, json};

async fn preview(rig: &SettingsRig, key: &str, value: &str, request_id: &str) -> Value {
    let body = json!({ "request_id": request_id, "value": value });
    let response = rig
        .post(&format!("/api/settings/{key}/preview"), &body)
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    json_of(&response)
}

async fn apply(
    rig: &SettingsRig,
    key: &str,
    value: &str,
    request_id: &str,
    token: Option<&str>,
) -> common::Response {
    let body = json!({ "request_id": request_id, "value": value, "confirm_token": token });
    rig.post(&format!("/api/settings/{key}"), &body).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_of_a_loosening_states_the_cost_in_the_quote_currency() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let body = preview(&rig, "instance_daily_loss", "5", &id).await;
    assert_eq!(body["kind"], "loosen");
    let text = body["confirmation"]["text"].as_str().unwrap();
    assert!(text.contains("25 USDT"), "{text}");
    assert!(text.contains("15 USDT"), "{text}");
    assert!(body["confirmation"]["token"].as_str().is_some());
    assert!(body["confirmation"]["expires_at"].as_str().is_some());
    assert!(
        body["confirmation"]["figures_used"]
            .to_string()
            .contains("500 USDT")
    );
    assert!(
        rig.operator_actions().is_empty(),
        "a preview records nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loosening_without_a_token_is_refused_and_not_recorded() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let response = apply(&rig, "instance_daily_loss", "5", &id, None).await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(json_of(&response)["reason"], "confirmation_required");
    assert!(rig.operator_actions().is_empty());
    assert!(rig.row("instance_daily_loss").await["pending"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dismissed_confirmation_leaves_nothing_pending_and_nothing_recorded() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let _shown = preview(&rig, "instance_daily_loss", "5", &id).await;
    // The Operator closes the dialog: nothing is sent.
    assert!(rig.operator_actions().is_empty());
    let row = rig.row("instance_daily_loss").await;
    assert!(row["pending"].is_null());
    assert_eq!(row["value"], "3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_loosening_is_pending_and_records_the_exact_text() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let shown = preview(&rig, "instance_daily_loss", "5", &id).await;
    let token = shown["confirmation"]["token"].as_str().unwrap();
    let text = shown["confirmation"]["text"].as_str().unwrap();

    let response = apply(&rig, "instance_daily_loss", "5", &id, Some(token)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let body = json_of(&response);
    assert_eq!(body["outcome"], "pending");
    assert_eq!(body["kind"], "loosen");

    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["confirmation_text"], text);
    assert_eq!(actions[0]["confirmation_given"], true);
    assert_eq!(actions[0]["settings"]["kind"], "loosen");
    assert!(
        actions[0]["settings"]["figures_used"]
            .to_string()
            .contains("500 USDT")
    );
    assert_eq!(
        rig.row("instance_daily_loss").await["pending"]["value"],
        "5"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_single_use() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let shown = preview(&rig, "instance_daily_loss", "5", &id).await;
    let token = shown["confirmation"]["token"].as_str().unwrap().to_owned();
    // A value other than the one shown spends the token and is refused.
    let other = apply(&rig, "instance_daily_loss", "4", &id, Some(&token)).await;
    assert_eq!(other.status, 409, "{}", other.body);
    let again = apply(&rig, "instance_daily_loss", "5", &id, Some(&token)).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(rig.operator_actions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tightening_needs_no_confirmation_and_warns_when_already_beyond() {
    let rig = SettingsRig::start().await;
    *rig.desk.env.loss_today.lock().unwrap() = "14".parse().unwrap();
    let id = rig.request_id();
    let body = preview(&rig, "instance_daily_loss", "2", &id).await;
    assert_eq!(body["kind"], "tighten");
    assert!(body["confirmation"].is_null());
    let warning = body["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains("14 USDT") && warning.contains("10 USDT"),
        "{warning}"
    );

    let response = apply(&rig, "instance_daily_loss", "2", &id, None).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(json_of(&response)["outcome"], "pending");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_loosening_is_judged_against_the_value_in_force_not_the_pending_one() {
    let rig = SettingsRig::start().await;
    let first = rig.request_id();
    let shown = preview(&rig, "instance_daily_loss", "4", &first).await;
    let token = shown["confirmation"]["token"].as_str().unwrap();
    let response = apply(&rig, "instance_daily_loss", "4", &first, Some(token)).await;
    assert_eq!(response.status, 200, "{}", response.body);

    // 4 is pending, 3 is in force: moving to 5 is a loosening of the value in force and shows
    // the cost against 3 % (15 USDT), not against the pending 4 %.
    let second = rig.request_id();
    let again = preview(&rig, "instance_daily_loss", "5", &second).await;
    assert_eq!(again["kind"], "loosen");
    let text = again["confirmation"]["text"].as_str().unwrap();
    assert!(
        text.contains("25 USDT") && text.contains("15 USDT"),
        "{text}"
    );

    // Back to the value in force: no confirmation, the pending change is cancelled.
    let third = rig.request_id();
    let back = preview(&rig, "instance_daily_loss", "3", &third).await;
    assert_eq!(back["kind"], "cancels_pending");
    assert!(back["confirmation"].is_null());
}
