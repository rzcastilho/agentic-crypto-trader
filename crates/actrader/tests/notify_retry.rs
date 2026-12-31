//! US2 (013): delivery retries and the channel-failure alert (quickstart #9, SC-002, FR-018,
//! FR-019). A channel that is down never delays the sender's start of a cycle, retries follow
//! 30 s / 1 / 2 / 5 / 10 min (then every 10 min), a notification is `NotDelivered` after 24 h, a
//! channel unreachable for more than 15 minutes raises exactly one Warning, and a working channel
//! clears it and queues exactly one channel-recovery notice. Hermetic: manual clock, scripted
//! channel; `Sender::tick` is called directly.

mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::time::Duration;

use actrader::alerts::fold::{AccountState, AlertState, AttemptOutcome, NotificationState};
use actrader::alerts::fold::{Notification, NotificationKind};
use actrader::alerts::{AlertId, AlertType, Severity};
use actrader::notify::channel::{Accepted, SendFailure};
use actrader::notify::sender::Sender;
use actrader::notify::{DeliveryStatus, delivery_status};
use notify_rig::Rig;
use time::Duration as TimeDuration;

fn own(rig: &Rig, alert: AlertId) -> Notification {
    let mut found = rig.notifications_of(alert, NotificationKind::Alert);
    assert_eq!(found.len(), 1, "one own notification: {found:?}");
    found.remove(0)
}

fn down(rig: &Rig) {
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
}

/// Move the clock by `secs` and let the sender look.
async fn after(rig: &Rig, sender: &mut Sender, secs: u64) {
    rig.advance_secs(secs);
    sender.tick().await.expect("tick");
}

#[tokio::test]
async fn a_first_attempt_starts_at_the_instant_of_the_alert_and_retries_follow_the_schedule() {
    let rig = Rig::new();
    down(&rig);
    let alert = rig.raise(AlertType::Halt);
    let raised = rig.alert(alert).raised_at;
    let mut sender = rig.sender();

    // 0 ms added: the first attempt starts when the alert was raised.
    sender.tick().await.expect("tick");
    let n = own(&rig, alert);
    assert_eq!(n.attempts.len(), 1);
    assert_eq!(n.attempts[0].started_at, raised);
    assert_eq!(n.attempts[0].outcome, Some(AttemptOutcome::CouldNotConnect));
    assert_eq!(n.next_attempt_at, Some(raised + TimeDuration::seconds(30)));

    // Retries at 30 s, 1, 2, 5, 10 min and then every 10 min: nothing one second early, an
    // attempt exactly on time.
    let gaps: [u64; 7] = [30, 60, 120, 300, 600, 600, 600];
    let mut at = raised;
    for (index, gap) in gaps.iter().enumerate() {
        after(&rig, &mut sender, gap - 1).await;
        assert_eq!(
            own(&rig, alert).attempts.len(),
            index + 1,
            "no early attempt before gap {gap}"
        );
        after(&rig, &mut sender, 1).await;
        let n = own(&rig, alert);
        assert_eq!(n.attempts.len(), index + 2, "attempt after gap {gap}");
        at += TimeDuration::seconds(*gap as i64);
        assert_eq!(n.attempts[index + 1].started_at, at);
        assert_eq!(n.state, NotificationState::Queued);
        let next = gaps.get(index + 1).copied().unwrap_or(600);
        assert_eq!(
            n.next_attempt_at,
            Some(at + TimeDuration::seconds(next as i64))
        );
    }
    assert!(rig.channel.sent().iter().all(|t| !t.contains("Warning")));
}

#[tokio::test]
async fn a_retry_that_succeeds_ends_the_retries() {
    let rig = Rig::new();
    rig.channel.script([
        Err(SendFailure::TimedOut),
        Err(SendFailure::Refused { http: 503 }),
        Ok(Accepted),
    ]);
    let alert = rig.raise(AlertType::Halt);
    let mut sender = rig.sender();

    sender.tick().await.expect("tick");
    after(&rig, &mut sender, 30).await;
    after(&rig, &mut sender, 60).await;

    let n = own(&rig, alert);
    let outcomes: Vec<_> = n.attempts.iter().map(|a| a.outcome).collect();
    assert_eq!(
        outcomes,
        [
            Some(AttemptOutcome::TimedOut),
            Some(AttemptOutcome::Refused { http: 503 }),
            Some(AttemptOutcome::Accepted)
        ]
    );
    assert!(matches!(n.state, NotificationState::Delivered { .. }));
    assert_eq!(rig.channel.sent().len(), 1);

    // No further attempts, however long we wait.
    after(&rig, &mut sender, 3600).await;
    assert_eq!(own(&rig, alert).attempts.len(), 3);
    assert_eq!(rig.channel.attempts(), 3);
}

