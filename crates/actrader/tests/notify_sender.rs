//! US2 (013): the single sender (quickstart #19-#20, FR-037-FR-039, SC-012). Two Senders over one
//! data directory stand in for two Instances: only one holds `sender.lock`, a successor takes over
//! when the first goes away, an attempt left in flight is repeated exactly once, nothing is sent
//! unless the sender looks, and the 24-hour give-up is measured on the wall clock.
//! Hermetic: manual clock, scripted channel, no network.

mod common;
#[path = "common/notify_wire_rig.rs"]
mod rig;

use std::time::Duration;

use actrader::alerts::fold::{AttemptOutcome, NotificationKind, NotificationState};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::alerts::{AlertId, AlertType, NotificationId, Scope};
use actrader::clock::Clock;
use actrader::notify::channel::SendFailure;
use actrader::notify::sender::Tick;
use actrader::notify::{self, DeliveryStatus, SENDER_RETRY};
use rig::Rig;
use serde_json::json;
use time::macros::datetime;

const DOWN: Result<actrader::notify::channel::Accepted, SendFailure> =
    Err(SendFailure::CouldNotConnect);

fn sender_entries(rig: &Rig, kind: &str) -> Vec<serde_json::Value> {
    rig.account.account_entries(kind)
}

#[tokio::test]
async fn only_one_of_two_senders_holds_the_lock_and_a_condition_is_notified_once() {
    let mut rig = Rig::new();
    let second = rig.account.add_instance();
    rig.raise_approval("req-1", "BTC/USDT");

    let mut first_sender = rig.sender();
    let mut second_sender = rig.other_sender(second);
    assert!(!first_sender.is_sender() && !second_sender.is_sender());

    assert_eq!(first_sender.tick().await.unwrap(), Tick::Sent);
    assert_eq!(second_sender.tick().await.unwrap(), Tick::NotSender);
    assert!(first_sender.is_sender());
    assert!(!second_sender.is_sender());

    // Ticking both again, as the candidates do, never double-sends.
    rig.secs(2);
    assert_eq!(second_sender.tick().await.unwrap(), Tick::NotSender);
    assert_eq!(first_sender.tick().await.unwrap(), Tick::Sent);
    assert_eq!(rig.channel.sent().len(), 1, "{:?}", rig.channel.sent());
    assert_eq!(rig.channel.attempts(), 1);

    let changed = sender_entries(&rig, "sender_changed");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["body"]["instance_id"], rig.instance.to_string());
    let state = rig.state();
    assert_eq!(
        state.sender.as_ref().unwrap().instance_id,
        rig.instance.to_string()
    );
    assert_eq!(state.notifications.len(), 1);
}

#[tokio::test]
async fn two_instances_raising_one_condition_make_one_alert_and_one_message() {
    let mut rig = Rig::new();
    let second = rig.account.add_instance();
    rig.raise_approval("req-1", "BTC/USDT");

    // The second Instance's evaluator raises the very same condition through its own handle.
    let other = AccountStore::open(&rig.account.paths, rig.account.clock.clone()).unwrap();
    let again = AlertId::generate(&*rig.account.ids);
    other
        .transact(&second, |_| {
            vec![NewEntry::new(
                EntryKind::AlertRaised,
                json!({
                    "alert_id": again, "alert_type": AlertType::ApprovalPending,
                    "severity": "action_required",
                    "scope": serde_json::to_value(Scope::Instance(rig.instance)).unwrap(),
                    "subject": "req-1",
                    "description": {"type": "approval_pending", "pair": "BTC/USDT"},
                    "link": "/approval/req-1",
                }),
            )]
        })
        .unwrap();
    let state = rig.state();
    assert_eq!(
        state.alerts.len(),
        1,
        "one alert per condition, account-wide"
    );
    assert!(!state.alerts.contains_key(&again));

    let mut a = rig.sender();
    let mut b = rig.other_sender(second);
    a.tick().await.unwrap();
    b.tick().await.unwrap();
    assert_eq!(rig.channel.sent().len(), 1);
    assert_eq!(rig.notifications().len(), 1);
}

