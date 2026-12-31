//! US2 (013): the exclusion guard (quickstart #13, FR-024 to FR-026, SC-004). A message carrying
//! a planted credential, destination, balance, order identifier or session token is never sent;
//! the notification ends `blocked` and a `content_guard_blocked` Warning names only the field
//! class, never the value. Clean messages (including near misses) go out. Hermetic: manual
//! clock, scripted channel.

mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::sync::Arc;

use actrader::alerts::fold::{NotificationKind, NotificationState};
use actrader::alerts::{AlertType, Severity};
use actrader::notify::DeliveryStatus;
use actrader::notify::delivery_status;
use actrader::notify::guard::{self, FieldClass};
use notify_rig::Rig;

const DESTINATION: &str = "https://hooks.example.test/services/T0000/B0000/XXXXSECRETPART";

// --- the pure guard -----------------------------------------------------------------------------

#[test]
fn the_guard_names_the_class_of_each_forbidden_item() {
    let cases: [(&str, Option<&str>, FieldClass); 8] = [
        (
            "key sk-ant-api03-ABCDEFGH12345678 leaked",
            None,
            FieldClass::Credential,
        ),
        ("api_key=abcdef", None, FieldClass::Credential),
        (
            "Authorization: Bearer abcdefgh12345678",
            None,
            FieldClass::Credential,
        ),
        (
            "sent to https://hooks.example.test/x/y",
            Some("https://hooks.example.test/x/y"),
            FieldClass::Destination,
        ),
        ("session token: 0a1b2c3d", None, FieldClass::SessionToken),
        (
            "Open: http://127.0.0.1:7777/alerts?token=abcdef",
            None,
            FieldClass::SessionToken,
        ),
        ("free balance: 12345.67 USDT", None, FieldClass::Balance),
        ("clientOrderId=abc-123", None, FieldClass::OrderIdentifier),
    ];
    for (text, destination, class) in cases {
        assert_eq!(guard::check(text, destination), Err(class), "{text}");
    }
}

#[test]
fn the_guard_lets_allowed_text_and_near_misses_through() {
    let allowed = [
        "[‼ Action required] A proposed BTC/USDT entry is waiting for your approval.\nInstance: alpha · paper · BTC/USDT\nTime: 2026-12-30 00:00:00 UTC\nProposal: entry on BTC/USDT, waiting for your decision\nOpen: http://127.0.0.1:7777/approval/req-1\n(Approve or reject only in the dashboard.)",
        "[Recovered] Notification channel works again\nOutage lasted: 1 h 02 min",
        "Trading is halted by the balance rule.",
        "The order was rejected; see the dashboard.",
        "Daily loss share is 83 % used (80 % or more).",
    ];
    for text in allowed {
        assert_eq!(guard::check(text, None), Ok(()), "{text}");
    }
    // A configured destination that does not occur in the text changes nothing, and an empty one
    // is ignored.
    assert_eq!(
        guard::check("Open: http://127.0.0.1:7777/alerts", Some(DESTINATION)),
        Ok(())
    );
    assert_eq!(guard::check("anything", Some("")), Ok(()));
}

// --- through the sender -----------------------------------------------------------------------

/// Plant `value` in a halt alert's rule text and let the sender try to send it.
async fn plant(value: &str, destination: Option<&str>) -> (Rig, actrader::alerts::AlertId) {
    let rig = Rig::new();
    rig.use_channel(Arc::new(rig.channel.clone()), destination);
    let alert = rig.raise_halt(value);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    (rig, alert)
}

fn assert_blocked(rig: &Rig, alert: actrader::alerts::AlertId, class: &str, planted: &str) {
    // Not sent, not even attempted.
    assert!(rig.channel.sent().is_empty(), "{:?}", rig.channel.sent());
    assert_eq!(rig.channel.attempts(), 0);
    let own = rig.notifications_of(alert, NotificationKind::Alert);
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].state, NotificationState::Blocked);
    assert!(own[0].attempts.is_empty());
    let state = rig.state();
    assert_eq!(
        delivery_status(&state, &state.alerts[&alert]),
        DeliveryStatus::Blocked
    );

    // One content_guard_blocked Warning, naming the class and nothing of the value.
    let warning = rig.only_alert(AlertType::ContentGuardBlocked);
    assert_eq!(warning.severity, Severity::Warning);
    assert_eq!(warning.description["type"], "content_guard_blocked");
    assert_eq!(warning.description["field_class"], class);
    let raised: Vec<_> = rig
        .account
        .account_entries("alert_raised")
        .into_iter()
        .filter(|e| e["body"]["alert_type"] == "content_guard_blocked")
        .collect();
    assert_eq!(raised.len(), 1);
    let finals: Vec<_> = rig
        .account
        .account_entries("notification_final")
        .into_iter()
        .filter(|e| e["body"]["state"] == "blocked")
        .collect();
    assert_eq!(finals.len(), 1);
    assert_eq!(finals[0]["body"]["reason"], class);
    for entry in raised.iter().chain(&finals) {
        let line = entry.to_string();
        assert!(
            !line.contains(planted),
            "the value is in the record: {line}"
        );
    }
}

