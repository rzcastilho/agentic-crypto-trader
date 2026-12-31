//! US2 (013): the backlog after an outage (quickstart #10, FR-007): the channel-recovery notice
//! first, then severity descending, then newest first; and `proptest`s over the pure scheduler
//! (`notify::queue`) for ordering, the per-minute plan and the queue bound. Hermetic: manual clock,
//! scripted channel, no network.

mod common;
#[path = "common/notify_wire_rig.rs"]
mod rig;

use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::Duration;

use actrader::alerts::fold::{AccountState, Notification, NotificationKind, NotificationState};
use actrader::alerts::store::AccountEntry;
use actrader::alerts::{NotificationId, Severity};
use actrader::ids::SequenceIdGenerator;
use actrader::notify::channel::SendFailure;
use actrader::notify::queue::{self, Step};
use actrader::notify::{QUEUE_CAP, RATE_PER_MINUTE};
use proptest::prelude::*;
use rig::Rig;
use serde_json::{Value, json};
use time::macros::datetime;
use time::{Duration as TimeDuration, OffsetDateTime};

// ---------------------------------------------------------------------------------------------
// The whole path: a channel that is down, then works again.
// ---------------------------------------------------------------------------------------------

fn position(sent: &[String], needle: &str) -> usize {
    sent.iter()
        .position(|t| t.contains(needle))
        .unwrap_or_else(|| panic!("no message with {needle:?} in {sent:#?}"))
}

#[tokio::test]
async fn after_an_outage_the_recovery_notice_goes_first_then_severity_then_newest() {
    let rig = Rig::new();
    rig.summary_already_produced();
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
    rig.set_min_severity("info");
    let mut sender = rig.sender();

    // Alerts raised minute by minute while the channel is down; the sender queues each as it
    // looks, so the notifications are created at different times.
    rig.raise_halt("w1"); // Warning, oldest
    sender.tick().await.unwrap();
    rig.secs(60);
    let a1 = rig.raise_approval("a1", "BTC/USDT"); // Action required
    sender.tick().await.unwrap();
    // Acknowledged, so that no reminders join the backlog during the outage.
    rig.store
        .acknowledge(&rig.instance, &*rig.account.ids, a1)
        .unwrap();
    rig.secs(60);
    rig.raise_entry("trade-1", "ETH/USDT"); // Info
    sender.tick().await.unwrap();
    rig.secs(60);
    let a2 = rig.raise_approval("a2", "SOL/USDT"); // Action required, newer than a1
    rig.raise_halt("w2");
    rig.raise_halt("w3"); // same tick as w2: the tie goes to the later one
    sender.tick().await.unwrap();
    rig.store
        .acknowledge(&rig.instance, &*rig.account.ids, a2)
        .unwrap();
    assert!(rig.channel.sent().is_empty());

    // Over 15 minutes unreachable: one channel_failure alert and its one recovery notice.
    rig.secs(20 * 60);
    sender.tick().await.unwrap();
    assert!(rig.channel.sent().is_empty());
    assert_eq!(
        rig.notifications_of(NotificationKind::ChannelRecovery)
            .len(),
        1
    );
    let open: Vec<_> = rig
        .state()
        .queue()
        .iter()
        .map(|n| (n.kind, n.severity))
        .collect();
    assert_eq!(open[0].0, NotificationKind::ChannelRecovery, "{open:?}");

    // The channel works again.
    rig.channel
        .set_default(Ok(actrader::notify::channel::Accepted));
    // Past the longest wait of the schedule, so that every notification is due again.
    rig.secs(11 * 60);
    sender.tick().await.unwrap();

    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 7, "{sent:#?}");
    let order = [
        "Notification channel works again",
        "approval/a2",
        "approval/a1",
        "halted by the w3 rule",
        "halted by the w2 rule",
        "halted by the w1 rule",
        "Entered a ETH/USDT position.",
    ];
    let at: Vec<usize> = order.iter().map(|n| position(&sent, n)).collect();
    assert_eq!(at, [0, 1, 2, 3, 4, 5, 6], "{sent:#?}");

    // Everything is delivered and the outage alert cleared on the first accepted send; exactly one
    // recovery notice exists.
    let state = rig.state();
    assert!(
        state
            .notifications
            .values()
            .all(|n| matches!(n.state, NotificationState::Delivered { .. })),
        "{:#?}",
        state
            .notifications
            .values()
            .map(|n| &n.state)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        rig.notifications_of(NotificationKind::ChannelRecovery)
            .len(),
        1
    );
    let failure = state
        .alerts_in_order()
        .into_iter()
        .find(|a| a.key.alert_type == actrader::alerts::AlertType::ChannelFailure)
        .expect("the channel_failure alert");
    assert!(!failure.is_active(), "cleared once a send succeeded");
}

