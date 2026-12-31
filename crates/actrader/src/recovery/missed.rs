//! Missed candle closes and skipped/aggregate records (research R9).
//!
//! Pure: from the last cycle that ran, the moment recovery completes and the interval, this lists
//! every candle close the Instance could not decide on and plans its records: the first
//! [`INDIVIDUAL_LIMIT`] one by one, the remainder as a single `skipped_aggregate` (data-model.md
//! §7). Record ids derive from the Instance and the close time, so a rerun plans the same ids.

use std::time::Duration;

use time::OffsetDateTime;

use crate::audit::cycle::skipped_cycle_record_id;
use crate::audit::record::{OfflineReason, SkipReason, SkippedAggregate};
use crate::domain::interval::Interval;
use crate::ids::InstanceId;

/// Skipped cycles written one record each; the rest become one aggregate (data-model.md §7,
/// spec FR-016: seven days on a five-minute interval).
pub const INDIVIDUAL_LIMIT: u64 = 288;

const NANOS_PER_SEC: i128 = 1_000_000_000;

/// The closes `first + n * span`, `n < count`: candle closes are aligned to multiples of the
/// interval since the Unix epoch, in whole-nanosecond arithmetic so nothing is rounded.
struct Closes {
    first_ns: i128,
    span_ns: i128,
    count: u64,
}

impl Closes {
    fn new(
        last_cycle_close: OffsetDateTime,
        until: OffsetDateTime,
        interval: Interval,
        grace: Duration,
    ) -> Self {
        let span_ns = i128::from(interval.duration().as_secs()) * NANOS_PER_SEC;
        let first_ns = (last_cycle_close.unix_timestamp_nanos().div_euclid(span_ns) + 1) * span_ns;
        // A close is missed when `close + grace < until`: n * span < until - grace - first.
        let room = until.unix_timestamp_nanos() - grace.as_nanos() as i128 - first_ns;
        let count = if room <= 0 {
            0
        } else {
            u64::try_from((room - 1) / span_ns + 1).unwrap_or(0)
        };
        let closes = Self {
            first_ns,
            span_ns,
            count,
        };
        // An unrepresentable last close (year 9999) yields no closes rather than a wrong list.
        match count.checked_sub(1) {
            Some(last) if closes.at(last).is_none() => Self { count: 0, ..closes },
            _ => closes,
        }
    }

    fn at(&self, index: u64) -> Option<OffsetDateTime> {
        OffsetDateTime::from_unix_timestamp_nanos(self.first_ns + i128::from(index) * self.span_ns)
            .ok()
    }
}

/// Every candle close after `last_cycle_close` whose close time plus `grace` is before `until`
/// (the moment recovery completes), oldest first. A close whose cycle can still start within
/// `grace` of `until` is not missed: it runs. Pass the 004 `CANDLE_GRACE`
/// (`audit::cycle::LATE_AFTER`) as `grace`.
pub fn missed_closes(
    last_cycle_close: OffsetDateTime,
    until: OffsetDateTime,
    interval: Interval,
    grace: Duration,
) -> Vec<OffsetDateTime> {
    let closes = Closes::new(last_cycle_close, until, interval, grace);
    (0..closes.count).filter_map(|i| closes.at(i)).collect()
}

/// How many closes [`missed_closes`] lists, without listing them.
pub fn missed_count(
    last_cycle_close: OffsetDateTime,
    until: OffsetDateTime,
    interval: Interval,
    grace: Duration,
) -> u64 {
    Closes::new(last_cycle_close, until, interval, grace).count
}

/// The offline period a skipped close fell in, as far as its reason is concerned (data-model.md
/// §6 `Offline Period`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineSpan {
    /// The reason of the period as a whole.
    pub reason: OfflineReason,
    /// When the machine woke, for an `asleep_or_suspended` period: closes from then on, until
    /// recovery starts, were missed for want of a connection.
    pub woke_at: Option<OffsetDateTime>,
    /// When this recovery began: closes from then on fell during recovery.
    pub recovery_started_at: OffsetDateTime,
}