#[tokio::test]
async fn a_planted_credential_is_blocked() {
    let secret = "sk-ant-api03-ABCDEFGH12345678";
    let (rig, alert) = plant(secret, None).await;
    assert_blocked(&rig, alert, "credential", secret);
}

#[tokio::test]
async fn the_planted_destination_is_blocked() {
    let (rig, alert) = plant(DESTINATION, Some(DESTINATION)).await;
    assert_blocked(&rig, alert, "destination", DESTINATION);
    let warning = rig.only_alert(AlertType::ContentGuardBlocked);
    assert!(!warning.description.to_string().contains("XXXXSECRETPART"));
}

#[tokio::test]
async fn a_planted_balance_is_blocked() {
    let (rig, alert) = plant("free balance: 98765.43", None).await;
    assert_blocked(&rig, alert, "balance", "98765.43");
}

#[tokio::test]
async fn a_planted_order_identifier_is_blocked() {
    let (rig, alert) = plant("clientOrderId=actr-8841-77", None).await;
    assert_blocked(&rig, alert, "order identifier", "actr-8841-77");
}

#[tokio::test]
async fn a_planted_session_token_is_blocked_whatever_the_kind_of_message() {
    let rig = Rig::new();
    for kind in [
        NotificationKind::Reminder,
        NotificationKind::Combined,
        NotificationKind::Recovery,
    ] {
        rig.queue_raw(
            kind,
            Severity::ActionRequired,
            "[Reminder] Open: http://127.0.0.1:7777/x?token=f00dfeedf00d",
        );
    }
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    assert!(rig.channel.sent().is_empty());
    assert_eq!(rig.channel.attempts(), 0);
    let state = rig.state();
    assert_eq!(
        state
            .notifications
            .values()
            .filter(|n| n.state == NotificationState::Blocked)
            .count(),
        3
    );
    // One defect Warning per blocked notification, each naming the class only.
    let warnings = rig.alerts_of(AlertType::ContentGuardBlocked);
    assert_eq!(warnings.len(), 3);
    assert!(
        warnings
            .iter()
            .all(|w| w.description["field_class"] == "session token")
    );
    assert!(
        !rig.account
            .account_entries("alert_raised")
            .iter()
            .any(|e| e.to_string().contains("f00dfeed"))
    );
}

#[tokio::test]
async fn a_blocked_notification_is_not_retried_and_the_defect_warning_itself_is_sent_once() {
    let secret = "sk-ant-api03-ABCDEFGH12345678";
    let (rig, alert) = plant(secret, None).await;
    let mut sender = rig.sender();

    for _ in 0..4 {
        rig.advance_secs(600);
        sender.tick().await.expect("tick");
    }
    // Still blocked, never attempted, and exactly one defect Warning.
    assert_eq!(
        rig.channel.attempts(),
        1,
        "only the defect warning went out"
    );
    let own = rig.notifications_of(alert, NotificationKind::Alert);
    assert_eq!(own[0].state, NotificationState::Blocked);
    assert_eq!(rig.alerts_of(AlertType::ContentGuardBlocked).len(), 1);

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("withheld"), "{}", sent[0]);
    assert!(sent[0].contains("credential"), "{}", sent[0]);
    assert!(!sent[0].contains(secret));
}

#[tokio::test]
async fn clean_messages_and_near_misses_are_sent() {
    let rig = Rig::new();
    rig.use_channel(Arc::new(rig.channel.clone()), Some(DESTINATION));
    // Words that merely resemble forbidden fields, and a destination that is not in the text.
    rig.raise_halt("balance");
    rig.raise_halt("order");
    rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    assert_eq!(rig.channel.sent().len(), 3, "{:?}", rig.channel.sent());
    assert!(rig.alerts_of(AlertType::ContentGuardBlocked).is_empty());
    assert!(
        rig.state()
            .notifications
            .values()
            .all(|n| n.state != NotificationState::Blocked)
    );
    assert!(rig.channel.sent().iter().all(|t| !t.contains(DESTINATION)));
}
