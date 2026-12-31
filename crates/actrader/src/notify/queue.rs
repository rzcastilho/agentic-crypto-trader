//! The pure scheduler (research R9): given the account fold and the time, decide what to queue,
//! withdraw, drop and send. It performs no I/O and holds no clock, so every rule is tested with
//! plain values.

use std::time::Duration;

use time::OffsetDateTime;

use super::{BACKOFF, QUEUE_CAP, RATE_PER_MINUTE};
use crate::alerts::fold::{
    AccountState, Alert, AttemptOutcome, Notification, NotificationKind, NotificationState,
};
use crate::alerts::thresholds::{GIVE_UP_AFTER, REMINDER_EVERY};
use crate::alerts::{AlertId, AlertType, NotificationId, Severity};

/// Wait after the `failed`-th failed attempt (1-based): 30 s, 1, 2, 5, then every 10 minutes.
pub fn backoff(failed: u32) -> Duration {
    let index = failed.saturating_sub(1) as usize;
    BACKOFF[index.min(BACKOFF.len() - 1)]
}

/// Backlog order (FR-007): the channel-recovery notice first, then severity descending, then
/// newest first.
pub fn order(items: &mut [&Notification]) {
    items.sort_by(|a, b| {
        let first = |n: &Notification| n.kind == NotificationKind::ChannelRecovery;
        first(b)
            .cmp(&first(a))
            .then(b.severity.cmp(&a.severity))
            .then(b.created_at.cmp(&a.created_at))
            .then(b.notification_id.cmp(&a.notification_id))
    });
}

/// The notifications to attempt now, in backlog order. A notification still `InFlight` when the
/// sender looks is an orphan of a previous sender: it is repeated once (FR-038).
pub fn due(state: &AccountState, now: OffsetDateTime) -> Vec<&Notification> {
    let mut due: Vec<&Notification> = state
        .notifications
        .values()
        .filter(|n| match n.state {
            NotificationState::Queued => n.next_attempt_at.is_none_or(|at| at <= now),
            NotificationState::InFlight => true,
            _ => false,
        })
        .collect();
    order(&mut due);
    due
}

/// How many more attempts may start in the minute that ends at `now` (FR-023).
pub fn rate_remaining(state: &AccountState, now: OffsetDateTime) -> usize {
    let from = now - time::Duration::minutes(1);
    let used = state
        .notifications
        .values()
        .flat_map(|n| &n.attempts)
        .filter(|a| a.started_at > from)
        .count();
    (RATE_PER_MINUTE as usize).saturating_sub(used)
}

/// What to do with the notifications that are due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Send(NotificationId),
    /// Too many for the minute: these (never Action-required) go out as one message.
    Combine(Vec<NotificationId>),
}

fn individual(n: &Notification) -> bool {
    n.severity == Severity::ActionRequired || n.kind == NotificationKind::ChannelRecovery
}

/// Pick what to send now under the rate limit. Action-required notifications are never combined,
/// only delayed until the minute rolls over.
pub fn plan_sends(state: &AccountState, now: OffsetDateTime) -> Vec<Step> {
    let due = due(state, now);
    let remaining = rate_remaining(state, now);
    if remaining == 0 || due.is_empty() {
        return Vec::new();
    }
    if due.len() <= remaining {
        return due.iter().map(|n| Step::Send(n.notification_id)).collect();
    }
    let (first, rest): (Vec<_>, Vec<_>) = due.into_iter().partition(|n| individual(n));
    let mut steps: Vec<Step> = first
        .iter()
        .take(remaining)
        .map(|n| Step::Send(n.notification_id))
        .collect();
    let slots = remaining.saturating_sub(steps.len());
    if slots == 0 {
        return steps;
    }
    if rest.len() <= slots {
        steps.extend(rest.iter().map(|n| Step::Send(n.notification_id)));
    } else {
        let singles = slots - 1;
        steps.extend(
            rest.iter()
                .take(singles)
                .map(|n| Step::Send(n.notification_id)),
        );
        steps.push(Step::Combine(
            rest.iter()
                .skip(singles)
                .map(|n| n.notification_id)
                .collect(),
        ));
    }
    steps
}

/// Open notifications to drop so the queue holds at most [`QUEUE_CAP`]: the oldest Info first;
/// nothing else is ever dropped.
pub fn overflow_victims(state: &AccountState) -> Vec<NotificationId> {
    let open = state
        .notifications
        .values()
        .filter(|n| n.state.is_open())
        .count();
    let excess = open.saturating_sub(QUEUE_CAP);
    if excess == 0 {
        return Vec::new();
    }
    let mut info: Vec<&Notification> = state
        .notifications
        .values()
        .filter(|n| n.state == NotificationState::Queued && n.severity == Severity::Info)
        .collect();
    info.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then(a.notification_id.cmp(&b.notification_id))
    });
    info.into_iter()
        .take(excess)
        .map(|n| n.notification_id)
        .collect()
}

/// Past the 24-hour give-up (FR-018): measured on wall-clock time since the notification was
/// created.
pub fn gave_up(n: &Notification, now: OffsetDateTime) -> bool {
    now - n.created_at >= GIVE_UP_AFTER
}

