//! US2 (013): reminders for an unacknowledged Action-required alert (quickstart #11, FR-020):
//! one every 15 minutes, never more than one queued per alert, and none once the alert is
//! acknowledged or resolved. Hermetic: manual clock, scripted channel.

mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use actrader::alerts::fold::{NotificationKind, NotificationState};
use actrader::alerts::store::ActionOutcome;
use actrader::alerts::{AlertId, AlertType};
use actrader::notify::channel::SendFailure;
use actrader::notify::sender::Sender;
use notify_rig::{Rig, sent_starting};

async fn after(rig: &Rig, sender: &mut Sender, secs: u64) {
    rig.advance_secs(secs);
    sender.tick().await.expect("tick");
}

fn reminders(rig: &Rig, alert: AlertId) -> Vec<actrader::alerts::fold::Notification> {
    rig.notifications_of(alert, NotificationKind::Reminder)
}

fn acknowledge(rig: &Rig, alert: AlertId) {
    let outcome = rig
        .store
        .acknowledge(&rig.me, &*rig.account.ids, alert)
        .expect("acknowledge");
    assert!(matches!(outcome, ActionOutcome::Done { .. }), "{outcome:?}");
}

#[tokio::test]
async fn a_reminder_follows_every_15_minutes_until_the_alert_is_acknowledged() {
    let rig = Rig::new();
    let alert = rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    assert_eq!(rig.channel.sent().len(), 1);
    assert!(reminders(&rig, alert).is_empty());

    // 14 min 59 s: nothing; 15 min 00 s: the first reminder.
    after(&rig, &mut sender, 14 * 60 + 59).await;
    assert!(
        reminders(&rig, alert).is_empty(),
        "14 min 59 s is too early"
    );
    assert_eq!(rig.channel.sent().len(), 1);
    after(&rig, &mut sender, 1).await;
    assert_eq!(reminders(&rig, alert).len(), 1);
    let sent = sent_starting(&rig.channel, "[Reminder]");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("Action required"));
    assert!(sent[0].contains("/approval/req-1"));

    // Then every 15 minutes: at 30, 45 and 60 minutes after the alert.
    for n in 2..=4 {
        after(&rig, &mut sender, 14 * 60 + 59).await;
        assert_eq!(
            reminders(&rig, alert).len(),
            n - 1,
            "no reminder a second early"
        );
        after(&rig, &mut sender, 1).await;
        assert_eq!(reminders(&rig, alert).len(), n);
    }
    assert_eq!(sent_starting(&rig.channel, "[Reminder]").len(), 4);

    // Acknowledged: no more, however long we wait.
    acknowledge(&rig, alert);
    for _ in 0..4 {
        after(&rig, &mut sender, 900).await;
    }
    assert_eq!(reminders(&rig, alert).len(), 4);
    assert_eq!(sent_starting(&rig.channel, "[Reminder]").len(), 4);
}

#[tokio::test]
async fn a_resolved_alert_stops_its_reminders() {
    let rig = Rig::new();
    let alert = rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    after(&rig, &mut sender, 900).await;
    assert_eq!(reminders(&rig, alert).len(), 1);

    rig.clear(alert);
    for _ in 0..4 {
        after(&rig, &mut sender, 900).await;
    }
    assert_eq!(
        reminders(&rig, alert).len(),
        1,
        "no reminder after the alert resolved"
    );
    assert_eq!(sent_starting(&rig.channel, "[Reminder]").len(), 1);
}

#[tokio::test]
async fn only_action_required_alerts_are_reminded() {
    let rig = Rig::new();
    rig.set_min_severity("info");
    let warning = rig.raise(AlertType::Halt);
    let info = rig.raise(AlertType::Entry);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    for _ in 0..8 {
        after(&rig, &mut sender, 900).await;
    }
    assert!(reminders(&rig, warning).is_empty());
    assert!(reminders(&rig, info).is_empty());
    assert!(sent_starting(&rig.channel, "[Reminder]").is_empty());
}

#[tokio::test]
async fn at_most_one_reminder_per_alert_is_queued_while_the_channel_is_down() {
    let rig = Rig::new();
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
    let alert = rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    // Two hours down, a look every 5 minutes: reminders are due every 15 minutes, but a newer
    // one replaces a still-queued older one.
    for _ in 0..24 {
        after(&rig, &mut sender, 300).await;
        let open = reminders(&rig, alert)
            .into_iter()
            .filter(|r| r.state.is_open())
            .count();
        assert!(open <= 1, "at most one queued reminder, found {open}");
    }
    let all = reminders(&rig, alert);
    assert!(
        all.len() >= 7,
        "a reminder every 15 min over 2 h: {}",
        all.len()
    );
    let replaced = all
        .iter()
        .filter(|r| matches!(&r.state, NotificationState::Withdrawn { reason } if reason.contains("replaced")))
        .count();
    assert_eq!(
        replaced,
        all.len() - 1,
        "every older reminder was replaced by the next"
    );
    assert!(rig.channel.sent().is_empty());
}

#[tokio::test]
async fn a_queued_reminder_is_withdrawn_when_the_alert_is_acknowledged() {
    let rig = Rig::new();
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
    let alert = rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    after(&rig, &mut sender, 900).await;
    let queued = reminders(&rig, alert);
    assert_eq!(queued.len(), 1);
    assert!(queued[0].state.is_open());

    acknowledge(&rig, alert);
    after(&rig, &mut sender, 1).await;
    let after_ack = reminders(&rig, alert);
    assert_eq!(after_ack.len(), 1, "no new reminder");
    assert!(
        matches!(after_ack[0].state, NotificationState::Withdrawn { .. }),
        "{:?}",
        after_ack[0].state
    );

    // The original notification of the alert is unaffected by the acknowledgement.
    let own = rig.notifications_of(alert, NotificationKind::Alert);
    assert_eq!(own.len(), 1);
    assert!(own[0].state.is_open());
}

#[tokio::test]
async fn a_queued_reminder_is_withdrawn_when_the_alert_resolves() {
    let rig = Rig::new();
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
    let alert = rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    after(&rig, &mut sender, 900).await;
    assert!(reminders(&rig, alert)[0].state.is_open());

    rig.clear(alert);
    after(&rig, &mut sender, 1).await;
    let all = reminders(&rig, alert);
    assert_eq!(all.len(), 1);
    assert!(matches!(all[0].state, NotificationState::Withdrawn { .. }));
}
