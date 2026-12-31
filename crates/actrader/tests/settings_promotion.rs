//! Promotion at the next candle close (feature 011, user story 1: US1-AS3, AS4, AS8): a Killed
//! Instance promotes on the desk's own timer and appends `settings_promoted`; limits the halt
//! checks read change only at promotion; a stop before promotion leaves the pending value in the
//! last lifecycle snapshot ("never took effect").
//!
//! Hermetic: manual clock, paused tokio time, no network.
mod common;

use std::time::Duration;

use actrader::config::limits::LimitKey;
use actrader::config::settings::{SettingKey, SettingValue};
use actrader::control::request::{Origin, SettingChange, SettingsOutcome};
use actrader::domain::state::InstanceState;
use actrader::ids::IdGenerator as _;
use common::control::DeskRig;
use common::execution::ExecRig;
use common::settings::operator_actions;

const DAILY: SettingKey = SettingKey::Limit(LimitKey::InstanceDailyLoss);

fn change(rig: &DeskRig, key: SettingKey, value: &str) -> SettingChange {
    SettingChange {
        request_id: *rig.rig.harness.ids.next_id().as_uuid(),
        key,
        value: SettingValue::Limit(value.parse().unwrap()),
        origin: Origin::dashboard("0123456789abcdef"),
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_killed_instance_promotes_at_the_next_candle_close_and_appends_one_entry() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    *rig.env.state.lock().unwrap() = InstanceState::Killed;
    let request = change(&rig, DAILY, "2");
    let id = request.request_id;
    let answer = rig.desk.apply_setting(request).await.expect("answer");
    assert!(
        matches!(answer, SettingsOutcome::Pending { .. }),
        "{answer:?}"
    );
    assert_eq!(
        rig.desk
            .settings_in_force()
            .limit(LimitKey::InstanceDailyLoss),
        "3".parse().unwrap(),
        "not in force before the close"
    );

    // The desk's own timer, on the injected clock, promotes at the close: nobody asks it to.
    let mut feed = rig.desk.settings();
    feed.borrow_and_update();
    rig.rig.harness.advance_all(Duration::from_secs(3600)).await;
    tokio::time::timeout(Duration::from_secs(5), feed.changed())
        .await
        .expect("published")
        .expect("open");
    assert_eq!(
        feed.borrow().limit(LimitKey::InstanceDailyLoss),
        "2".parse().unwrap()
    );
    let promoted: Vec<_> = operator_actions(&rig)
        .into_iter()
        .filter(|a| a["action_type"] == "settings_promoted")
        .collect();
    assert_eq!(promoted.len(), 1);
    assert_eq!(
        promoted[0]["settings"]["promoted"]["action_ids"][0],
        id.to_string()
    );
    assert_eq!(promoted[0]["confirmation_given"], false);
    // The state of the Instance is never changed by a settings change.
    assert_eq!(*rig.env.state.lock().unwrap(), InstanceState::Killed);
    assert!(rig.env.transitions.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_lifecycle_snapshot_keeps_a_pending_value_and_its_promotion_time_after_a_stop() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    let answer = rig
        .desk
        .apply_setting(change(&rig, DAILY, "2"))
        .await
        .expect("answer");
    assert!(matches!(answer, SettingsOutcome::Pending { .. }));
    let DeskRig {
        desk, env, task, ..
    } = rig;
    // The Instance stops before the close: the desk ends with its last snapshot unchanged.
    drop(desk);
    let _ = task.await;
    let snapshots = env.snapshots.lock().unwrap();
    let last = snapshots.last().expect("a snapshot after the change");
    assert_eq!(last.pending.len(), 1);
    assert_eq!(last.pending[0].key, "instance_daily_loss");
    assert_eq!(last.pending[0].value, "2%");
    assert!(last.promote_at.is_some());
    let in_force = last
        .in_force
        .iter()
        .find(|r| r.key == "instance_daily_loss")
        .unwrap();
    assert_eq!(in_force.value, "3%", "what was in force stays in force");
}

#[tokio::test(start_paused = true)]
async fn the_published_limits_move_only_when_the_pending_change_is_promoted() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    rig.desk
        .apply_setting(change(&rig, DAILY, "2"))
        .await
        .expect("answer");
    let before = rig.desk.settings_in_force().policy_limits();
    assert_eq!(before.instance_daily_loss, "3".parse().unwrap());
    rig.rig.harness.advance(Duration::from_secs(3600));
    let promotion = rig.desk.promote_due().await.expect("due");
    assert_eq!(promotion.action_ids.len(), 1);
    assert_eq!(
        rig.desk
            .settings_in_force()
            .policy_limits()
            .instance_daily_loss,
        "2".parse().unwrap()
    );
}
