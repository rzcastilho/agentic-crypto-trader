//! A settings write from outside the Operator's own page changes nothing and records nothing
//! (feature 011, user story 3: US3-AS4, FR-031/FR-032). The 007 guard refuses a request without
//! the session secret, with a foreign Origin or with a foreign Host before any settings code runs.
//!
//! Hermetic: loopback only, manual clock.
mod common;

use common::settings::SettingsRig;
use serde_json::json;

/// The legitimate headers with `name` removed.
fn without(rig: &SettingsRig, name: &str) -> Vec<(String, String)> {
    rig.client
        .headers()
        .into_iter()
        .filter(|(n, _)| !n.eq_ignore_ascii_case(name))
        .collect()
}

/// The legitimate headers with `name` set to `value`.
fn with(rig: &SettingsRig, name: &str, value: &str) -> Vec<(String, String)> {
    let mut headers = without(rig, name);
    headers.push((name.to_owned(), value.to_owned()));
    headers
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settings_write_without_the_session_secret_or_from_another_origin_changes_nothing() {
    let rig = SettingsRig::start().await;
    let before_row = rig.row("risk_per_trade").await;
    let before_actions = rig.operator_actions().len();
    let port = rig.addr.port();

    let hostile = [
        ("no session secret", without(&rig, "x-actrader-session")),
        (
            "a wrong session secret",
            with(&rig, "x-actrader-session", &"0".repeat(64)),
        ),
        (
            "a foreign Origin",
            with(&rig, "Origin", "http://evil.example"),
        ),
        ("a null Origin", with(&rig, "Origin", "null")),
        ("no Origin and no Referer", without(&rig, "Origin")),
        ("a foreign Host", with(&rig, "Host", "evil.example")),
        (
            "a look-alike Host",
            with(&rig, "Host", &format!("127.0.0.1.evil.example:{port}")),
        ),
    ];
    for (what, headers) in hostile {
        for path in [
            "/api/settings/risk_per_trade",
            "/api/settings/risk_per_trade/preview",
        ] {
            let body = json!({ "request_id": rig.request_id(), "value": "0.5" });
            let response = rig.client.post_with(path, &body, headers.clone()).await;
            assert!(
                matches!(response.status, 403 | 421),
                "{what} on {path}: {} {}",
                response.status,
                response.body
            );
        }
    }

    assert_eq!(rig.row("risk_per_trade").await, before_row);
    assert_eq!(
        rig.operator_actions().len(),
        before_actions,
        "a refused request is not recorded"
    );
    assert!(before_row["pending"].is_null());
}