#[tokio::test]
async fn no_recovery_notice_is_queued_when_the_outage_was_short() {
    let rig = Rig::new();
    rig.channel.set_default(Err(SendFailure::CouldNotConnect));
    let mut sender = rig.sender();
    rig.raise_halt("w1");
    sender.tick().await.unwrap();
    // 14 minutes 59 seconds after the first failure: not yet an outage.
    rig.secs(15 * 60 - 1);
    sender.tick().await.unwrap();
    assert!(
        rig.notifications_of(NotificationKind::ChannelRecovery)
            .is_empty()
    );
    rig.channel
        .set_default(Ok(actrader::notify::channel::Accepted));
    rig.secs(600);
    sender.tick().await.unwrap();
    assert_eq!(rig.channel.sent().len(), 1);
    assert!(
        rig.notifications_of(NotificationKind::ChannelRecovery)
            .is_empty()
    );
}

// ---------------------------------------------------------------------------------------------
// The pure scheduler over hand-built folds.
// ---------------------------------------------------------------------------------------------

const NOW: OffsetDateTime = datetime!(2026-12-30 12:00:00 UTC);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Queued,
    InFlight,
    /// Failed once, next attempt in the future.
    RetryLater,
    /// Failed once, next attempt exactly now (due: the boundary is inclusive).
    RetryNow,
    /// Failed once, next attempt a while ago.
    RetryPast,
    Delivered,
    Withdrawn,
}

#[derive(Debug, Clone, Copy)]
struct Spec {
    kind: NotificationKind,
    severity: Severity,
    /// Seconds before `NOW` that it was queued.
    age: i64,
    state: St,
}

struct Built {
    state: AccountState,
    ids: Vec<NotificationId>,
    seq: u64,
    generator: SequenceIdGenerator,
}

