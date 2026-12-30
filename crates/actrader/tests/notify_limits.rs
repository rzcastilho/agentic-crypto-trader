//! US2 (013): the limits on what is sent (quickstart #12, FR-023): the queue holds at most 500
//! and drops the oldest Info first, at most 10 messages go out per minute with the rest combined
//! into one, an Action-required alert is never combined and waits at most a minute, and a body
//! over 2,000 characters is cut and ends with the dashboard link. Hermetic: manual clock,
//! scripted channel.

mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use actrader::alerts::fold::{AccountState, Notification, NotificationKind, NotificationState};
use actrader::alerts::{AlertType, Severity};
use notify_rig::{LINK_BASE, Rig, sent_starting};

fn open(state: &AccountState) -> Vec<&Notification> {
    state
        .notifications
        .values()
        .filter(|n| n.state.is_open())
        .collect()
}

fn dropped(state: &AccountState) -> Vec<&Notification> {
    let mut v: Vec<&Notification> = state
        .notifications
        .values()
        .filter(|n| n.state == NotificationState::Dropped)
        .collect();
    v.sort_by_key(|n| (n.created_at, n.notification_id));
    v
}

// --- queue cap ------------------------------------------------------------------------------

#[tokio::test]
async fn a_queue_of_exactly_500_drops_nothing() {
    let rig = Rig::new();
    rig.configured_without_channel();
    rig.set_min_severity("info");
    rig.raise_many(AlertType::Entry, 500);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    let state = rig.state();
    assert_eq!(open(&state).len(), 500);
    assert!(dropped(&state).is_empty());
}

#[tokio::test]
async fn beyond_500_the_oldest_info_is_dropped_first_and_nothing_else() {
    let rig = Rig::new();
    rig.configured_without_channel();
    rig.set_min_severity("info");
    let mut sender = rig.sender();

    // 300 Info notifications, then 200 more a minute later: 500 queued, none dropped.
    rig.raise_many(AlertType::Entry, 300);
    sender.tick().await.expect("tick");
    rig.advance_secs(60);
    rig.raise_many(AlertType::Exit, 200);
    sender.tick().await.expect("tick");
    assert_eq!(open(&rig.state()).len(), 500);
    assert!(dropped(&rig.state()).is_empty());

    // One Warning and two Action-required alerts arrive: three Info are dropped, the oldest.
    rig.advance_secs(60);
    let warning = rig.raise(AlertType::Halt);
    let actions = [
        rig.raise(AlertType::ApprovalPending),
        rig.raise(AlertType::UnprotectedPosition),
    ];
    sender.tick().await.expect("tick");

    let state = rig.state();
    assert_eq!(open(&state).len(), 500, "the queue is bounded at 500");
    let gone = dropped(&state);
    assert_eq!(gone.len(), 3);
    assert!(gone.iter().all(|n| n.severity == Severity::Info));
    // The oldest Info were the first 300: the three dropped come from the first batch (earliest ids).
    let first_batch_oldest: Vec<_> = {
        let mut info: Vec<&Notification> = state
            .notifications
            .values()
            .filter(|n| n.severity == Severity::Info && n.kind == NotificationKind::Alert)
            .collect();
        info.sort_by_key(|n| (n.created_at, n.notification_id));
        info.into_iter()
            .take(3)
            .map(|n| n.notification_id)
            .collect()
    };
    assert_eq!(
        gone.iter().map(|n| n.notification_id).collect::<Vec<_>>(),
        first_batch_oldest
    );
    assert!(
        gone.iter()
            .all(|n| n.created_at == rig.alert(state_first_alert(&state)).raised_at)
    );

    // The Warning and the Action-required notifications are all still queued.
    for id in std::iter::once(warning).chain(actions) {
        let own = rig.notifications_of(id, NotificationKind::Alert);
        assert_eq!(own.len(), 1);
        assert!(own[0].state.is_open(), "{:?}", own[0].state);
    }
    // Dropped ones are visible as such for the alert, and are never attempted.
    assert!(gone.iter().all(|n| n.attempts.is_empty()));
}

fn state_first_alert(state: &AccountState) -> actrader::alerts::AlertId {
    state.alerts_in_order()[0].alert_id
}

#[tokio::test]
async fn warnings_alone_beyond_500_are_never_dropped() {
    let rig = Rig::new();
    rig.configured_without_channel();
    rig.raise_many(AlertType::Halt, 503);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    let state = rig.state();
    assert_eq!(open(&state).len(), 503, "only Info is ever dropped");
    assert!(dropped(&state).is_empty());
}

// --- rate limit -----------------------------------------------------------------------------

#[tokio::test]
async fn ten_alerts_in_a_minute_are_all_sent_individually() {
    let rig = Rig::new();
    rig.raise_many(AlertType::Halt, 10);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    assert_eq!(rig.channel.sent().len(), 10);
    assert!(sent_starting(&rig.channel, "[Combined]").is_empty());
}

