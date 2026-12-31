//! The in-memory spend ledger built from the trail's usage entries (data-model.md §4).
//!
//! Every query is pure and takes `now`: nothing here reads a clock. A cost that is `unknown` is
//! counted in [`SpendFigure::unknown`] and never added to [`SpendFigure::known_sum`], so a figure
//! is always a lower bound of the real spend and never a guess.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::agents::roles::AgentRole;
use crate::gateway::usage::ModelUsage;

/// Hours in the rolling spend window: 30 days.
pub const ROLLING_WINDOW_HOURS: i64 = 720;

/// The spend of one scope, in the Instance's quote asset (data-model.md §3). Derived, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpendFigure {
    /// Sum of the known costs.
    pub known_sum: Decimal,
    /// Request attempts in the scope, known and unknown cost alike.
    pub requests: u64,
    /// Request attempts whose cost is unknown.
    pub unknown: u64,
}

impl SpendFigure {
    fn add(&mut self, cost: Option<Decimal>) {
        self.requests += 1;
        match cost {
            Some(cost) => self.known_sum += cost,
            None => self.unknown += 1,
        }
    }
}

/// One usage entry as the ledger sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendEntry {
    pub at: OffsetDateTime,
    /// `None` when the cost is `unknown`.
    pub cost: Option<Decimal>,
    pub role: AgentRole,
    pub cycle_id: Uuid,
    /// The trade the cycle is attributed to, when it is (data-model.md §4).
    pub trade_id: Option<Uuid>,
}

impl SpendEntry {
    /// The ledger entry of a usage record. A cost that is not a decimal (`"unknown"`) is `None`.
    pub fn from_usage(usage: &ModelUsage, cycle_id: Uuid, trade_id: Option<Uuid>) -> Self {
        Self {
            at: usage.at,
            cost: usage.cost.parse::<Decimal>().ok(),
            role: usage.role,
            cycle_id,
            trade_id,
        }
    }
}

/// Ordered entries of this Instance's usage, rebuilt at start and appended on every usage write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpendLedger {
    entries: Vec<SpendEntry>,
    /// Some entry is stamped earlier than the one before it (a clock set back). While false the
    /// entries are in time order and the day and rolling-window figures find their range by
    /// binary search instead of reading every entry.
    unordered: bool,
    /// Entry-producing invocations are blocked (FR-028).
    pub entry_invocations_blocked: bool,
}