#[tokio::test]
async fn a_second_sender_takes_over_when_the_first_goes_away_and_finishes_its_queue() {
    let mut rig = Rig::new();
    let second = rig.account.add_instance();
    rig.channel.set_default(DOWN);
    let id = rig.raise_approval("req-1", "BTC/USDT");

    let mut first_sender = rig.sender();
    first_sender.tick().await.unwrap();
    assert_eq!(rig.channel.attempts(), 1);
    let mut second_sender = rig.other_sender(second);
    assert_eq!(second_sender.tick().await.unwrap(), Tick::NotSender);

    // The first process dies without saying anything: the kernel lock goes with it.
    drop(first_sender);
    rig.channel
        .set_default(Ok(actrader::notify::channel::Accepted));
    rig.secs(30);

    assert_eq!(second_sender.tick().await.unwrap(), Tick::Sent);
    assert!(second_sender.is_sender());
    let changed = sender_entries(&rig, "sender_changed");
    assert_eq!(changed.len(), 2);
    assert_eq!(changed[1]["body"]["instance_id"], second.to_string());
    assert!(
        sender_entries(&rig, "sender_released").is_empty(),
        "a crash writes no release"
    );
    assert_eq!(
        rig.state().sender.as_ref().unwrap().instance_id,
        second.to_string()
    );

    // The successor rebuilt the queue from the log: the same notification, second attempt, once.
    let state = rig.state();
    let n = state.notifications.values().next().unwrap();
    assert_eq!(state.notifications.len(), 1);
    assert_eq!(n.alert_id, Some(id));
    assert!(matches!(n.state, NotificationState::Delivered { .. }));
    assert_eq!(n.attempts.len(), 2);
    assert_eq!(rig.channel.sent().len(), 1);

    second_sender.tick().await.unwrap();
    assert_eq!(rig.channel.sent().len(), 1, "delivered means delivered");
}

#[tokio::test]
async fn a_graceful_stop_records_the_release_and_the_lock_is_free_at_once() {
    let mut rig = Rig::new();
    let second = rig.account.add_instance();
    let mut first_sender = rig.sender();
    let mut second_sender = rig.other_sender(second);
    first_sender.tick().await.unwrap();
    assert_eq!(second_sender.tick().await.unwrap(), Tick::NotSender);

    first_sender.release("stopped").unwrap();
    assert!(!first_sender.is_sender());
    let released = sender_entries(&rig, "sender_released");
    assert_eq!(released.len(), 1);
    assert_eq!(released[0]["body"]["reason"], "stopped");
    assert!(rig.state().sender.is_none());
    // A second release is a no-op.
    first_sender.release("stopped").unwrap();
    assert_eq!(sender_entries(&rig, "sender_released").len(), 1);

    assert_eq!(second_sender.tick().await.unwrap(), Tick::Sent);
    assert_eq!(
        rig.state().sender.as_ref().unwrap().instance_id,
        second.to_string()
    );
}

#[tokio::test(start_paused = true)]
async fn the_waiting_candidate_takes_over_within_sixty_seconds_of_a_death() {
    assert!(SENDER_RETRY <= Duration::from_secs(60));
    let mut rig = Rig::new();
    let second = rig.account.add_instance();
    rig.raise_approval("req-1", "BTC/USDT");

    let mut first_sender = rig.sender();
    first_sender.tick().await.unwrap();
    assert_eq!(rig.channel.sent().len(), 1);

    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let candidate = rig.other_sender(second);
    let task = tokio::spawn(candidate.run(shutdown));
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        sender_entries(&rig, "sender_changed").len(),
        1,
        "the lock is held"
    );

    drop(first_sender);
    let mut waited = Duration::ZERO;
    while sender_entries(&rig, "sender_changed").len() < 2 {
        assert!(waited < Duration::from_secs(60), "no takeover within 60 s");
        tokio::time::advance(Duration::from_secs(1)).await;
        waited += Duration::from_secs(1);
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
    }
    assert!(
        waited <= SENDER_RETRY + Duration::from_secs(1),
        "{waited:?}"
    );
    assert_eq!(
        rig.state().sender.as_ref().unwrap().instance_id,
        second.to_string()
    );

    stop.send(true).unwrap();
    task.await.unwrap();
    assert_eq!(sender_entries(&rig, "sender_released").len(), 1);
    assert_eq!(rig.channel.sent().len(), 1, "the takeover did not resend");
}

/// Queue `body` for `alert` by hand and start attempt 1 without any outcome: what a sender that
/// died mid-send leaves behind.
fn orphan(rig: &Rig, alert: AlertId, body: &str) -> NotificationId {
    let id = NotificationId::generate(&*rig.account.ids);
    let at = rig.account.clock.now();
    rig.store
        .transact(&rig.instance, |_| {
            vec![
                NewEntry::new(
                    EntryKind::NotificationQueued,
                    json!({
                        "notification_id": id, "kind": "alert", "alert_id": alert,
                        "severity": "action_required", "body": body,
                    }),
                ),
                NewEntry::new(
                    EntryKind::NotificationAttemptStarted,
                    json!({"notification_id": id, "attempt_no": 1, "at": at.to_string()}),
                ),
            ]
        })
        .unwrap();
    id
}