/// Why the cycle of the candle that closed at `close_time` was skipped (data-model.md §6 combined
/// case, §7 `skip_reason`): `recovery_in_progress` once recovery has begun; before that the
/// period's own reason, where a sleep is followed by `no_connectivity` after the wake.
pub fn skip_reason(close_time: OffsetDateTime, span: &OfflineSpan) -> SkipReason {
    if close_time >= span.recovery_started_at {
        return SkipReason::RecoveryInProgress;
    }
    match span.reason {
        OfflineReason::InstanceNotRunning | OfflineReason::StoppedNormally => {
            SkipReason::InstanceNotRunning
        }
        OfflineReason::NoConnectivity => SkipReason::NoConnectivity,
        OfflineReason::AsleepOrSuspended => match span.woke_at {
            Some(woke_at) if close_time >= woke_at => SkipReason::NoConnectivity,
            _ => SkipReason::AsleepOrSuspended,
        },
    }
}

/// One skipped cycle to record on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedClose {
    pub close_time: OffsetDateTime,
    pub reason: SkipReason,
    /// `skipped_cycle_record_id(instance, close_time)`: the same on every rerun.
    pub record_id: InstanceId,
}

/// The records a recovery writes for the cycles it missed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedPlan {
    /// The first [`INDIVIDUAL_LIMIT`] missed closes, oldest first.
    pub individual: Vec<MissedClose>,
    /// The closes past the limit as one entry, carrying the reason of its first close.
    pub aggregate: Option<SkippedAggregate>,
    /// Every missed close, individual or aggregated (`Offline Period.missed_cycles`).
    pub total: u64,
    pub first: Option<OffsetDateTime>,
    pub last: Option<OffsetDateTime>,
}