#[tokio::test]
async fn beyond_ten_a_minute_the_rest_is_combined_into_one_message() {
    for total in [11_usize, 25] {
        let rig = Rig::new();
        rig.raise_many(AlertType::Halt, total);
        let mut sender = rig.sender();
        sender.tick().await.expect("tick");

        let sent = rig.channel.sent();
        assert_eq!(
            sent.len(),
            10,
            "10 messages in the minute for {total} alerts"
        );
        let combined = sent_starting(&rig.channel, "[Combined]");
        assert_eq!(combined.len(), 1, "{sent:?}");
        assert!(
            sent[9].starts_with("[Combined]"),
            "the combined message goes last"
        );
        // 9 went individually; the others are inside the combined message.
        let more = total - 9;
        assert!(
            combined[0].starts_with(&format!("[Combined] {more} more alerts:")),
            "{}",
            combined[0]
        );
        assert_eq!(combined[0].matches("\n- ").count(), more);
        assert!(combined[0].contains("/alerts"));

        // The combined ones are withdrawn (not sent twice) and nothing is left over.
        let state = rig.state();
        let withdrawn = state
            .notifications
            .values()
            .filter(|n| matches!(&n.state, NotificationState::Withdrawn { reason } if reason.contains("combined")))
            .count();
        assert_eq!(withdrawn, more);
        assert!(open(&state).is_empty());
        let attempts_in_minute: usize =
            state.notifications.values().map(|n| n.attempts.len()).sum();
        assert_eq!(attempts_in_minute, 10);

        rig.advance_secs(120);
        sender.tick().await.expect("tick");
        assert_eq!(rig.channel.sent().len(), 10, "nothing more is sent");
    }
}

#[tokio::test]
async fn an_action_required_alert_is_never_combined_and_waits_at_most_a_minute() {
    let rig = Rig::new();
    rig.raise_many(AlertType::Halt, 10);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    assert_eq!(rig.channel.sent().len(), 10);

    // The minute is used up; the Action-required alert waits, it is not combined or lost.
    rig.advance_secs(5);
    let action = rig.raise(AlertType::ApprovalPending);
    let raised = rig.alert(action).raised_at;
    sender.tick().await.expect("tick");
    assert_eq!(rig.channel.sent().len(), 10);
    let queued = rig.notifications_of(action, NotificationKind::Alert);
    assert_eq!(queued.len(), 1);
    assert!(queued[0].state.is_open());

    // The first minute ends 60 s after the first message: not a second earlier.
    rig.advance_secs(54);
    sender.tick().await.expect("tick");
    assert_eq!(
        rig.channel.sent().len(),
        10,
        "still inside the minute (59 s)"
    );
    rig.advance_secs(1);
    sender.tick().await.expect("tick");
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 11);
    assert!(sent[10].contains("Action required"), "{}", sent[10]);
    assert!(!sent[10].starts_with("[Combined]"));
    let own = rig.notifications_of(action, NotificationKind::Alert);
    assert!(matches!(own[0].state, NotificationState::Delivered { .. }));
    assert!(own[0].attempts[0].started_at - raised <= time::Duration::minutes(1));
}

#[tokio::test]
async fn an_action_required_alert_goes_first_when_many_are_waiting() {
    let rig = Rig::new();
    rig.raise_many(AlertType::Halt, 20);
    rig.raise(AlertType::ApprovalPending);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 10);
    assert!(sent[0].contains("Action required"), "{}", sent[0]);
    assert_eq!(
        sent.iter()
            .filter(|t| t.contains("Action required"))
            .count(),
        1
    );
    assert!(sent[9].starts_with("[Combined]"));
    assert!(
        !sent[9].contains("Action required"),
        "never inside a combined message"
    );
}

// --- message length ---------------------------------------------------------------------------

async fn body_for_rule(rig: &Rig, rule: &str) -> String {
    let alert = rig.raise_halt(rule);
    let mut sender = rig.sender();
    sender.tick().await.expect("tick");
    let own = rig.notifications_of(alert, NotificationKind::Alert);
    assert_eq!(own.len(), 1);
    assert_eq!(
        rig.channel.sent().last(),
        Some(&own[0].body),
        "the sent text is the stored body"
    );
    own[0].body.clone()
}

#[tokio::test]
async fn a_body_of_exactly_2000_characters_is_kept_and_one_more_is_cut_with_the_link() {
    let rig = Rig::new();
    let probe = body_for_rule(&rig, "a").await;
    let base = probe.chars().count();
    assert!(base < 2000);

    // Exactly 2000 characters: unchanged.
    let rig2 = Rig::new();
    let exact = body_for_rule(&rig2, &"a".repeat(1 + 2000 - base)).await;
    assert_eq!(exact.chars().count(), 2000);
    assert!(!exact.contains("see dashboard"), "an exact fit is not cut");
    assert!(exact.ends_with(&format!("Open: {LINK_BASE}/halt")));

    // 2001: cut to 2000 and ends with the link.
    let rig3 = Rig::new();
    let over = body_for_rule(&rig3, &"a".repeat(1 + 2001 - base)).await;
    assert_eq!(over.chars().count(), 2000, "cut to the limit");
    assert!(
        over.ends_with(&format!("… see dashboard: {LINK_BASE}/halt")),
        "{over}"
    );
}

#[tokio::test]
async fn a_very_long_body_is_cut_and_sent_with_the_dashboard_link() {
    let rig = Rig::new();
    let body = body_for_rule(&rig, &"x".repeat(10_000)).await;
    assert_eq!(body.chars().count(), 2000);
    assert!(
        body.ends_with(&format!("… see dashboard: {LINK_BASE}/halt")),
        "{body}"
    );
    assert!(body.starts_with("[⚠ Warning] Trading is halted by the xxxx"));
    assert!(rig.channel.sent().iter().all(|t| t.chars().count() <= 2000));
}