fn own<'a>(
    state: &'a AccountState,
    alert: &'a Alert,
    kinds: &'a [NotificationKind],
) -> impl Iterator<Item = &'a Notification> {
    state
        .notifications
        .values()
        .filter(move |n| n.alert_id == Some(alert.alert_id) && kinds.contains(&n.kind))
}

/// Alerts whose own notification was never queued: at or above `min`, still active (or a point
/// event), raised within the give-up window. Channel failures are reported by the channel-recovery
/// notice instead.
pub fn alerts_to_queue(state: &AccountState, now: OffsetDateTime, min: Severity) -> Vec<&Alert> {
    let mut alerts: Vec<&Alert> = state
        .alerts_in_order()
        .into_iter()
        .filter(|a| a.severity >= min)
        .filter(|a| a.key.alert_type != AlertType::ChannelFailure)
        .filter(|a| a.key.alert_type != AlertType::DailySummary)
        .filter(|a| a.is_active() || a.key.alert_type.is_point_event())
        .filter(|a| now - a.raised_at < GIVE_UP_AFTER)
        .filter(|a| own(state, a, &[NotificationKind::Alert]).next().is_none())
        .collect();
    alerts.sort_by_key(|a| a.seq);
    alerts
}

/// Open notifications of alerts that cleared before they were sent: withdrawn, no recovery notice.
pub fn withdraw_cleared(state: &AccountState) -> Vec<NotificationId> {
    state
        .notifications
        .values()
        .filter(|n| n.state == NotificationState::Queued)
        .filter(|n| matches!(n.kind, NotificationKind::Alert | NotificationKind::Reminder))
        .filter(|n| {
            n.alert_id
                .and_then(|id| state.alerts.get(&id))
                .is_some_and(|a| !a.key.alert_type.is_point_event() && !a.is_active())
        })
        .map(|n| n.notification_id)
        .collect()
}

/// Delivered alerts that have since cleared and have no recovery notice yet.
pub fn recoveries_due(state: &AccountState) -> Vec<&Alert> {
    state
        .alerts_in_order()
        .into_iter()
        .filter(|a| !a.is_active() && !a.key.alert_type.is_point_event())
        .filter(|a| a.key.alert_type != AlertType::ChannelFailure)
        .filter(|a| {
            own(state, a, &[NotificationKind::Alert])
                .any(|n| matches!(n.state, NotificationState::Delivered { .. }))
        })
        .filter(|a| {
            own(state, a, &[NotificationKind::Recovery])
                .next()
                .is_none()
        })
        .collect()
}

/// What to do about an Action-required alert's reminder (FR-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderAction {
    pub alert_id: AlertId,
    /// A still-queued older reminder that the new one replaces.
    pub supersede: Vec<NotificationId>,
}

/// Reminders to queue: every 15 minutes for an Action-required alert that is neither
/// acknowledged nor resolved. At most one stays queued per alert.
pub fn reminders_due(state: &AccountState, now: OffsetDateTime) -> Vec<ReminderAction> {
    let kinds = [NotificationKind::Alert, NotificationKind::Reminder];
    let mut out = Vec::new();
    for alert in state.alerts_in_order() {
        if alert.severity != Severity::ActionRequired
            || !alert.is_active()
            || alert.acknowledged_at.is_some()
        {
            continue;
        }
        let Some(last) = own(state, alert, &kinds).map(|n| n.created_at).max() else {
            continue;
        };
        if now - last < time::Duration::try_from(REMINDER_EVERY).expect("15 minutes fits") {
            continue;
        }
        let supersede = own(state, alert, &[NotificationKind::Reminder])
            .filter(|n| n.state == NotificationState::Queued)
            .map(|n| n.notification_id)
            .collect();
        out.push(ReminderAction {
            alert_id: alert.alert_id,
            supersede,
        });
    }
    out
}

/// Queued reminders of alerts that were acknowledged or resolved: they stop.
pub fn reminders_to_withdraw(state: &AccountState) -> Vec<NotificationId> {
    state
        .notifications
        .values()
        .filter(|n| n.kind == NotificationKind::Reminder && n.state == NotificationState::Queued)
        .filter(|n| {
            n.alert_id
                .and_then(|id| state.alerts.get(&id))
                .is_some_and(|a| !a.is_active() || a.acknowledged_at.is_some())
        })
        .map(|n| n.notification_id)
        .collect()
}

/// The start of the current run of failed attempts, `None` when the last attempt was accepted or
/// there was none (data-model.md §8 `unreachable_since`).
pub fn unreachable_since(state: &AccountState) -> Option<OffsetDateTime> {
    let mut attempts: Vec<(OffsetDateTime, bool)> = state
        .notifications
        .values()
        .flat_map(|n| &n.attempts)
        .filter_map(|a| Some((a.finished_at?, a.outcome? == AttemptOutcome::Accepted)))
        .collect();
    attempts.sort_by_key(|(at, _)| *at);
    let mut since = None;
    for (at, ok) in attempts {
        if ok {
            since = None;
        } else if since.is_none() {
            since = Some(at);
        }
    }
    since
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_the_schedule_and_then_repeats() {
        let secs: Vec<u64> = (1..=7).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(secs, [30, 60, 120, 300, 600, 600, 600]);
    }
}