#[tokio::test]
async fn after_24_hours_the_notification_is_not_delivered() {
    let rig = Rig::new();
    down(&rig);
    let alert = rig.raise(AlertType::Halt);
    let created = rig.alert(alert).raised_at;
    let give_up = created + TimeDuration::hours(24);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    // Walk the schedule one attempt at a time.
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard < 400, "the schedule never ended");
        let n = own(&rig, alert);
        let Some(next) = n.next_attempt_at else { break };
        assert_eq!(n.state, NotificationState::Queued);
        let wait = next - rig.now();
        assert!(wait > TimeDuration::ZERO);
        // One second before the attempt nothing happens, and it is still short of 24 h or the
        // give-up decision has not been reached yet.
        let before = own(&rig, alert).attempts.len();
        rig.advance(Duration::from_secs(wait.whole_seconds() as u64 - 1));
        sender.tick().await.expect("tick");
        assert_eq!(own(&rig, alert).attempts.len(), before);
        assert_eq!(own(&rig, alert).state, NotificationState::Queued);
        rig.advance_secs(1);
        sender.tick().await.expect("tick");
    }

    let n = own(&rig, alert);
    assert!(
        matches!(n.state, NotificationState::NotDelivered { .. }),
        "{:?}",
        n.state
    );
    let last = n.attempts.last().unwrap();
    assert!(
        last.started_at >= give_up,
        "the last attempt is the first one at or after 24 h"
    );
    assert!(
        n.attempts[n.attempts.len() - 2].started_at < give_up,
        "every earlier attempt was inside the 24 hours"
    );
    assert!(
        n.attempts
            .iter()
            .all(|a| a.outcome != Some(AttemptOutcome::Accepted))
    );
    let state = rig.state();
    assert!(matches!(
        delivery_status(&state, &state.alerts[&alert]),
        DeliveryStatus::NotDelivered { .. }
    ));

    // It is not attempted again.
    after(&rig, &mut sender, 3600).await;
    assert_eq!(own(&rig, alert).attempts.len(), n.attempts.len());
    assert!(matches!(
        own(&rig, alert).state,
        NotificationState::NotDelivered { .. }
    ));
    assert!(rig.channel.sent().is_empty());
}

fn channel_failures(state: &AccountState) -> Vec<&actrader::alerts::fold::Alert> {
    state
        .alerts_in_order()
        .into_iter()
        .filter(|a| a.key.alert_type == AlertType::ChannelFailure)
        .collect()
}

