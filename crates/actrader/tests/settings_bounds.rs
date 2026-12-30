//! Bounds, malformed values and inconsistent values through the settings route (feature 011,
//! user story 1: US1-AS2, AS5-AS7). Expected bounds are literals transcribed from spec.md FR-005.
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use common::settings::{SettingsRig, json_of};

/// (key, a value one step beyond the loosest bound, from spec.md FR-005). The loosest bound
/// itself is not accepted without a confirmation (user story 2); the `limits.rs` unit tests
/// cover both sides of every bound. Approval expiry is bounded by the desk's 1 h interval here.
const BEYOND: [(&str, &str); 10] = [
    ("risk_per_trade", "2.01"),
    ("position_value_cap", "100.01"),
    ("min_reward_to_risk", "0.99"),
    ("liquidity_fraction", "5.01"),
    ("entries_per_day", "13"),
    ("instance_daily_loss", "5.01"),
    ("instance_drawdown", "15.01"),
    ("spread_limit", "1.01"),
    ("placement_window", "121"),
    ("approval_expiry", "61"),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_value_beyond_a_bound_is_refused_recorded_and_changes_nothing() {
    let rig = SettingsRig::start().await;
    let mut recorded = 0;
    for (key, beyond) in BEYOND {
        let before = rig.row(key).await;
        let response = rig.change(key, beyond).await;
        let body = json_of(&response);
        // Whichever side the value is on, it is refused for its bound, not accepted.
        assert_eq!(response.status, 422, "{key} {beyond}: {}", response.body);
        assert_eq!(body["outcome"], "refused", "{key}");
        assert!(body["reason"] == "out_of_bounds" || body["reason"] == "inconsistent");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was changed")
        );
        recorded += 1;
        assert_eq!(rig.row(key).await["value"], before["value"], "{key}");
        assert_eq!(
            rig.row(key).await["pending"],
            serde_json::Value::Null,
            "{key}"
        );
    }
    assert_eq!(rig.operator_actions().len(), recorded);
    assert!(
        rig.operator_actions()
            .iter()
            .all(|a| a["outcome"] == "refused" && a["settings"]["kind"] == "refused")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refusal_names_the_bound_and_what_stays() {
    let rig = SettingsRig::start().await;
    let response = rig.change("risk_per_trade", "3").await;
    assert_eq!(response.status, 422);
    let body = json_of(&response);
    assert_eq!(body["reason"], "out_of_bounds");
    assert_eq!(body["bound"], "2");
    assert_eq!(
        body["message"],
        "Risk per trade cannot be 3%. The loosest allowed is 2%. Nothing was changed; the limit stays at 1%. Enter a value between 0.1% and 2%."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_value_is_a_form_error_and_nothing_is_recorded() {
    let rig = SettingsRig::start().await;
    for bad in ["", "abc", "-1", "0.123", "1e2", "1%"] {
        let response = rig.change("risk_per_trade", bad).await;
        assert_eq!(response.status, 422, "{bad:?}: {}", response.body);
        let body = json_of(&response);
        assert_eq!(body["error"], "malformed", "{bad:?}");
        assert!(body["accepted"].as_str().unwrap().contains("a number from"));
    }
    assert!(rig.operator_actions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tightening_inside_the_bounds_is_recorded_and_pending() {
    let rig = SettingsRig::start().await;
    for (key, value) in [
        ("risk_per_trade", "0.1"),
        ("position_value_cap", "10"),
        ("instance_daily_loss", "1"),
        ("placement_window", "60"),
    ] {
        let response = rig.change(key, value).await;
        let body = json_of(&response);
        let expected = if key == "placement_window" {
            "no_change"
        } else {
            "pending"
        };
        assert_eq!(response.status, 200, "{key}: {}", response.body);
        assert_eq!(body["outcome"], expected, "{key}");
    }
}
