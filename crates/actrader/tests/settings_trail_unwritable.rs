//! A trail that cannot be written after three attempts refuses the change and changes nothing:
//! 503, the value unchanged, nothing pending (feature 011, user story 1; Constitution II).
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use actrader::control::desk::APPEND_ATTEMPTS;
use common::settings::{SettingsRig, json_of};

#[tokio::test(flavor = "multi_thread")]
async fn three_failed_appends_refuse_the_change_and_leave_nothing_pending() {
    let failing = SettingsRig::start_failing(APPEND_ATTEMPTS).await;
    let response = failing.change("risk_per_trade", "0.5").await;
    assert_eq!(response.status, 503, "{}", response.body);
    let body = json_of(&response);
    assert_eq!(body["outcome"], "refused");
    assert_eq!(body["reason"], "trail_unwritable");
    assert!(body["message"].as_str().unwrap().contains("tried 3 times"));
    assert_eq!(failing.desk.trail.attempts(), APPEND_ATTEMPTS);
    let row = failing.row("risk_per_trade").await;
    assert_eq!(row["value"], "1");
    assert_eq!(row["pending"], serde_json::Value::Null);
    assert!(failing.operator_actions().is_empty());
}