const BODY: &str = "[‼ Action required] A proposed BTC/USDT entry is waiting for your approval.\nOpen: http://127.0.0.1:7777/approval/req-1";

#[tokio::test]
async fn an_orphan_in_flight_notification_is_repeated_exactly_once() {
    let rig = Rig::new();
    let alert = rig.raise_approval("req-1", "BTC/USDT");
    let id = orphan(&rig, alert, BODY);
    assert_eq!(
        rig.state().notifications[&id].state,
        NotificationState::InFlight
    );
    assert_eq!(rig.channel.attempts(), 0);

    let mut sender = rig.sender();
    sender.tick().await.unwrap();
    assert_eq!(
        rig.channel.sent(),
        [BODY],
        "repeated once, with the same text"
    );
    let n = rig.state().notifications[&id].clone();
    assert!(matches!(n.state, NotificationState::Delivered { .. }));
    assert_eq!(n.attempts.len(), 2);
    assert_eq!(
        n.attempts[0].outcome, None,
        "the orphaned attempt has no outcome"
    );
    assert_eq!(n.attempts[1].attempt_no, 2);
    assert_eq!(n.attempts[1].outcome, Some(AttemptOutcome::Accepted));
    assert_eq!(
        rig.state().notifications.len(),
        1,
        "no second notification for the alert"
    );

    for _ in 0..3 {
        rig.secs(60);
        sender.tick().await.unwrap();
    }
    assert_eq!(rig.channel.sent().len(), 1);
    assert_eq!(rig.channel.attempts(), 1);
}

#[tokio::test]
async fn a_repeat_that_fails_follows_the_retry_schedule_and_is_not_repeated_at_once() {
    let rig = Rig::new();
    rig.channel.set_default(DOWN);
    let alert = rig.raise_approval("req-1", "BTC/USDT");
    let id = orphan(&rig, alert, BODY);

    let mut sender = rig.sender();
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.attempts(), 1);
    // Attempt 2 failed: back to queued, next try in 60 s (the second wait of the schedule).
    let n = rig.state().notifications[&id].clone();
    assert_eq!(n.state, NotificationState::Queued);
    assert_eq!(
        n.next_attempt_at,
        Some(rig.account.clock.now() + Duration::from_secs(60))
    );

    rig.secs(59);
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.attempts(), 1, "not before it is due");
    rig.secs(1);
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.attempts(), 2);
    assert_eq!(rig.state().notifications[&id].attempts.len(), 3);
}

#[tokio::test]
async fn nothing_is_sent_unless_a_sender_ticks() {
    let rig = Rig::new();
    rig.raise_approval("req-1", "BTC/USDT");
    rig.raise_halt("daily_loss");
    // A sender exists and even holds the lock, but has not been asked to look.
    let mut sender = rig.sender();
    assert!(sender.try_acquire().unwrap());
    rig.secs(3600);
    assert_eq!(rig.channel.attempts(), 0);
    assert!(
        rig.account
            .account_entries("notification_queued")
            .is_empty()
    );

    // Looking is what sends.
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.sent().len(), 2);
}

#[tokio::test]
async fn a_condition_that_cleared_before_the_sender_looked_is_never_sent() {
    let rig = Rig::new();
    let id = rig.raise_approval("req-1", "BTC/USDT");
    rig.secs(60);
    rig.clear(id);
    let mut sender = rig.sender();
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.attempts(), 0);
    assert!(rig.notifications().is_empty());
    assert_eq!(
        notify::delivery_status(&rig.state(), &rig.state().alerts[&id]),
        DeliveryStatus::NotApplicable
    );
}

#[tokio::test]
async fn an_alert_older_than_a_day_is_not_notified_but_one_just_inside_is() {
    let just_inside = Rig::new();
    just_inside.raise_approval("req-1", "BTC/USDT");
    just_inside.secs(24 * 3600 - 1);
    just_inside.sender().tick().await.unwrap();
    assert_eq!(just_inside.channel.sent().len(), 1);

    let too_old = Rig::new();
    too_old.raise_approval("req-1", "BTC/USDT");
    too_old.secs(24 * 3600);
    too_old.sender().tick().await.unwrap();
    assert_eq!(too_old.channel.attempts(), 0);
    assert!(too_old.notifications().is_empty());
}

