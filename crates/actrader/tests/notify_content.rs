//! US2 (013): what a notification says (quickstart #14, FR-025, FR-027) and that nothing is read
//! back from the channel. Hermetic: manual clock, scripted channel, no network.

mod common;
#[path = "common/notify_wire_rig.rs"]
mod rig;

use actrader::alerts::AlertType;
use actrader::alerts::describe::DescriptionFields;
use actrader::alerts::fold::{NotificationKind, NotificationState};
use actrader::alerts::thresholds::MESSAGE_MAX_CHARS;
use actrader::notify::compose::Composer;
use rig::{BASE, Rig};
use serde_json::json;

#[tokio::test]
async fn the_approval_message_has_the_proposal_and_a_tokenless_link_and_no_action_path() {
    let rig = Rig::new();
    rig.raise_approval("req-1", "BTC/USDT");
    rig.sender().tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let text = &sent[0];
    assert!(text.starts_with("[‼ Action required] "), "{text}");
    assert!(
        text.contains("A proposed BTC/USDT entry is waiting for your approval."),
        "{text}"
    );
    assert!(
        text.contains("Instance: alpha · paper · BTC/USDT"),
        "{text}"
    );
    assert!(text.contains("Time: 2026-12-30 00:00:00 UTC"), "{text}");
    assert!(
        text.contains("Proposal: entry on BTC/USDT, waiting for your decision"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l == format!("Open: {BASE}/approval/req-1")),
        "{text}"
    );
    assert!(
        text.ends_with("(Approve or reject only in the dashboard.)"),
        "{text}"
    );

    // No token and no action path: the only URL is the plain approval page.
    let lower = text.to_lowercase();
    for forbidden in [
        "token", "session", "?", "&", "/approve", "/reject", "/api/", "secret",
    ] {
        assert!(!lower.contains(forbidden), "{forbidden:?} in {text}");
    }
    assert_eq!(text.matches("http").count(), 1, "{text}");
    assert!(text.chars().count() <= MESSAGE_MAX_CHARS);
}

#[tokio::test]
async fn only_an_approval_carries_a_proposal_line_and_the_dashboard_note() {
    let rig = Rig::new();
    rig.raise_halt("daily_loss");
    rig.sender().tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let text = &sent[0];
    assert!(text.starts_with("[⚠ Warning] Trading is halted by the daily_loss rule."));
    assert!(text.contains("Instance: alpha · paper · BTC/USDT"));
    assert!(!text.contains("Proposal:"), "{text}");
    assert!(!text.contains("Approve or reject"), "{text}");
    assert!(text.contains(&format!("Open: {BASE}/")), "{text}");
}

#[tokio::test]
async fn an_alert_without_an_instance_label_has_no_instance_line() {
    let rig = Rig::new();
    rig.raise(
        AlertType::SpendCap,
        "daily_cap",
        DescriptionFields::SpendCap {
            phase: actrader::alerts::describe::SpendPhase::Near,
        },
        "/costs",
        None,
    );
    rig.sender().tick().await.expect("tick");
    let text = rig.channel.sent().remove(0);
    assert!(!text.contains("Instance:"), "{text}");
    assert!(text.contains("AI spend is near the daily cap."), "{text}");
    assert!(text.contains(&format!("Open: {BASE}/costs")), "{text}");
}

#[tokio::test]
async fn a_reminder_and_a_recovery_have_their_own_forms_and_still_no_token() {
    let rig = Rig::new();
    let id = rig.raise_approval("req-2", "ETH/USDT");
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    // 15 minutes later the unacknowledged alert is reminded.
    rig.secs(15 * 60);
    sender.tick().await.expect("tick");
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[1].starts_with("[Reminder] [‼ Action required] "),
        "{}",
        sent[1]
    );
    assert!(
        sent[1].contains("Time: 2026-12-30 00:15:00 UTC"),
        "{}",
        sent[1]
    );
    assert!(sent[1].ends_with("(Approve or reject only in the dashboard.)"));

    // The condition clears 4 minutes after the reminder: a recovery notice follows.
    rig.secs(4 * 60);
    rig.clear(id);
    sender.tick().await.expect("tick");
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 3, "{sent:?}");
    let recovery = &sent[2];
    assert!(
        recovery.starts_with("[Recovered] [‼ Action required] "),
        "{recovery}"
    );
    assert!(
        recovery.contains("Cleared after 19 min (at 2026-12-30 00:19:00 UTC)"),
        "{recovery}"
    );
    assert!(
        recovery.contains(&format!("Open: {BASE}/approval/req-2")),
        "{recovery}"
    );
    assert!(!recovery.contains("Approve or reject"), "{recovery}");
    assert!(!recovery.to_lowercase().contains("token"));
    assert_eq!(rig.notifications_of(NotificationKind::Recovery).len(), 1);
}

