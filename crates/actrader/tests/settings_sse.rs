//! The `settings` server-sent event (feature 011, user story 1): an accepted change emits one
//! with `changed`; a promotion one with `promoted` and `in_force_from`; refused and malformed
//! changes emit none.
//!
//! Hermetic: manual clock, paused tokio time, no network.
mod common;

use std::time::Duration;

use actrader::config::limits::LimitKey;
use actrader::config::settings::{SettingKey, SettingValue};
use actrader::control::request::{Origin, SettingChange};
use actrader::ids::IdGenerator as _;
use common::control::DeskRig;
use common::execution::ExecRig;

fn change(rig: &DeskRig, value: &str) -> SettingChange {
    SettingChange {
        request_id: *rig.rig.harness.ids.next_id().as_uuid(),
        key: SettingKey::Limit(LimitKey::RiskPerTrade),
        value: SettingValue::Limit(value.parse().unwrap()),
        origin: Origin::CommandLine,
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn an_accepted_change_and_its_promotion_each_emit_one_settings_event() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    let mut events = rig.desk.settings_events();
    rig.desk
        .apply_setting(change(&rig, "0.5"))
        .await
        .expect("answer");
    let changed = events.try_recv().expect("an event for the change");
    assert_eq!(changed.changed, ["risk_per_trade"]);
    assert!(!changed.promoted);
    assert!(changed.in_force_from.is_none());

    rig.rig.harness.advance(Duration::from_secs(3600));
    rig.desk.promote_due().await.expect("due");
    let promoted = events.try_recv().expect("an event for the promotion");
    assert!(promoted.promoted);
    assert_eq!(promoted.changed, ["risk_per_trade"]);
    assert!(promoted.in_force_from.is_some());
    assert!(events.try_recv().is_err(), "nothing else was sent");
}

#[tokio::test(start_paused = true)]
async fn a_refused_change_emits_nothing() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    let mut events = rig.desk.settings_events();
    // Beyond the loosest bound, and a loosening without a confirmation: both refused.
    rig.desk
        .apply_setting(change(&rig, "3"))
        .await
        .expect("answer");
    rig.desk
        .apply_setting(change(&rig, "2"))
        .await
        .expect("answer");
    // The refusal that was recorded changes nothing on the page: no event.
    assert!(events.try_recv().is_err());
}