impl SpendLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// The ledger of every usage entry of the trail, in trail order.
    pub fn replay(entries: impl IntoIterator<Item = SpendEntry>) -> Self {
        let entries: Vec<SpendEntry> = entries.into_iter().collect();
        Self {
            unordered: entries.windows(2).any(|pair| pair[1].at < pair[0].at),
            entries,
            entry_invocations_blocked: false,
        }
    }

    /// The ledger of every usage entry of the trail at `path`, in trail order, each attributed to
    /// its trade (`audit::trades::attribute_cycles`). A missing trail gives an empty ledger; an
    /// entry that cannot be decoded is skipped (`verify` reports it).
    pub fn from_trail(path: &std::path::Path) -> std::io::Result<Self> {
        // One pass: the decoded records give both the usage and, with the executions around them,
        // the trade each cycle belongs to.
        let mut entries = Vec::new();
        let trades = crate::audit::trades::attribute_cycles_visiting(path, |cycle_id, usage| {
            entries.extend(
                usage
                    .iter()
                    .map(|usage| SpendEntry::from_usage(usage, cycle_id, None)),
            );
        })?;
        for entry in &mut entries {
            entry.trade_id = trades.get(&entry.cycle_id).copied();
        }
        Ok(Self::replay(entries))
    }

    /// Record one usage write.
    pub fn append(&mut self, entry: SpendEntry) {
        if self.entries.last().is_some_and(|last| entry.at < last.at) {
            self.unordered = true;
        }
        self.entries.push(entry);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SpendEntry] {
        &self.entries
    }

    /// The entries made at or before `now` that `scope` selects, summed.
    fn figure(&self, now: OffsetDateTime, scope: impl Fn(&SpendEntry) -> bool) -> SpendFigure {
        let mut figure = SpendFigure::default();
        for entry in self.entries.iter().filter(|e| e.at <= now && scope(e)) {
            figure.add(entry.cost);
        }
        figure
    }

    /// The entries made at or before `now` and at or after `from` (after it when `open_from`),
    /// summed: two binary searches while the entries are in time order, the cost of the range
    /// itself, never of the whole trail. Equal to the linear reading when they are not.
    fn window(&self, from: OffsetDateTime, open_from: bool, now: OffsetDateTime) -> SpendFigure {
        let from_inside = |at: OffsetDateTime| if open_from { at > from } else { at >= from };
        if self.unordered {
            return self.figure(now, |e| from_inside(e.at));
        }
        let start = self.entries.partition_point(|e| !from_inside(e.at));
        let end = self.entries.partition_point(|e| e.at <= now);
        let mut figure = SpendFigure::default();
        for entry in self.entries.get(start..end).unwrap_or_default() {
            figure.add(entry.cost);
        }
        figure
    }

    /// One cycle.
    pub fn cycle(&self, cycle_id: Uuid, now: OffsetDateTime) -> SpendFigure {
        self.figure(now, |e| e.cycle_id == cycle_id)
    }

    /// Every cycle attributed to one trade.
    pub fn trade(&self, trade_id: Uuid, now: OffsetDateTime) -> SpendFigure {
        self.figure(now, |e| e.trade_id == Some(trade_id))
    }

    /// The UTC day of `now`, from 00:00:00 UTC up to `now`.
    pub fn day(&self, now: OffsetDateTime) -> SpendFigure {
        let start = now
            .to_offset(UtcOffset::UTC)
            .replace_time(time::Time::MIDNIGHT);
        self.window(start, false, now)
    }

    /// Everything since the Instance started.
    pub fn since_start(&self, now: OffsetDateTime) -> SpendFigure {
        self.figure(now, |_| true)
    }

    /// The rolling 30 days: `now − 720 h < at ≤ now`.
    pub fn rolling_30d(&self, now: OffsetDateTime) -> SpendFigure {
        let from = now - Duration::hours(ROLLING_WINDOW_HOURS);
        self.window(from, true, now)
    }

    /// One role since start.
    pub fn role(&self, role: AgentRole, now: OffsetDateTime) -> SpendFigure {
        self.figure(now, |e| e.role == role)
    }

    /// Every role that has an entry, since start.
    pub fn per_role(&self, now: OffsetDateTime) -> BTreeMap<AgentRole, SpendFigure> {
        let mut by_role = BTreeMap::<AgentRole, SpendFigure>::new();
        for entry in self.entries.iter().filter(|e| e.at <= now) {
            by_role.entry(entry.role).or_default().add(entry.cost);
        }
        by_role
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use time::macros::datetime;

    use crate::agents::roles::ModelTier;
    use crate::gateway::usage::{TierPrice, UsageOutcome};

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    const NOW: OffsetDateTime = datetime!(2026-12-20 16:00:00 UTC);

    fn entry(at: OffsetDateTime, cost: Option<&str>, role: AgentRole, cycle: u128) -> SpendEntry {
        SpendEntry {
            at,
            cost: cost.map(dec),
            role,
            cycle_id: id(cycle),
            trade_id: None,
        }
    }

    fn figure(known_sum: &str, requests: u64, unknown: u64) -> SpendFigure {
        SpendFigure {
            known_sum: dec(known_sum),
            requests,
            unknown,
        }
    }

    #[test]
    fn an_empty_ledger_has_zero_figures() {
        let ledger = SpendLedger::new();
        assert!(ledger.is_empty());
        assert_eq!(ledger.since_start(NOW), SpendFigure::default());
        assert_eq!(ledger.rolling_30d(NOW), SpendFigure::default());
        assert_eq!(ledger.day(NOW), SpendFigure::default());
        assert!(ledger.per_role(NOW).is_empty());
        assert!(!ledger.entry_invocations_blocked);
    }

    #[test]
    fn unknown_cost_is_counted_and_never_summed() {
        let ledger = SpendLedger::replay([
            entry(NOW, Some("0.25"), AgentRole::Strategist, 1),
            entry(NOW, None, AgentRole::Strategist, 1),
            entry(NOW, Some("0.5"), AgentRole::RiskManager, 1),
        ]);
        assert_eq!(ledger.cycle(id(1), NOW), figure("0.75", 3, 1));
        assert_eq!(ledger.since_start(NOW), figure("0.75", 3, 1));
    }

    #[test]
    fn a_zero_cost_is_known_not_unknown() {
        let ledger = SpendLedger::replay([entry(NOW, Some("0"), AgentRole::Strategist, 1)]);
        assert_eq!(ledger.since_start(NOW), figure("0", 1, 0));
    }

    #[test]
    fn append_extends_the_ledger_in_order() {
        let mut ledger = SpendLedger::new();
        ledger.append(entry(NOW, Some("1"), AgentRole::Strategist, 1));
        ledger.append(entry(NOW, Some("2"), AgentRole::Strategist, 2));
        assert_eq!(ledger.len(), 2);
        assert_eq!(ledger.entries()[1].cycle_id, id(2));
        assert_eq!(ledger.cycle(id(2), NOW), figure("2", 1, 0));
        assert_eq!(ledger.cycle(id(3), NOW), SpendFigure::default());
    }

    #[test]
    fn the_rolling_window_is_open_at_720_hours_and_closed_at_now() {
        let at_edge = NOW - Duration::hours(720);
        let just_inside = at_edge + Duration::nanoseconds(1);
        let ledger = SpendLedger::replay([
            entry(at_edge, Some("100"), AgentRole::Strategist, 1),
            entry(just_inside, Some("10"), AgentRole::Strategist, 2),
            entry(NOW, Some("1"), AgentRole::Strategist, 3),
            entry(
                NOW + Duration::nanoseconds(1),
                Some("1000"),
                AgentRole::Strategist,
                4,
            ),
        ]);
        assert_eq!(ledger.rolling_30d(NOW), figure("11", 2, 0));
        assert_eq!(ledger.since_start(NOW), figure("111", 3, 0));
    }

    #[test]
    fn the_day_is_the_utc_day_of_now() {
        let ledger = SpendLedger::replay([
            entry(
                datetime!(2026-12-19 23:59:59.999999999 UTC),
                Some("100"),
                AgentRole::Strategist,
                1,
            ),
            entry(
                datetime!(2026-12-20 00:00:00 UTC),
                Some("10"),
                AgentRole::Strategist,
                2,
            ),
            entry(
                datetime!(2026-12-20 15:59:59 UTC),
                None,
                AgentRole::Strategist,
                3,
            ),
        ]);
        assert_eq!(ledger.day(NOW), figure("10", 2, 1));
        // A local offset does not move the day: 2026-12-19 23:30 -03:00 is 2026-12-20 02:30 UTC.
        let late = datetime!(2026-12-19 23:30:00 -3);
        assert_eq!(ledger.day(late), figure("10", 1, 0));
    }

    #[test]
    fn trade_attribution_spans_the_attributed_cycles_only() {
        let trade = id(900);
        let mut a = entry(NOW, Some("1"), AgentRole::Strategist, 1);
        a.trade_id = Some(trade);
        let mut b = entry(NOW, Some("2"), AgentRole::RiskManager, 2);
        b.trade_id = Some(trade);
        let c = entry(NOW, Some("4"), AgentRole::Strategist, 3);
        let ledger = SpendLedger::replay([a, b, c]);
        assert_eq!(ledger.trade(trade, NOW), figure("3", 2, 0));
        assert_eq!(ledger.trade(id(901), NOW), SpendFigure::default());
        assert_eq!(ledger.since_start(NOW), figure("7", 3, 0));
    }

    #[test]
    fn per_role_figures_split_the_total() {
        let ledger = SpendLedger::replay([
            entry(NOW, Some("1"), AgentRole::MarketAnalyst, 1),
            entry(NOW, None, AgentRole::MarketAnalyst, 1),
            entry(NOW, Some("2"), AgentRole::Strategist, 1),
        ]);
        let by_role = ledger.per_role(NOW);
        assert_eq!(by_role[&AgentRole::MarketAnalyst], figure("1", 2, 1));
        assert_eq!(by_role[&AgentRole::Strategist], figure("2", 1, 0));
        assert!(!by_role.contains_key(&AgentRole::NewsAnalyst));
        assert_eq!(ledger.role(AgentRole::Strategist, NOW), figure("2", 1, 0));
    }

    #[test]
    fn a_usage_record_becomes_an_entry() {
        let known = ModelUsage::new(
            AgentRole::Strategist,
            ModelTier::Standard,
            "m",
            Some((1_000_000, 0)),
            TierPrice::new(dec("3"), dec("15")),
            NOW,
            UsageOutcome::Ok,
        );
        let unknown = ModelUsage::new(
            AgentRole::NewsAnalyst,
            ModelTier::Standard,
            "m",
            Some((1, 1)),
            TierPrice::default(),
            NOW,
            UsageOutcome::TransportError,
        );
        let trade = Some(id(7));
        let a = SpendEntry::from_usage(&known, id(1), trade);
        assert_eq!(a.cost, Some(dec("3")));
        assert_eq!(
            (a.role, a.at, a.cycle_id, a.trade_id),
            (AgentRole::Strategist, NOW, id(1), trade)
        );
        let b = SpendEntry::from_usage(&unknown, id(1), None);
        assert_eq!(b.cost, None);
    }

    fn arb_entry() -> impl Strategy<Value = SpendEntry> {
        (
            // Within ±40 days of NOW, so the window edge falls inside the range.
            -3_456_000i64..3_456_000,
            prop::option::of(0i64..1_000_000_000),
            0usize..4,
            0u128..4,
            prop::option::of(0u128..3),
        )
            .prop_map(|(secs, cost, role, cycle, trade)| SpendEntry {
                at: NOW + Duration::seconds(secs),
                cost: cost.map(|c| Decimal::new(c, 6)),
                role: AgentRole::ALL[role],
                cycle_id: id(cycle),
                trade_id: trade.map(|t| id(100 + t)),
            })
    }

    proptest! {
        #[test]
        fn window_boundary_holds_for_any_entry(entries in prop::collection::vec(arb_entry(), 0..40)) {
            let ledger = SpendLedger::replay(entries.clone());
            let from = NOW - Duration::hours(720);
            let inside: Vec<_> = entries.iter().filter(|e| e.at > from && e.at <= NOW).collect();
            let figure = ledger.rolling_30d(NOW);
            prop_assert_eq!(figure.requests, inside.len() as u64);
            prop_assert_eq!(figure.unknown, inside.iter().filter(|e| e.cost.is_none()).count() as u64);
            let sum: Decimal = inside.iter().filter_map(|e| e.cost).sum();
            prop_assert_eq!(figure.known_sum, sum);
            // The window never exceeds since-start.
            prop_assert!(figure.known_sum <= ledger.since_start(NOW).known_sum);
        }

        #[test]
        fn ordered_entries_give_the_same_day_and_window_figures_as_a_linear_reading(
            entries in prop::collection::vec(arb_entry(), 0..40),
        ) {
            let mut ordered = entries.clone();
            ordered.sort_by_key(|e| e.at);
            let ledger = SpendLedger::replay(ordered.clone());
            prop_assert!(!ledger.unordered);
            let day = NOW.date();
            let from = NOW - Duration::hours(720);
            let expect = |keep: &dyn Fn(&SpendEntry) -> bool| {
                let mut figure = SpendFigure::default();
                for e in ordered.iter().filter(|e| e.at <= NOW && keep(e)) {
                    figure.add(e.cost);
                }
                figure
            };
            prop_assert_eq!(ledger.day(NOW), expect(&|e| e.at.date() == day));
            prop_assert_eq!(ledger.rolling_30d(NOW), expect(&|e| e.at > from));
        }

        #[test]
        fn per_scope_sums_equal_the_total(entries in prop::collection::vec(arb_entry(), 0..40)) {
            let ledger = SpendLedger::replay(entries);
            let total = ledger.since_start(NOW);
            let by_role = ledger.per_role(NOW);
            prop_assert_eq!(by_role.values().map(|f| f.known_sum).sum::<Decimal>(), total.known_sum);
            prop_assert_eq!(by_role.values().map(|f| f.requests).sum::<u64>(), total.requests);
            prop_assert_eq!(by_role.values().map(|f| f.unknown).sum::<u64>(), total.unknown);
            let by_cycle: Vec<_> = (0u128..4).map(|c| ledger.cycle(id(c), NOW)).collect();
            prop_assert_eq!(by_cycle.iter().map(|f| f.known_sum).sum::<Decimal>(), total.known_sum);
            prop_assert_eq!(by_cycle.iter().map(|f| f.requests).sum::<u64>(), total.requests);
            prop_assert_eq!(by_cycle.iter().map(|f| f.unknown).sum::<u64>(), total.unknown);
            prop_assert!(total.requests >= total.unknown);
        }

        #[test]
        fn order_does_not_change_any_figure(
            entries in prop::collection::vec(arb_entry(), 0..40),
            seed in any::<u64>(),
        ) {
            let mut shuffled = entries.clone();
            if !shuffled.is_empty() {
                let by = (seed as usize) % shuffled.len();
                shuffled.rotate_left(by);
                shuffled.reverse();
            }
            let a = SpendLedger::replay(entries);
            let b = SpendLedger::replay(shuffled);
            prop_assert_eq!(a.since_start(NOW), b.since_start(NOW));
            prop_assert_eq!(a.rolling_30d(NOW), b.rolling_30d(NOW));
            prop_assert_eq!(a.day(NOW), b.day(NOW));
            prop_assert_eq!(a.per_role(NOW), b.per_role(NOW));
            for c in 0u128..4 {
                prop_assert_eq!(a.cycle(id(c), NOW), b.cycle(id(c), NOW));
            }
            for t in 100u128..103 {
                prop_assert_eq!(a.trade(id(t), NOW), b.trade(id(t), NOW));
            }
        }

        #[test]
        fn replay_equals_appending_one_by_one(entries in prop::collection::vec(arb_entry(), 0..40)) {
            let mut appended = SpendLedger::new();
            for e in &entries {
                appended.append(e.clone());
            }
            prop_assert_eq!(appended, SpendLedger::replay(entries));
        }

        #[test]
        fn unknown_costs_never_reach_the_known_sum(entries in prop::collection::vec(arb_entry(), 0..40)) {
            let mut with_unknown = entries.clone();
            with_unknown.push(entry(NOW, None, AgentRole::Strategist, 0));
            let a = SpendLedger::replay(entries);
            let b = SpendLedger::replay(with_unknown);
            prop_assert_eq!(a.since_start(NOW).known_sum, b.since_start(NOW).known_sum);
            prop_assert_eq!(a.since_start(NOW).unknown + 1, b.since_start(NOW).unknown);
        }
    }
}