/// Plan the skipped-cycle records of `instance_id` for the closes after `last_cycle_close` that
/// recovery, completing at `until`, can no longer run.
pub fn plan(
    instance_id: &InstanceId,
    last_cycle_close: OffsetDateTime,
    until: OffsetDateTime,
    interval: Interval,
    grace: Duration,
    span: &OfflineSpan,
) -> MissedPlan {
    let closes = Closes::new(last_cycle_close, until, interval, grace);
    let total = closes.count;
    let individual = (0..total.min(INDIVIDUAL_LIMIT))
        .filter_map(|i| closes.at(i))
        .map(|close_time| MissedClose {
            close_time,
            reason: skip_reason(close_time, span),
            record_id: skipped_cycle_record_id(instance_id, close_time),
        })
        .collect();
    let aggregate = (total > INDIVIDUAL_LIMIT)
        .then(|| {
            let first_close = closes.at(INDIVIDUAL_LIMIT)?;
            Some(SkippedAggregate {
                count: total - INDIVIDUAL_LIMIT,
                first_close,
                last_close: closes.at(total - 1)?,
                reason: skip_reason(first_close, span),
            })
        })
        .flatten();
    MissedPlan {
        individual,
        aggregate,
        total,
        first: total.checked_sub(1).and_then(|_| closes.at(0)),
        last: total.checked_sub(1).and_then(|last| closes.at(last)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use proptest::prelude::*;
    use time::macros::datetime;

    const GRACE: Duration = Duration::from_secs(10);

    fn span(reason: OfflineReason, recovery_started_at: OffsetDateTime) -> OfflineSpan {
        OfflineSpan {
            reason,
            woke_at: None,
            recovery_started_at,
        }
    }

    #[test]
    fn lists_each_close_after_the_last_cycle_up_to_grace() {
        let last = datetime!(2026-12-20 12:00:00 UTC);
        let until = datetime!(2026-12-20 12:20:11 UTC);
        let got = missed_closes(last, until, Interval::M5, GRACE);
        assert_eq!(
            got,
            [
                datetime!(2026-12-20 12:05:00 UTC),
                datetime!(2026-12-20 12:10:00 UTC),
                datetime!(2026-12-20 12:15:00 UTC),
                datetime!(2026-12-20 12:20:00 UTC),
            ]
        );
    }

    #[test]
    fn a_close_within_grace_of_completion_still_runs() {
        let last = datetime!(2026-12-20 12:00:00 UTC);
        // 12:20:00 + 10 s is not before 12:20:10: that cycle can still start.
        let until = datetime!(2026-12-20 12:20:10 UTC);
        let got = missed_closes(last, until, Interval::M5, GRACE);
        assert_eq!(got.last(), Some(&datetime!(2026-12-20 12:15:00 UTC)));
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn the_last_close_itself_is_not_missed_and_off_boundary_starts_round_up() {
        let until = datetime!(2026-12-20 12:30:00 UTC);
        let on = datetime!(2026-12-20 12:05:00 UTC);
        assert_eq!(
            missed_closes(on, until, Interval::M5, GRACE)[0],
            datetime!(2026-12-20 12:10:00 UTC)
        );
        let off = datetime!(2026-12-20 12:05:00.5 UTC);
        assert_eq!(
            missed_closes(off, until, Interval::M5, GRACE)[0],
            datetime!(2026-12-20 12:10:00 UTC)
        );
    }

    #[test]
    fn nothing_is_missed_when_recovery_completes_before_the_next_close() {
        let last = datetime!(2026-12-20 12:00:00 UTC);
        assert!(
            missed_closes(
                last,
                datetime!(2026-12-20 12:04:00 UTC),
                Interval::M5,
                GRACE
            )
            .is_empty()
        );
        // Completion before the last close (clock stepped back): nothing, not an underflow.
        assert!(
            missed_closes(
                last,
                datetime!(2026-12-20 11:00:00 UTC),
                Interval::M5,
                GRACE
            )
            .is_empty()
        );
        assert_eq!(
            missed_count(
                last,
                datetime!(2026-12-20 12:04:00 UTC),
                Interval::M5,
                GRACE
            ),
            0
        );
    }

    #[test]
    fn closes_align_to_every_interval() {
        let last = datetime!(2026-12-20 00:00:00 UTC);
        let until = datetime!(2026-12-21 00:00:11 UTC);
        for (interval, per_day) in [
            (Interval::M5, 288),
            (Interval::M15, 96),
            (Interval::M30, 48),
            (Interval::H1, 24),
            (Interval::H4, 6),
            (Interval::D1, 1),
        ] {
            assert_eq!(missed_count(last, until, interval, GRACE), per_day);
        }
    }

    #[test]
    fn reasons_follow_the_period_and_its_boundaries() {
        let recovery = datetime!(2026-12-20 13:00:00 UTC);
        let before = datetime!(2026-12-20 12:30:00 UTC);
        let not_running = span(OfflineReason::InstanceNotRunning, recovery);
        assert_eq!(
            skip_reason(before, &not_running),
            SkipReason::InstanceNotRunning
        );
        assert_eq!(
            skip_reason(recovery, &not_running),
            SkipReason::RecoveryInProgress
        );
        assert_eq!(
            skip_reason(before, &span(OfflineReason::StoppedNormally, recovery)),
            SkipReason::InstanceNotRunning
        );
        assert_eq!(
            skip_reason(before, &span(OfflineReason::NoConnectivity, recovery)),
            SkipReason::NoConnectivity
        );
        let asleep = OfflineSpan {
            woke_at: Some(datetime!(2026-12-20 12:45:00 UTC)),
            ..span(OfflineReason::AsleepOrSuspended, recovery)
        };
        assert_eq!(skip_reason(before, &asleep), SkipReason::AsleepOrSuspended);
        assert_eq!(
            skip_reason(datetime!(2026-12-20 12:45:00 UTC), &asleep),
            SkipReason::NoConnectivity
        );
        assert_eq!(
            skip_reason(recovery, &asleep),
            SkipReason::RecoveryInProgress
        );
        // Asleep with no wake time known: still the sleep.
        assert_eq!(
            skip_reason(before, &span(OfflineReason::AsleepOrSuspended, recovery)),
            SkipReason::AsleepOrSuspended
        );
    }

    fn instance() -> InstanceId {
        SequenceIdGenerator::new().next_id()
    }

    #[test]
    fn seven_days_on_five_minutes_is_288_records_and_an_aggregate_of_the_rest() {
        let last = datetime!(2026-12-01 00:00:00 UTC);
        let until = last + time::Duration::days(7) + time::Duration::seconds(11);
        let recovery = until - time::Duration::seconds(30);
        let plan = plan(
            &instance(),
            last,
            until,
            Interval::M5,
            GRACE,
            &span(OfflineReason::InstanceNotRunning, recovery),
        );
        assert_eq!(plan.total, 7 * 288);
        assert_eq!(plan.individual.len(), 288);
        let aggregate = plan.aggregate.as_ref().unwrap();
        assert_eq!(aggregate.count, 6 * 288);
        assert_eq!(
            aggregate.first_close,
            last + time::Duration::days(1) + time::Duration::minutes(5)
        );
        assert_eq!(aggregate.last_close, last + time::Duration::days(7));
        assert_eq!(aggregate.reason, SkipReason::InstanceNotRunning);
        assert_eq!(plan.first, Some(last + time::Duration::minutes(5)));
        assert_eq!(plan.last, Some(aggregate.last_close));
        assert_eq!(plan.individual[0].close_time, plan.first.unwrap());
        assert_eq!(
            plan.individual[287].close_time,
            last + time::Duration::days(1)
        );
    }

    #[test]
    fn exactly_the_limit_has_no_aggregate() {
        let last = datetime!(2026-12-01 00:00:00 UTC);
        let until = last + time::Duration::days(1) + time::Duration::seconds(11);
        let recovery = until + time::Duration::hours(1);
        let plan = plan(
            &instance(),
            last,
            until,
            Interval::M5,
            GRACE,
            &span(OfflineReason::NoConnectivity, recovery),
        );
        assert_eq!((plan.total, plan.individual.len()), (288, 288));
        assert!(plan.aggregate.is_none());
    }

    #[test]
    fn an_empty_plan_has_no_bounds() {
        let last = datetime!(2026-12-01 00:00:00 UTC);
        let plan = plan(
            &instance(),
            last,
            last + time::Duration::minutes(1),
            Interval::M5,
            GRACE,
            &span(OfflineReason::InstanceNotRunning, last),
        );
        assert_eq!(plan.total, 0);
        assert!(plan.individual.is_empty() && plan.aggregate.is_none());
        assert_eq!((plan.first, plan.last), (None, None));
    }

    #[test]
    fn ids_are_derived_so_a_rerun_plans_the_same_records() {
        let id = instance();
        let last = datetime!(2026-12-01 00:00:00 UTC);
        let until = last + time::Duration::hours(2);
        let s = span(OfflineReason::InstanceNotRunning, until);
        let a = plan(&id, last, until, Interval::M5, GRACE, &s);
        let b = plan(&id, last, until, Interval::M5, GRACE, &s);
        assert_eq!(a, b);
        let ids: std::collections::BTreeSet<_> = a.individual.iter().map(|m| m.record_id).collect();
        assert_eq!(ids.len(), a.individual.len());
        for missed in &a.individual {
            assert_eq!(
                missed.record_id,
                skipped_cycle_record_id(&id, missed.close_time)
            );
        }
        // A longer wait extends the plan without renaming what was already planned.
        let longer = plan(
            &id,
            last,
            until + time::Duration::hours(1),
            Interval::M5,
            GRACE,
            &s,
        );
        assert_eq!(longer.individual[..a.individual.len()], a.individual[..]);
    }

    #[test]
    fn closes_during_recovery_are_skipped_as_recovery_in_progress() {
        let id = instance();
        let last = datetime!(2026-12-01 00:00:00 UTC);
        let recovery = datetime!(2026-12-01 00:12:00 UTC);
        let until = datetime!(2026-12-01 00:25:00 UTC);
        let p = plan(
            &id,
            last,
            until,
            Interval::M5,
            GRACE,
            &span(OfflineReason::InstanceNotRunning, recovery),
        );
        let reasons: Vec<_> = p.individual.iter().map(|m| m.reason).collect();
        assert_eq!(
            reasons,
            [
                SkipReason::InstanceNotRunning,
                SkipReason::InstanceNotRunning,
                SkipReason::RecoveryInProgress,
                SkipReason::RecoveryInProgress,
            ]
        );
    }

    fn interval_strategy() -> impl Strategy<Value = Interval> {
        prop::sample::select(Interval::ALL.to_vec())
    }

    proptest! {
        /// The count is the floor arithmetic of the definition: boundaries `m * span` with
        /// `last < m * span` and `m * span + grace < until`.
        #[test]
        fn count_is_the_floor_arithmetic(
            interval in interval_strategy(),
            last in 1_500_000_000i64..2_000_000_000,
            wait in 0i64..40_000_000,
            grace in 0u64..600,
        ) {
            let span = interval.duration().as_secs() as i64;
            let until_s = last + wait;
            let last_t = OffsetDateTime::from_unix_timestamp(last).unwrap();
            let until_t = OffsetDateTime::from_unix_timestamp(until_s).unwrap();
            let g = Duration::from_secs(grace);

            // Largest m with m * span < until - grace, minus the largest m with m * span <= last.
            let high = until_s - grace as i64;
            let top = (high - 1).div_euclid(span);
            let expected = (top - last.div_euclid(span)).max(0) as u64;
            prop_assert_eq!(missed_count(last_t, until_t, interval, g), expected);

            // Listing agrees: strictly increasing by one interval, all after `last`, all past grace
            // before `until`, and the next boundary is not.
            let listed = missed_closes(last_t, until_t, interval, g);
            prop_assert_eq!(listed.len() as u64, expected);
            for pair in listed.windows(2) {
                prop_assert_eq!((pair[1] - pair[0]).whole_seconds(), span);
            }
            if let (Some(first), Some(last_close)) = (listed.first(), listed.last()) {
                prop_assert!(*first > last_t && first.unix_timestamp() % span == 0);
                prop_assert!(last_close.unix_timestamp() + (grace as i64) < until_s);
                prop_assert!(last_close.unix_timestamp() + span + (grace as i64) >= until_s);
            }
        }

        /// A plan accounts for every close exactly once, individually up to the limit.
        #[test]
        fn plan_counts_are_exact(
            interval in interval_strategy(),
            last in 1_500_000_000i64..2_000_000_000,
            wait in 0i64..4_000_000,
            recovery_offset in 0i64..4_000_000,
        ) {
            let last_t = OffsetDateTime::from_unix_timestamp(last).unwrap();
            let until_t = OffsetDateTime::from_unix_timestamp(last + wait).unwrap();
            let recovery = OffsetDateTime::from_unix_timestamp(last + recovery_offset).unwrap();
            let id = instance();
            let s = span(OfflineReason::InstanceNotRunning, recovery);
            let p = plan(&id, last_t, until_t, interval, GRACE, &s);
            let total = missed_count(last_t, until_t, interval, GRACE);
            prop_assert_eq!(p.total, total);
            prop_assert_eq!(p.individual.len() as u64, total.min(INDIVIDUAL_LIMIT));
            let aggregated = p.aggregate.as_ref().map_or(0, |a| a.count);
            prop_assert_eq!(p.individual.len() as u64 + aggregated, total);
            prop_assert_eq!(p.aggregate.is_some(), total > INDIVIDUAL_LIMIT);
            prop_assert_eq!(p.first.is_some(), total > 0);
            prop_assert_eq!(p.first.is_some(), p.last.is_some());
            // Idempotent: the same inputs plan the same ids.
            prop_assert_eq!(&p, &plan(&id, last_t, until_t, interval, GRACE, &s));
            let ids: std::collections::BTreeSet<_> =
                p.individual.iter().map(|m| m.record_id).collect();
            prop_assert_eq!(ids.len(), p.individual.len());
            if let Some(a) = &p.aggregate {
                prop_assert!(a.first_close <= a.last_close);
                prop_assert_eq!(Some(a.last_close), p.last);
                prop_assert!(p.individual.last().unwrap().close_time < a.first_close);
            }
        }
    }
}