fn failed_rig() -> Rig {
    let rig = Rig::new();
    rig.channel.set_default(DOWN);
    rig.raise_approval("req-1", "BTC/USDT");
    rig
}

#[tokio::test]
async fn the_day_is_measured_on_the_wall_clock_and_gives_up_at_exactly_24_hours() {
    // One second short of a day: the second attempt fails and it stays queued.
    let short = failed_rig();
    let mut sender = short.sender();
    sender.tick().await.unwrap();
    short
        .account
        .clock
        .set_wall(datetime!(2026-12-31 00:00:00 UTC) - Duration::from_secs(1));
    sender.tick().await.unwrap();
    let n = short.notifications().remove(0);
    assert_eq!(n.attempts.len(), 2);
    assert_eq!(n.state, NotificationState::Queued);
    assert_eq!(
        notify::delivery_status(&short.state(), &short.state().alerts[&n.alert_id.unwrap()]),
        DeliveryStatus::Pending {
            attempts: 2,
            next_at: Some(short.account.clock.now() + Duration::from_secs(60))
        }
    );
    // The next attempt falls after the day: it is made, fails, and the notification is given up.
    short.secs(60);
    sender.tick().await.unwrap();
    let n = short.notifications().remove(0);
    assert_eq!(n.attempts.len(), 3);
    let reason = "not delivered within 24 hours";
    assert_eq!(
        n.state,
        NotificationState::NotDelivered {
            reason: reason.into()
        }
    );
    assert_eq!(
        notify::delivery_status(&short.state(), &short.state().alerts[&n.alert_id.unwrap()]),
        DeliveryStatus::NotDelivered {
            reason: reason.into()
        }
    );
    // Given up means no more attempts, ever.
    // (The channel-recovery notice queued with the channel_failure alert keeps trying; the
    // given-up alert notification does not.)
    short.secs(3600);
    sender.tick().await.unwrap();
    let own = &short.notifications_of(NotificationKind::Alert)[0];
    assert_eq!(own.attempts.len(), 3);
    assert!(matches!(own.state, NotificationState::NotDelivered { .. }));

    // Exactly a day after it was queued: given up at that very attempt.
    let exact = failed_rig();
    let mut sender = exact.sender();
    sender.tick().await.unwrap();
    exact
        .account
        .clock
        .set_wall(datetime!(2026-12-31 00:00:00 UTC));
    sender.tick().await.unwrap();
    let n = exact.notifications().remove(0);
    assert_eq!(n.attempts.len(), 2);
    assert_eq!(
        n.state,
        NotificationState::NotDelivered {
            reason: reason.into()
        }
    );
}

#[tokio::test]
async fn the_monotonic_clock_does_not_count_towards_the_day() {
    let rig = failed_rig();
    let mut sender = rig.sender();
    sender.tick().await.unwrap();
    // A long monotonic reading (a suspended laptop, say) with the wall clock one minute on.
    rig.account
        .clock
        .set_monotonic(Duration::from_secs(48 * 3600));
    rig.secs(60);
    sender.tick().await.unwrap();
    let n = rig.notifications().remove(0);
    assert_eq!(n.attempts.len(), 2);
    assert_eq!(n.state, NotificationState::Queued);
}

#[tokio::test]
async fn a_failing_channel_over_a_full_day_ends_not_delivered_after_the_scheduled_attempts() {
    let rig = failed_rig();
    let mut sender = rig.sender();
    // Tick every ten minutes for a day and a bit: attempts follow 30 s / 1 / 2 / 5 / 10 min waits
    // as far as ticks allow, and the notification ends NotDelivered, not Queued.
    for _ in 0..=(24 * 6 + 1) {
        sender.tick().await.unwrap();
        rig.secs(600);
    }
    let n = rig.notifications().remove(0);
    assert!(
        matches!(n.state, NotificationState::NotDelivered { .. }),
        "{:?}",
        n.state
    );
    assert!(n.attempts.len() > 100, "{}", n.attempts.len());
    let last = n.attempts.last().unwrap();
    assert!(last.started_at - n.created_at >= time::Duration::hours(24));
    let before_last = &n.attempts[n.attempts.len() - 2];
    assert!(before_last.started_at - n.created_at < time::Duration::hours(24));
    let kinds = rig.notifications_of(NotificationKind::Alert);
    assert_eq!(kinds.len(), 1);
}
