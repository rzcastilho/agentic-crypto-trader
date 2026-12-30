//! A repeated request id answers once and records once; changing back to the value in force
//! cancels a pending change and is recorded; an unwritable trail changes nothing (feature 011,
//! user story 1; Constitution II).
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use common::settings::{SettingsRig, json_of};

#[tokio::test(flavor = "multi_thread")]
async fn the_same_request_id_twice_gives_the_same_answer_and_one_trail_entry() {
    let rig = SettingsRig::start().await;
    let id = rig.request_id();
    let first = rig.change_with("risk_per_trade", "0.5", &id).await;
    let again = rig.change_with("risk_per_trade", "0.5", &id).await;
    assert_eq!(first.status, 200);
    assert_eq!(json_of(&first), json_of(&again));
    assert_eq!(rig.operator_actions().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_back_to_the_value_in_force_cancels_the_pending_change_and_is_recorded() {
    let rig = SettingsRig::start().await;
    assert_eq!(
        json_of(&rig.change("risk_per_trade", "0.5").await)["outcome"],
        "pending"
    );
    let back = rig.change("risk_per_trade", "1").await;
    assert_eq!(json_of(&back)["outcome"], "cancelled_pending");
    assert_eq!(
        rig.row("risk_per_trade").await["pending"],
        serde_json::Value::Null
    );
    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[1]["outcome"], "cancelled_pending");
    // With nothing pending, the same value again is a recorded no-change.
    assert_eq!(
        json_of(&rig.change("risk_per_trade", "1").await)["outcome"],
        "no_change"
    );
    assert_eq!(rig.operator_actions().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loosening_without_a_confirmation_is_refused_and_not_recorded() {
    let rig = SettingsRig::start().await;
    let response = rig.change("risk_per_trade", "2").await;
    assert_eq!(response.status, 409, "{}", response.body);
    let body = json_of(&response);
    assert_eq!(body["outcome"], "refused");
    assert_eq!(body["reason"], "confirmation_required");
    assert!(rig.operator_actions().is_empty());
    assert_eq!(rig.row("risk_per_trade").await["value"], "1");
}