#[tokio::test]
async fn unreachable_for_14_min_59_s_raises_nothing_and_more_than_15_min_raises_one_warning() {
    let rig = Rig::new();
    down(&rig);
    rig.raise(AlertType::Halt);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick"); // first failed attempt: the channel is unreachable from here

    after(&rig, &mut sender, 14 * 60 + 59).await;
    assert!(
        channel_failures(&rig.state()).is_empty(),
        "14 min 59 s is not enough"
    );

    // Exactly 15 minutes is not "more than 15 minutes".
    after(&rig, &mut sender, 1).await;
    assert!(
        channel_failures(&rig.state()).is_empty(),
        "exactly 15 min is not enough"
    );

    after(&rig, &mut sender, 1).await;
    let state = rig.state();
    let alerts = channel_failures(&state);
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].severity, Severity::Warning);
    assert!(alerts[0].is_active());
    assert_eq!(rig.all_of(NotificationKind::ChannelRecovery).len(), 1);

    // Still down for another hour: still exactly one alert and one pending recovery notice.
    for _ in 0..12 {
        after(&rig, &mut sender, 300).await;
    }
    let state = rig.state();
    assert_eq!(channel_failures(&state).len(), 1);
    assert!(channel_failures(&state)[0].is_active());
    assert_eq!(rig.all_of(NotificationKind::ChannelRecovery).len(), 1);
    assert_eq!(
        rig.account
            .account_entries("alert_raised")
            .iter()
            .filter(|e| e["body"]["alert_type"] == "channel_failure")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_short_outage_raises_no_alert_and_no_recovery_notice() {
    let rig = Rig::new();
    rig.channel.script([
        Err(SendFailure::CouldNotConnect),
        Err(SendFailure::CouldNotConnect),
    ]);
    let alert = rig.raise(AlertType::Halt);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    after(&rig, &mut sender, 30).await;
    after(&rig, &mut sender, 60).await; // third attempt succeeds, 90 s in

    assert!(matches!(
        own(&rig, alert).state,
        NotificationState::Delivered { .. }
    ));
    after(&rig, &mut sender, 3600).await;
    assert!(channel_failures(&rig.state()).is_empty());
    assert!(rig.all_of(NotificationKind::ChannelRecovery).is_empty());
}

#[tokio::test]
async fn a_healthy_channel_never_raises_a_channel_failure() {
    let rig = Rig::new();
    rig.raise(AlertType::Halt);
    let mut sender = rig.sender();
    for _ in 0..6 {
        after(&rig, &mut sender, 600).await;
    }
    assert!(channel_failures(&rig.state()).is_empty());
    assert!(rig.all_of(NotificationKind::ChannelRecovery).is_empty());
}

#[tokio::test]
async fn when_the_channel_works_again_the_alert_clears_and_one_recovery_notice_is_sent() {
    let rig = Rig::new();
    down(&rig);
    let halted = rig.raise(AlertType::Halt);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    // Down for about an hour; the schedule keeps going.
    for _ in 0..12 {
        after(&rig, &mut sender, 300).await;
    }
    let failure = rig.only_alert(AlertType::ChannelFailure);
    assert!(failure.is_active());
    assert!(rig.channel.sent().is_empty());
    let notices = rig.all_of(NotificationKind::ChannelRecovery);
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].body.contains("Notification channel works again"),
        "{}",
        notices[0].body
    );

    // The channel comes back; the next attempt (within 10 minutes) succeeds.
    rig.channel.set_default(Ok(Accepted));
    for _ in 0..3 {
        after(&rig, &mut sender, 300).await;
    }

    let failure = rig.alert(failure.alert_id);
    assert_eq!(failure.state(), AlertState::Resolved);
    assert!(failure.cleared_at.is_some());
    assert!(rig.state().active_alert(&failure.key).is_none());

    // Exactly one channel-recovery notice, delivered, and the withheld alert follows.
    let notices = rig.all_of(NotificationKind::ChannelRecovery);
    assert_eq!(notices.len(), 1, "exactly one recovery notice");
    assert!(matches!(
        notices[0].state,
        NotificationState::Delivered { .. }
    ));
    assert!(matches!(
        own(&rig, halted).state,
        NotificationState::Delivered { .. }
    ));
    let sent = rig.channel.sent();
    assert_eq!(
        sent.iter()
            .filter(|t| t.contains("Notification channel works again"))
            .count(),
        1,
        "{sent:?}"
    );

    // A quiet hour afterwards: no second alert, no second notice.
    for _ in 0..4 {
        after(&rig, &mut sender, 900).await;
    }
    assert_eq!(rig.alerts_of(AlertType::ChannelFailure).len(), 1);
    assert_eq!(rig.all_of(NotificationKind::ChannelRecovery).len(), 1);
}

/// A send that hangs for its whole timeout does not hold up anything else that writes the
/// account log: the sender holds no lock across the attempt (0 ms added to any cycle).
#[tokio::test(start_paused = true)]
async fn a_slow_channel_does_not_hold_up_the_account_log() {
    let rig = Rig::new();
    rig.channel.set_delay(Duration::from_secs(10));
    let slow = rig.raise(AlertType::Halt);
    let mut sender = rig.sender();
    let tick = tokio::spawn(async move {
        sender.tick().await.expect("tick");
        sender
    });
    // Let the sender reach its send.
    for _ in 0..50 {
        tokio::task::yield_now().await;
        if rig.channel.attempts() > 0 {
            break;
        }
        if rig
            .state()
            .notifications
            .values()
            .any(|n| n.state == NotificationState::InFlight)
        {
            break;
        }
    }
    let state = rig.state();
    let in_flight = state
        .notifications
        .values()
        .any(|n| n.alert_id == Some(slow) && n.state == NotificationState::InFlight);
    assert!(
        in_flight,
        "the attempt is in flight while the channel hangs"
    );

    // Meanwhile another writer (an Instance's evaluator) raises an alert at once.
    let before = rig.account.read_account_log().len();
    let other = rig.raise(AlertType::StaleData);
    assert_eq!(rig.account.read_account_log().len(), before + 1);
    assert!(rig.alert(other).is_active());

    let mut sender = tick.await.expect("join");
    assert!(matches!(
        own(&rig, slow).state,
        NotificationState::Delivered { .. }
    ));
    sender.tick().await.expect("tick");
}
