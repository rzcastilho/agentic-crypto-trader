//! US2 (013): the minimum severity (quickstart #8, FR-016). The default is Warning, so Info is
//! never sent; lowering it is an account Operator Action `notification_setting_changed` and takes
//! effect at the next sender tick. Hermetic: manual clock, scripted channel, alerts seeded into
//! the account log the way the evaluator writes them.

mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use actrader::alerts::fold::NotificationKind;
use actrader::alerts::{AlertType, Severity};
use actrader::notify::{DeliveryStatus, delivery_status, parse_min_severity};
use notify_rig::Rig;

#[test]
fn the_default_minimum_severity_is_warning() {
    let rig = Rig::new();
    assert_eq!(rig.state().settings.min_severity, Severity::Warning);
    assert_eq!(parse_min_severity("info"), Some(Severity::Info));
    assert_eq!(parse_min_severity("warning"), Some(Severity::Warning));
    assert_eq!(
        parse_min_severity("action_required"),
        Some(Severity::ActionRequired)
    );
    assert_eq!(parse_min_severity("loud"), None);
}

#[tokio::test]
async fn by_default_info_is_not_sent_and_warning_and_action_required_are() {
    let rig = Rig::new();
    let info = rig.raise(AlertType::Entry);
    let warning = rig.raise(AlertType::Halt);
    let action = rig.raise(AlertType::ApprovalPending);

    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().any(|t| t.contains("Warning")), "{sent:?}");
    assert!(
        sent.iter().any(|t| t.contains("Action required")),
        "{sent:?}"
    );
    assert!(!sent.iter().any(|t| t.contains("Info")), "{sent:?}");

    let state = rig.state();
    assert!(
        rig.notifications_of(info, NotificationKind::Alert)
            .is_empty()
    );
    assert_eq!(
        delivery_status(&state, &state.alerts[&info]),
        DeliveryStatus::NotApplicable
    );
    assert!(matches!(
        delivery_status(&state, &state.alerts[&warning]),
        DeliveryStatus::Delivered { .. }
    ));
    assert!(matches!(
        delivery_status(&state, &state.alerts[&action]),
        DeliveryStatus::Delivered { .. }
    ));
}

#[tokio::test]
async fn lowering_the_minimum_to_info_sends_info_alerts_and_is_an_operator_action() {
    let rig = Rig::new();
    let first = rig.raise(AlertType::Entry);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    assert!(
        rig.channel.sent().is_empty(),
        "Info is below the default minimum"
    );

    rig.advance_secs(5);
    rig.set_min_severity("info");

    // The setting is an account Operator Action in the account log, carrying both values.
    let actions = rig.account.account_entries("operator_action");
    assert_eq!(actions.len(), 1, "{actions:?}");
    let body = &actions[0]["body"];
    assert_eq!(body["action"], "notification_setting_changed");
    assert_eq!(body["key"], "notify.min_severity");
    assert_eq!(body["previous"], "warning");
    assert_eq!(body["new"], "info");
    assert_eq!(rig.state().settings.min_severity, Severity::Info);

    // The Info alert raised before the change is sent now, and so is a new one.
    let second = rig.raise(AlertType::Exit);
    rig.advance_secs(2);
    sender.tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().all(|t| t.contains("Info")), "{sent:?}");
    for id in [first, second] {
        let state = rig.state();
        assert!(matches!(
            delivery_status(&state, &state.alerts[&id]),
            DeliveryStatus::Delivered { .. }
        ));
    }

    // Nothing is sent twice.
    rig.advance_secs(2);
    sender.tick().await.expect("tick");
    assert_eq!(rig.channel.sent().len(), 2);
}

#[tokio::test]
async fn raising_the_minimum_to_action_required_holds_warnings_back() {
    let rig = Rig::new();
    rig.set_min_severity("action_required");
    let warning = rig.raise(AlertType::Halt);
    let action = rig.raise(AlertType::ApprovalPending);

    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("Action required"), "{sent:?}");
    let state = rig.state();
    assert_eq!(
        delivery_status(&state, &state.alerts[&warning]),
        DeliveryStatus::NotApplicable
    );
    assert!(matches!(
        delivery_status(&state, &state.alerts[&action]),
        DeliveryStatus::Delivered { .. }
    ));
}

#[tokio::test]
async fn an_unrecognised_setting_value_changes_nothing() {
    let rig = Rig::new();
    rig.set_min_severity("loud");
    assert_eq!(rig.state().settings.min_severity, Severity::Warning);

    let info = rig.raise(AlertType::Entry);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    assert!(rig.channel.sent().is_empty());
    assert!(
        rig.notifications_of(info, NotificationKind::Alert)
            .is_empty()
    );
}