#[tokio::test]
async fn a_message_over_the_limit_is_cut_and_ends_with_the_dashboard_link() {
    let rig = Rig::new();
    let long = rig.raise(
        AlertType::Halt,
        "long",
        DescriptionFields::Halt {
            rule: "y".repeat(MESSAGE_MAX_CHARS + 500),
        },
        "/alerts/long",
        None,
    );
    rig.sender().tick().await.expect("tick");
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1);
    let text = &sent[0];
    assert_eq!(text.chars().count(), MESSAGE_MAX_CHARS, "cut to the limit");
    assert!(
        text.ends_with(&format!("… see dashboard: {BASE}/alerts/long")),
        "{}",
        &text[text.len().saturating_sub(80)..]
    );
    // The stored body is the cut one.
    let stored = rig.notifications_of(NotificationKind::Alert).remove(0);
    assert_eq!(stored.alert_id, Some(long));
    assert_eq!(&stored.body, text);
}

#[test]
fn a_message_at_the_limit_is_kept_and_one_character_more_is_cut() {
    let composer = Composer::new(BASE);
    let make = |rule_len: usize| {
        let rig = Rig::new();
        let id = rig.raise(
            AlertType::Halt,
            "r",
            DescriptionFields::Halt {
                rule: "z".repeat(rule_len),
            },
            "/a",
            None,
        );
        let state = rig.state();
        let alert = &state.alerts[&id];
        composer.alert(alert, false, alert.raised_at)
    };
    let base = make(1).chars().count() - 1;
    let exact = make(MESSAGE_MAX_CHARS - base);
    assert_eq!(exact.chars().count(), MESSAGE_MAX_CHARS);
    assert!(!exact.contains("… see dashboard:"));
    let over = make(MESSAGE_MAX_CHARS - base + 1);
    assert_eq!(over.chars().count(), MESSAGE_MAX_CHARS);
    assert!(
        over.ends_with(&format!("… see dashboard: {BASE}/a")),
        "{over}"
    );
}

#[test]
fn the_test_and_combined_and_channel_recovery_messages_carry_no_instance_data() {
    let composer = Composer::new(format!("{BASE}/"));
    let at = time::macros::datetime!(2026-12-30 10:00:05 UTC);
    let test = composer.test(at);
    assert_eq!(
        test,
        "[TEST] actrader test notification\nTime: 2026-12-30 10:00:05 UTC"
    );

    let combined = composer.combined(&["[⚠ Warning] one".to_owned(), "[ⓘ Info] two".to_owned()]);
    assert!(combined.starts_with("[Combined] 2 more alerts:"));
    assert!(combined.contains("\n- [⚠ Warning] one\n- [ⓘ Info] two\n"));
    // A trailing slash on the base does not double up.
    assert!(
        combined.ends_with(&format!("Open: {BASE}/alerts")),
        "{combined}"
    );

    let recovery = composer.channel_recovery(at, time::Duration::minutes(75), 3, 1, 2);
    assert!(recovery.starts_with("[Recovered] Notification channel works again"));
    assert!(recovery.contains("Outage started: 2026-12-30 10:00:05 UTC"));
    assert!(recovery.contains("Outage lasted: 1 h 15 min"));
    assert!(recovery.contains("Delayed: 3 · Withdrawn: 1 · Not delivered: 2"));
    for text in [&test, &combined, &recovery] {
        assert!(!text.contains("Instance:"), "{text}");
    }
}

#[tokio::test]
async fn nothing_is_read_back_from_the_channel_or_acted_on() {
    let rig = Rig::new();
    let alert = rig.raise_approval("req-3", "BTC/USDT");
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    rig.secs(5);
    sender.tick().await.expect("tick");

    // The attempt outcome holds only what was agreed: no text from the destination.
    let outcomes = rig.account.account_entries("notification_attempt_outcome");
    assert_eq!(outcomes.len(), 1);
    let body = outcomes[0]["body"].as_object().unwrap();
    let mut keys: Vec<_> = body.keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "attempt_no",
            "next_attempt_at",
            "notification_id",
            "outcome"
        ]
    );
    assert_eq!(body["outcome"], json!("accepted"));

    // No Operator Action, no decision: the approval alert is untouched by being notified.
    assert!(rig.account.account_entries("operator_action").is_empty());
    let state = rig.state();
    assert!(state.alerts[&alert].is_active());
    assert!(state.alerts[&alert].acknowledged_at.is_none());
    let queued = rig.notifications_of(NotificationKind::Alert);
    assert_eq!(queued.len(), 1);
    assert!(matches!(
        queued[0].state,
        NotificationState::Delivered { .. }
    ));
    assert_eq!(rig.channel.attempts(), 1);
}