fn stamp(at: OffsetDateTime) -> String {
    at.format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

impl Built {
    fn new() -> Self {
        Self {
            state: AccountState::default(),
            ids: Vec::new(),
            seq: 0,
            generator: SequenceIdGenerator::new(),
        }
    }

    fn push(&mut self, at: OffsetDateTime, kind: &str, body: Value) {
        self.seq += 1;
        let line = json!({
            "v": 1, "seq": self.seq, "at": stamp(at), "prev": "0", "writer": "w",
            "kind": kind, "body": body,
        })
        .to_string();
        let entry: AccountEntry = serde_json::from_str(&line).expect("an entry");
        self.state.apply(&entry);
    }

    fn add(&mut self, spec: Spec) -> NotificationId {
        let id = NotificationId::generate(&self.generator);
        let created = NOW - TimeDuration::seconds(spec.age);
        self.push(
            created,
            "notification_queued",
            json!({
                "notification_id": id, "kind": spec.kind, "alert_id": null,
                "severity": spec.severity, "body": "body",
            }),
        );
        let earlier = NOW - TimeDuration::minutes(10);
        let started = json!({"notification_id": id, "attempt_no": 1, "at": stamp(earlier)});
        let failed = |next: OffsetDateTime| {
            json!({
                "notification_id": id, "attempt_no": 1, "outcome": "could_not_connect",
                "next_attempt_at": stamp(next),
            })
        };
        match spec.state {
            St::Queued => {}
            St::InFlight => self.push(earlier, "notification_attempt_started", started),
            St::RetryLater | St::RetryNow | St::RetryPast => {
                let next = match spec.state {
                    St::RetryLater => NOW + TimeDuration::seconds(30),
                    St::RetryNow => NOW,
                    _ => NOW - TimeDuration::seconds(5),
                };
                self.push(earlier, "notification_attempt_started", started);
                self.push(earlier, "notification_attempt_outcome", failed(next));
            }
            St::Delivered => {
                self.push(earlier, "notification_attempt_started", started);
                self.push(
                    earlier,
                    "notification_attempt_outcome",
                    json!({"notification_id": id, "attempt_no": 1, "outcome": "accepted"}),
                );
            }
            St::Withdrawn => self.push(
                earlier,
                "notification_final",
                json!({"notification_id": id, "state": "withdrawn", "reason": "test"}),
            ),
        }
        self.ids.push(id);
        id
    }

    /// An attempt (already delivered) that started `secs_ago` before `NOW`.
    fn attempt_ago(&mut self, secs_ago: i64) {
        let id = self.add(Spec {
            kind: NotificationKind::Alert,
            severity: Severity::Info,
            age: 3600,
            state: St::Queued,
        });
        let at = NOW - TimeDuration::seconds(secs_ago);
        self.push(
            at,
            "notification_attempt_started",
            json!({"notification_id": id, "attempt_no": 1, "at": stamp(at)}),
        );
        self.push(
            at,
            "notification_attempt_outcome",
            json!({"notification_id": id, "attempt_no": 1, "outcome": "accepted"}),
        );
    }
}

fn build(specs: &[Spec], recent_attempts_ago: &[i64]) -> Built {
    let mut built = Built::new();
    for spec in specs {
        built.add(*spec);
    }
    for secs in recent_attempts_ago {
        built.attempt_ago(*secs);
    }
    built
}

fn spec(kind: NotificationKind, severity: Severity, age: i64) -> Spec {
    Spec {
        kind,
        severity,
        age,
        state: St::Queued,
    }
}

fn ids_of(list: &[&Notification]) -> Vec<NotificationId> {
    list.iter().map(|n| n.notification_id).collect()
}

fn is_recovery(n: &Notification) -> bool {
    n.kind == NotificationKind::ChannelRecovery
}

/// The backlog order written out independently of `queue::order`.
fn model_order(state: &AccountState, mut list: Vec<&Notification>) -> Vec<NotificationId> {
    let _ = state;
    list.sort_by_key(|n| Reverse((is_recovery(n), n.severity, n.created_at, n.notification_id)));
    ids_of(&list)
}

#[test]
fn the_order_is_recovery_then_severity_then_newest_then_the_later_id() {
    use NotificationKind::{Alert, ChannelRecovery, Reminder};
    use Severity::{ActionRequired, Info, Warning};
    let mut built = Built::new();
    let old_ar = built.add(spec(Alert, ActionRequired, 300));
    let new_warning = built.add(spec(Alert, Warning, 10));
    let new_info = built.add(spec(Alert, Info, 5));
    let recovery = built.add(spec(ChannelRecovery, Info, 400));
    let new_ar = built.add(spec(Reminder, ActionRequired, 100));
    // Two with the very same time: the later id first.
    let tie_a = built.add(spec(Alert, Warning, 50));
    let tie_b = built.add(spec(Alert, Warning, 50));
    let old_warning = built.add(spec(Alert, Warning, 200));

    let mut all: Vec<&Notification> = built.state.notifications.values().collect();
    queue::order(&mut all);
    assert_eq!(
        ids_of(&all),
        [
            recovery,
            new_ar,
            old_ar,
            new_warning,
            tie_b,
            tie_a,
            old_warning,
            new_info
        ]
    );
    // The fold's own queue (what the dashboard shows) is the same list.
    let folded: Vec<_> = built
        .state
        .queue()
        .iter()
        .map(|n| n.notification_id)
        .collect();
    assert_eq!(folded, ids_of(&all));
}

#[test]
fn an_older_action_required_still_beats_a_newer_warning() {
    use NotificationKind::Alert;
    let mut built = Built::new();
    let warning = built.add(spec(Alert, Severity::Warning, 1));
    let action = built.add(spec(Alert, Severity::ActionRequired, 86_000));
    let due = queue::due(&built.state, NOW);
    assert_eq!(ids_of(&due), [action, warning]);
}

#[test]
fn due_includes_in_flight_and_the_retry_boundary_and_excludes_the_rest() {
    use NotificationKind::Alert;
    let mut built = Built::new();
    let mut add = |state: St| {
        built.add(Spec {
            kind: Alert,
            severity: Severity::Warning,
            age: 100,
            state,
        })
    };
    let queued = add(St::Queued);
    let in_flight = add(St::InFlight);
    let later = add(St::RetryLater);
    let now_ = add(St::RetryNow);
    let past = add(St::RetryPast);
    let delivered = add(St::Delivered);
    let withdrawn = add(St::Withdrawn);
    let due: HashSet<_> = queue::due(&built.state, NOW)
        .iter()
        .map(|n| n.notification_id)
        .collect();
    assert_eq!(due, HashSet::from([queued, in_flight, now_, past]));
    assert!(!due.contains(&later) && !due.contains(&delivered) && !due.contains(&withdrawn));
    // A second earlier the boundary one is not yet due.
    let just_before = NOW - TimeDuration::seconds(1);
    let due: HashSet<_> = queue::due(&built.state, just_before)
        .iter()
        .map(|n| n.notification_id)
        .collect();
    assert!(!due.contains(&now_));
}

#[test]
fn the_rate_window_counts_attempts_strictly_inside_the_last_minute() {
    let mut built = build(&[], &[]);
    assert_eq!(
        queue::rate_remaining(&built.state, NOW),
        RATE_PER_MINUTE as usize
    );
    built.attempt_ago(60); // exactly a minute ago: out
    assert_eq!(
        queue::rate_remaining(&built.state, NOW),
        RATE_PER_MINUTE as usize
    );
    built.attempt_ago(59); // in
    assert_eq!(
        queue::rate_remaining(&built.state, NOW),
        RATE_PER_MINUTE as usize - 1
    );
    for _ in 0..20 {
        built.attempt_ago(1);
    }
    assert_eq!(queue::rate_remaining(&built.state, NOW), 0);
}

#[test]
fn nothing_is_planned_when_the_minute_is_used_up_and_action_required_is_only_delayed() {
    let mut recent = vec![5; RATE_PER_MINUTE as usize];
    let built = build(
        &[spec(NotificationKind::Alert, Severity::ActionRequired, 10)],
        &recent,
    );
    assert!(queue::plan_sends(&built.state, NOW).is_empty());
    // One slot frees the moment the oldest attempt leaves the window.
    recent[0] = 60;
    let built = build(
        &[spec(NotificationKind::Alert, Severity::ActionRequired, 10)],
        &recent,
    );
    let steps = queue::plan_sends(&built.state, NOW);
    assert_eq!(steps.len(), 1);
    assert!(matches!(steps[0], Step::Send(_)));
}

#[test]
fn eleven_due_in_a_fresh_minute_become_nine_singles_and_one_combined_never_action_required() {
    let mut specs = vec![spec(NotificationKind::Alert, Severity::ActionRequired, 100)];
    for age in 0..10 {
        specs.push(spec(NotificationKind::Alert, Severity::Warning, age));
    }
    let built = build(&specs, &[]);
    let steps = queue::plan_sends(&built.state, NOW);
    assert_eq!(steps.len(), RATE_PER_MINUTE as usize);
    assert!(steps[..9].iter().all(|s| matches!(s, Step::Send(_))));
    let Step::Combine(ids) = &steps[9] else {
        panic!("{steps:?}");
    };
    assert_eq!(ids.len(), 2);
    let action = built
        .state
        .notifications
        .values()
        .find(|n| n.severity == Severity::ActionRequired)
        .unwrap();
    assert!(matches!(steps[0], Step::Send(id) if id == action.notification_id));
    assert!(!ids.contains(&action.notification_id));
}

// ---------------------------------------------------------------------------------------------
// Overflow boundary.
// ---------------------------------------------------------------------------------------------

fn open_notifications(count: usize, severity: impl Fn(usize) -> Severity) -> Built {
    let mut built = Built::new();
    for i in 0..count {
        built.add(Spec {
            kind: NotificationKind::Alert,
            severity: severity(i),
            // Index 0 is the oldest.
            age: (count - i) as i64,
            state: St::Queued,
        });
    }
    built
}

#[test]
fn exactly_at_the_bound_nothing_is_dropped_and_one_over_drops_the_oldest_info() {
    let at_cap = open_notifications(QUEUE_CAP, |_| Severity::Info);
    assert!(queue::overflow_victims(&at_cap.state).is_empty());

    let over = open_notifications(QUEUE_CAP + 1, |_| Severity::Info);
    let victims = queue::overflow_victims(&over.state);
    assert_eq!(victims, [over.ids[0]], "the oldest Info");

    // Only Action-required and Warning over the bound: nothing may be dropped.
    let important = open_notifications(QUEUE_CAP + 10, |i| {
        if i % 2 == 0 {
            Severity::ActionRequired
        } else {
            Severity::Warning
        }
    });
    assert!(queue::overflow_victims(&important.state).is_empty());

    // Mixed: Info goes first, oldest first, and only as many as the excess.
    let mixed = open_notifications(QUEUE_CAP + 3, |i| {
        if i % 4 == 0 {
            Severity::Info
        } else {
            Severity::Warning
        }
    });
    let victims = queue::overflow_victims(&mixed.state);
    assert_eq!(victims, [mixed.ids[0], mixed.ids[4], mixed.ids[8]]);
}

// ---------------------------------------------------------------------------------------------
// Properties.
// ---------------------------------------------------------------------------------------------

fn kind_strategy() -> impl Strategy<Value = NotificationKind> {
    prop_oneof![
        5 => Just(NotificationKind::Alert),
        2 => Just(NotificationKind::Reminder),
        1 => Just(NotificationKind::Recovery),
        2 => Just(NotificationKind::ChannelRecovery),
        1 => Just(NotificationKind::Combined),
        1 => Just(NotificationKind::Summary),
        1 => Just(NotificationKind::Test),
    ]
}

fn severity_strategy() -> impl Strategy<Value = Severity> {
    prop_oneof![
        Just(Severity::Info),
        Just(Severity::Warning),
        Just(Severity::ActionRequired)
    ]
}

fn state_strategy() -> impl Strategy<Value = St> {
    prop_oneof![
        4 => Just(St::Queued),
        2 => Just(St::InFlight),
        1 => Just(St::RetryLater),
        1 => Just(St::RetryNow),
        1 => Just(St::RetryPast),
        1 => Just(St::Delivered),
        1 => Just(St::Withdrawn),
    ]
}

fn spec_strategy() -> impl Strategy<Value = Spec> {
    // A narrow range of ages so equal creation times are common.
    (
        kind_strategy(),
        severity_strategy(),
        0i64..12,
        state_strategy(),
    )
        .prop_map(|(kind, severity, age, state)| Spec {
            kind,
            severity,
            age,
            state,
        })
}

fn individual(n: &Notification) -> bool {
    n.severity == Severity::ActionRequired || is_recovery(n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Backlog order is the independent model's order, whatever order the notifications come in.
    #[test]
    fn order_is_total_and_independent_of_input_order(
        specs in prop::collection::vec(spec_strategy(), 0..40),
        shuffle in any::<u64>(),
    ) {
        let built = build(&specs, &[]);
        let all: Vec<&Notification> = built.state.notifications.values().collect();
        let expected = model_order(&built.state, all.clone());

        let mut forward = all.clone();
        queue::order(&mut forward);
        prop_assert_eq!(ids_of(&forward), expected.clone());

        let mut scrambled = all;
        // A cheap deterministic scramble.
        let len = scrambled.len();
        if len > 1 {
            for i in 0..len {
                let j = (shuffle as usize).wrapping_mul(i + 7).wrapping_add(i * 13) % len;
                scrambled.swap(i, j);
            }
        }
        queue::order(&mut scrambled);
        prop_assert_eq!(ids_of(&scrambled), expected);
    }

    /// `due` is exactly the open, not-waiting notifications, in backlog order; the channel
    /// recovery notice is first and severity never increases down the list.
    #[test]
    fn due_is_the_open_ready_set_in_backlog_order(
        specs in prop::collection::vec(spec_strategy(), 0..40),
    ) {
        let built = build(&specs, &[]);
        let due = queue::due(&built.state, NOW);
        let ready: Vec<&Notification> = built
            .state
            .notifications
            .values()
            .filter(|n| match n.state {
                NotificationState::Queued => n.next_attempt_at.is_none_or(|at| at <= NOW),
                NotificationState::InFlight => true,
                _ => false,
            })
            .collect();
        prop_assert_eq!(ids_of(&due), model_order(&built.state, ready));

        let recoveries = due.iter().take_while(|n| is_recovery(n)).count();
        prop_assert!(due.iter().skip(recoveries).all(|n| !is_recovery(n)));
        for pair in due.windows(2).filter(|p| !is_recovery(p[0]) && !is_recovery(p[1])) {
            prop_assert!(pair[0].severity >= pair[1].severity);
            if pair[0].severity == pair[1].severity {
                prop_assert!(pair[0].created_at >= pair[1].created_at);
            }
        }
    }

    /// The plan never exceeds the minute's allowance, never loses or doubles a due notification,
    /// never combines an Action-required one and keeps backlog order.
    #[test]
    fn the_plan_respects_the_rate_and_never_combines_action_required(
        specs in prop::collection::vec(spec_strategy(), 0..40),
        recent in prop::collection::vec(1i64..70, 0..14),
    ) {
        let built = build(&specs, &recent);
        let steps = queue::plan_sends(&built.state, NOW);
        let due = queue::due(&built.state, NOW);
        let used = recent.iter().filter(|s| **s < 60).count();
        let remaining = (RATE_PER_MINUTE as usize).saturating_sub(used);
        prop_assert_eq!(queue::rate_remaining(&built.state, NOW), remaining);

        // Allowance.
        prop_assert!(steps.len() <= remaining);
        prop_assert_eq!(steps.is_empty(), remaining == 0 || due.is_empty());

        let due_ids: HashSet<_> = ids_of(&due).into_iter().collect();
        let mut seen = HashSet::new();
        let mut sends = Vec::new();
        for step in &steps {
            match step {
                Step::Send(id) => {
                    prop_assert!(due_ids.contains(id));
                    prop_assert!(seen.insert(*id), "listed twice");
                    sends.push(*id);
                }
                Step::Combine(ids) => {
                    prop_assert!(ids.len() >= 2);
                    for id in ids {
                        prop_assert!(due_ids.contains(id));
                        prop_assert!(seen.insert(*id), "listed twice");
                        let n = &built.state.notifications[id];
                        prop_assert!(!individual(n), "an individual notification was combined");
                    }
                }
            }
        }
        // The combined message is the last step, if any.
        prop_assert!(steps.iter().rev().skip(1).all(|s| matches!(s, Step::Send(_))));

        // Sends keep backlog order.
        let due_order = ids_of(&due);
        let positions: Vec<usize> = sends
            .iter()
            .map(|id| due_order.iter().position(|d| d == id).unwrap())
            .collect();
        prop_assert!(positions.windows(2).all(|w| w[0] < w[1]));

        let individuals = due.iter().filter(|n| individual(n)).count();
        if remaining > 0 && due.len() <= remaining {
            // Room for all: every one is sent on its own, in order.
            prop_assert_eq!(sends, due_order);
            prop_assert!(steps.iter().all(|s| matches!(s, Step::Send(_))));
        } else if remaining > 0 {
            prop_assert_eq!(steps.len(), remaining, "the whole allowance is used");
            if individuals >= remaining {
                // Only individuals go, the most important first; nothing is combined.
                prop_assert!(steps.iter().all(|s| matches!(s, Step::Send(_))));
                prop_assert!(sends.iter().all(|id| individual(&built.state.notifications[id])));
            } else {
                // Every individual goes, and every other due one is sent or combined.
                prop_assert!(due.iter().filter(|n| individual(n)).all(|n| seen.contains(&n.notification_id)));
                prop_assert_eq!(seen.len(), due.len());
            }
        }
    }

    /// The queue bound: only the oldest queued Info is ever dropped, and only the excess.
    #[test]
    fn overflow_drops_only_the_oldest_info_and_only_the_excess(
        specs in prop::collection::vec(
            (severity_strategy(), 0i64..2000, prop_oneof![
                6 => Just(St::Queued), 1 => Just(St::InFlight), 1 => Just(St::Delivered)
            ]),
            0..(QUEUE_CAP + 80),
        ),
    ) {
        let specs: Vec<Spec> = specs
            .into_iter()
            .map(|(severity, age, state)| Spec { kind: NotificationKind::Alert, severity, age, state })
            .collect();
        let built = build(&specs, &[]);
        let state = &built.state;
        let victims = queue::overflow_victims(state);

        let open = state.notifications.values().filter(|n| n.state.is_open()).count();
        let excess = open.saturating_sub(QUEUE_CAP);
        let mut queued_info: Vec<&Notification> = state
            .notifications
            .values()
            .filter(|n| n.state == NotificationState::Queued && n.severity == Severity::Info)
            .collect();
        queued_info.sort_by_key(|n| (n.created_at, n.notification_id));

        prop_assert_eq!(victims.len(), excess.min(queued_info.len()));
        let unique: HashSet<_> = victims.iter().collect();
        prop_assert_eq!(unique.len(), victims.len());
        for id in &victims {
            let n = &state.notifications[id];
            prop_assert_eq!(n.severity, Severity::Info);
            prop_assert_eq!(&n.state, &NotificationState::Queued);
        }
        // They are the oldest Info of all, as a set.
        let oldest: HashSet<_> = queued_info.iter().take(victims.len()).map(|n| n.notification_id).collect();
        prop_assert_eq!(victims.iter().copied().collect::<HashSet<_>>(), oldest);
        if open <= QUEUE_CAP {
            prop_assert!(victims.is_empty());
        }
        // When there is enough Info to drop, the bound holds afterwards.
        if excess <= queued_info.len() {
            prop_assert!(open - victims.len() <= QUEUE_CAP);
        }
    }

    /// Reminders and retries never make a notification due before its time.
    #[test]
    fn a_waiting_notification_is_never_due_before_its_time(
        specs in prop::collection::vec(spec_strategy(), 1..20),
        wait in 0i64..120,
    ) {
        let built = build(&specs, &[]);
        let earlier = NOW - TimeDuration::seconds(wait);
        for n in queue::due(&built.state, earlier) {
            if n.state == NotificationState::Queued {
                prop_assert!(n.next_attempt_at.is_none_or(|at| at <= earlier));
            }
        }
    }
}

#[test]
fn the_backoff_schedule_is_the_contract() {
    let secs = |n: u32| queue::backoff(n).as_secs();
    assert_eq!(
        [
            secs(1),
            secs(2),
            secs(3),
            secs(4),
            secs(5),
            secs(6),
            secs(50)
        ],
        [30, 60, 120, 300, 600, 600, 600]
    );
    assert_eq!(queue::backoff(0), Duration::from_secs(30));
}
