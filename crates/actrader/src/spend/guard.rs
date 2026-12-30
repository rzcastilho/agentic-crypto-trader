//! The daily-cap and 30-day spend guards (data-model.md §8).
//!
//! The daily-cap guard answers one question before every agent invocation: may this invocation be
//! made? It reads only figures and a clock handed to it, never an agent's output and never the
//! Policy Engine, Approval Gate, Executor or Position Monitor (FR-026).

use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime, UtcOffset};

use super::ledger::SpendLedger;
use super::{CapInForce, Enforcement};

/// What `status` and the pages say while the daily cap holds entries (feature 012, FR-018).
pub const ENTRIES_PAUSED_STATUS: &str =
    "Entries paused: daily AI spend cap reached, resumes at 00:00 UTC";

/// What the Operator can do while the daily cap holds entries.
pub const ENTRIES_PAUSED_WHAT_TO_DO: &str = "Nothing is needed: entries resume by themselves at \
00:00 UTC. The open position keeps its stop and is looked after by the Strategist alone. To \
spend more today, raise the daily AI spend cap on the settings page; it comes into force at the \
next candle close.";

/// Which path an invocation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocationPath {
    /// Part of the entry path: analysts, Strategist for an entry, Risk Manager.
    Entry,
    /// The minimum set that looks after an open position: the Strategist alone.
    MinimumSet,
}

/// What the daily cap allows for the cycle now running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendGuard {
    cap: Option<Decimal>,
    enforced: bool,
    /// The known spend of the UTC day before the cycle began.
    day_spend: Decimal,
    /// Entry invocations are blocked because a usage record could not be written (FR-028).
    blocked: bool,
    reset_at: OffsetDateTime,
}

impl Default for SpendGuard {
    /// A guard that refuses nothing.
    fn default() -> Self {
        Self::unlimited()
    }
}

/// The next 00:00:00 UTC after `now`.
pub fn next_reset(now: OffsetDateTime) -> OffsetDateTime {
    let utc = now.to_offset(UtcOffset::UTC);
    utc.replace_time(time::Time::MIDNIGHT) + Duration::days(1)
}

impl SpendGuard {
    /// A guard with no cap: every invocation may be made.
    pub fn unlimited() -> Self {
        Self {
            cap: None,
            enforced: false,
            day_spend: Decimal::ZERO,
            blocked: false,
            reset_at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    /// The guard at `now` over what `ledger` holds, for `cap` under `enforcement`.
    pub fn new(
        cap: Option<&CapInForce>,
        enforcement: &Enforcement,
        ledger: &SpendLedger,
        now: OffsetDateTime,
    ) -> Self {
        Self {
            cap: cap.map(|cap| cap.value),
            enforced: *enforcement != Enforcement::NotEnforced,
            day_spend: ledger.day(now).known_sum,
            blocked: ledger.entry_invocations_blocked,
            reset_at: next_reset(now),
        }
    }

    /// The cap, when one is in force.
    pub fn cap(&self) -> Option<Decimal> {
        self.cap
    }

    /// The next 00:00 UTC, when the cap clears by itself.
    pub fn reset_at(&self) -> OffsetDateTime {
        self.reset_at
    }

    /// The known spend of the UTC day with `cycle_spend` of the running cycle counted in.
    pub fn day_spend(&self, cycle_spend: Decimal) -> Decimal {
        self.day_spend + cycle_spend
    }

    /// Whether the day's known spend, with `cycle_spend` of the running cycle, is at or above the
    /// cap (`>=`: spending exactly the cap reaches it). Never reached when no cap is enforced.
    pub fn cap_reached(&self, cycle_spend: Decimal) -> bool {
        self.enforced
            && self
                .cap
                .is_some_and(|cap| self.day_spend(cycle_spend) >= cap)
    }

    /// Whether entry invocations are blocked because a usage record could not be written.
    pub fn blocked(&self) -> bool {
        self.blocked
    }

    /// Whether entry-path invocations are refused at this point: the cap is reached, or usage
    /// could not be recorded.
    pub fn entries_refused(&self, cycle_spend: Decimal) -> bool {
        self.blocked || self.cap_reached(cycle_spend)
    }

    /// Whether an invocation of `path` may be made. The minimum set is never refused.
    pub fn may_invoke(&self, path: InvocationPath, cycle_spend: Decimal) -> bool {
        match path {
            InvocationPath::MinimumSet => true,
            InvocationPath::Entry => !self.entries_refused(cycle_spend),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn guard(cap: &str, spent: &str) -> SpendGuard {
        SpendGuard {
            cap: Some(dec(cap)),
            enforced: true,
            day_spend: dec(spent),
            blocked: false,
            reset_at: datetime!(2026-12-21 00:00:00 UTC),
        }
    }

    #[test]
    fn spending_exactly_the_cap_reaches_it() {
        let guard = guard("3.00", "2.95");
        assert!(guard.may_invoke(InvocationPath::Entry, dec("0.04")));
        assert!(!guard.may_invoke(InvocationPath::Entry, dec("0.05")));
        assert!(!guard.may_invoke(InvocationPath::Entry, dec("0.07")));
    }

    #[test]
    fn the_minimum_set_is_never_refused() {
        let guard = guard("3.00", "3.50");
        assert!(guard.cap_reached(Decimal::ZERO));
        assert!(guard.may_invoke(InvocationPath::MinimumSet, dec("9")));
    }

    #[test]
    fn a_cap_that_is_not_enforced_or_absent_refuses_nothing() {
        let mut open = guard("3.00", "9");
        open.enforced = false;
        assert!(open.may_invoke(InvocationPath::Entry, dec("9")));
        assert!(SpendGuard::unlimited().may_invoke(InvocationPath::Entry, dec("99")));
    }

    #[test]
    fn unwritable_usage_blocks_entry_invocations_only() {
        let mut blocked = guard("3.00", "0");
        blocked.blocked = true;
        assert!(!blocked.may_invoke(InvocationPath::Entry, Decimal::ZERO));
        assert!(blocked.may_invoke(InvocationPath::MinimumSet, Decimal::ZERO));
    }

    #[test]
    fn the_reset_is_the_next_midnight_utc() {
        assert_eq!(
            next_reset(datetime!(2026-12-20 23:59:59 UTC)),
            datetime!(2026-12-21 00:00:00 UTC)
        );
        assert_eq!(
            next_reset(datetime!(2026-12-21 00:00:00 UTC)),
            datetime!(2026-12-22 00:00:00 UTC)
        );
    }
}
