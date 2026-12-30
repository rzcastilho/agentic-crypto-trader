//! Settings in force and pending changes: `SettingsBook`, `SettingsInForce` (feature 011,
//! data-model.md §4–§6).
//!
//! Pure state: no I/O and no clock. Every transition takes the time it happens at, so the desk
//! (which owns the book) and the tests drive it with an injected clock.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use super::limits::{INSTANCE_KEYS, LimitKey, format_limit};
use super::{ResolvedConfig, Source, Sourced};
// Re-exported: the control desk names roles and tiers without reaching into `agents`.
pub use crate::agents::roles::{AgentRole, ModelTier};
use crate::agents::strategy_profiles::StrategyProfile;
use crate::domain::interval::Interval;
use crate::policy::input::PolicyLimits;

/// One setting the Operator can change: ten limits, the strategy profile and four tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingKey {
    Limit(LimitKey),
    StrategyProfile,
    Tier(AgentRole),
}

impl SettingKey {
    /// Every key on the page, in display order: 10 + 1 + 4 = 15.
    pub fn all() -> Vec<SettingKey> {
        INSTANCE_KEYS
            .into_iter()
            .map(Self::Limit)
            .chain([Self::StrategyProfile])
            .chain(AgentRole::ALL.into_iter().map(Self::Tier))
            .collect()
    }

    /// The form / file key: the limit name, `strategy_profile`, or `tier.<role>`.
    pub fn form_key(self) -> String {
        match self {
            Self::Limit(key) => key.key().to_owned(),
            Self::StrategyProfile => "strategy_profile".to_owned(),
            Self::Tier(role) => format!("tier.{}", role.as_str()),
        }
    }

    pub fn from_form_key(text: &str) -> Option<SettingKey> {
        if text == "strategy_profile" {
            return Some(Self::StrategyProfile);
        }
        if let Some(role) = text.strip_prefix("tier.") {
            return AgentRole::ALL
                .into_iter()
                .find(|r| r.as_str() == role)
                .map(Self::Tier);
        }
        INSTANCE_KEYS
            .into_iter()
            .find(|k| k.key() == text)
            .map(Self::Limit)
    }
}

/// A setting's value; the variant matches the [`SettingKey`] it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingValue {
    Limit(Decimal),
    Strategy(StrategyProfile),
    Tier(ModelTier),
}

impl SettingValue {
    /// Display notation: `1%`, `breakout@1`, `advanced`.
    pub fn display(&self, key: SettingKey) -> String {
        match (self, key) {
            (Self::Limit(v), SettingKey::Limit(k)) => format_limit(k, *v),
            (Self::Limit(v), _) => v.normalize().to_string(),
            (Self::Strategy(p), _) => p.id(),
            (Self::Tier(t), _) => t.as_str().to_owned(),
        }
    }
}

/// The settings a cycle runs under: immutable once published, never holds a pending value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsInForce {
    /// All thirteen limits; the page shows ten.
    pub limits: BTreeMap<LimitKey, Sourced<Decimal>>,
    pub strategy: Sourced<StrategyProfile>,
    pub tiers: BTreeMap<AgentRole, Sourced<ModelTier>>,
    /// The start time, or the last promotion.
    pub in_force_from: OffsetDateTime,
}

impl SettingsInForce {
    /// `SettingsInForce₀`: what resolution produced, each value with its source.
    pub fn from_resolved(config: &ResolvedConfig, started_at: OffsetDateTime) -> Self {
        Self {
            limits: LimitKey::ALL
                .into_iter()
                .map(|key| (key, config.limit(key).clone()))
                .collect(),
            strategy: config.strategy_profile.clone(),
            tiers: AgentRole::ALL
                .into_iter()
                .map(|role| {
                    let tier = config
                        .ai
                        .tiers
                        .get(&role)
                        .cloned()
                        .unwrap_or_else(|| Sourced::default_value(role.default_tier()));
                    (role, tier)
                })
                .collect(),
            in_force_from: started_at,
        }
    }

    /// The eight limits the Policy Engine reads; replaces `PolicyLimits::from_resolved` at run
    /// time (R1).
    pub fn policy_limits(&self) -> PolicyLimits {
        PolicyLimits::from_values(|key| self.limit(key))
    }

    pub fn limit(&self, key: LimitKey) -> Decimal {
        self.limits
            .get(&key)
            .map_or_else(|| key.spec().default, |l| l.value)
    }

    pub fn value(&self, key: SettingKey) -> SettingValue {
        match key {
            SettingKey::Limit(k) => SettingValue::Limit(self.limit(k)),
            SettingKey::StrategyProfile => SettingValue::Strategy(self.strategy.value),
            SettingKey::Tier(role) => SettingValue::Tier(
                self.tiers
                    .get(&role)
                    .map_or_else(|| role.default_tier(), |t| t.value),
            ),
        }
    }

    pub fn source(&self, key: SettingKey) -> Source {
        match key {
            SettingKey::Limit(k) => self.limits.get(&k).map(|l| l.source.clone()),
            SettingKey::StrategyProfile => Some(self.strategy.source.clone()),
            SettingKey::Tier(role) => self.tiers.get(&role).map(|t| t.source.clone()),
        }
        .unwrap_or(Source::Default)
    }

    /// A copy with `changes` applied, each sourced from the Operator at the time it was made.
    fn with_changes(
        &self,
        changes: &[(SettingKey, PendingChange)],
        in_force_from: OffsetDateTime,
    ) -> Self {
        let mut next = self.clone();
        next.in_force_from = in_force_from;
        for (key, change) in changes {
            let source = Source::Operator {
                at: change.changed_at,
            };
            match (key, change.value) {
                (SettingKey::Limit(k), SettingValue::Limit(v)) => {
                    next.limits.insert(*k, Sourced::new(v, source));
                }
                (SettingKey::StrategyProfile, SettingValue::Strategy(p)) => {
                    next.strategy = Sourced::new(p, source);
                }
                (SettingKey::Tier(role), SettingValue::Tier(t)) => {
                    next.tiers.insert(*role, Sourced::new(t, source));
                }
                // A value that does not match its key cannot be built by the desk.
                _ => {}
            }
        }
        next
    }
}

/// A change that takes effect at the next candle close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingChange {
    pub value: SettingValue,
    pub action_id: Uuid,
    pub changed_at: OffsetDateTime,
}

/// What a change did to the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// The new value equals the one in force and nothing was pending.
    NoChange,
    /// The new value equals the one in force; the pending change was dropped.
    CancelledPending,
    /// A pending change was created, or replaced an earlier one for the same key.
    Pending { replaced: bool },
}

/// The recorded answer to a settings request, kept for idempotency (data-model.md
/// `SettingsBook.outcomes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsAnswer {
    Pending {
        key: SettingKey,
        promote_at: OffsetDateTime,
    },
    NoChange,
    CancelledPending,
    Refused {
        reason: String,
    },
}

/// One setting in force, as stored in the lifecycle record: form key, display value, source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRow {
    pub key: String,
    pub value: String,
    pub source: Source,
}

/// One pending change, as stored in the lifecycle record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotPending {
    pub key: String,
    pub value: String,
    pub action_id: Uuid,
    pub changed_at: String,
}

/// The settings as the lifecycle record holds them: in force with sources, pending with their
/// `promote_at`. It is what `status` and the read-only view of a stopped Instance read; a
/// pending value left when the Instance stops stays here as "never took effect" (R16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    /// UTC RFC 3339: the start time, or the last promotion.
    pub in_force_from: String,
    pub in_force: Vec<SnapshotRow>,
    pub pending: Vec<SnapshotPending>,
    pub promote_at: Option<String>,
}

impl SettingsSnapshot {
    /// The snapshot of settings with nothing pending.
    pub fn of(in_force: &SettingsInForce) -> Self {
        Self {
            in_force_from: crate::clock::format_rfc3339(in_force.in_force_from),
            in_force: SettingKey::all()
                .into_iter()
                .map(|key| SnapshotRow {
                    key: key.form_key(),
                    value: in_force.value(key).display(key),
                    source: in_force.source(key),
                })
                .collect(),
            pending: Vec::new(),
            promote_at: None,
        }
    }
}

/// What a promotion put in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Promotion {
    pub action_ids: Vec<Uuid>,
    pub in_force_from: OffsetDateTime,
    pub in_force: Arc<SettingsInForce>,
}

/// The desk's settings state: in force, pending, and the answers already given.
#[derive(Debug)]
pub struct SettingsBook {
    in_force: Arc<SettingsInForce>,
    interval: Interval,
    pending: BTreeMap<SettingKey, PendingChange>,
    promote_at: Option<OffsetDateTime>,
    outcomes: HashMap<Uuid, SettingsAnswer>,
}

impl SettingsBook {
    pub fn new(in_force: Arc<SettingsInForce>, interval: Interval) -> Self {
        Self {
            in_force,
            interval,
            pending: BTreeMap::new(),
            promote_at: None,
            outcomes: HashMap::new(),
        }
    }

    pub fn in_force(&self) -> &Arc<SettingsInForce> {
        &self.in_force
    }

    pub fn pending(&self) -> &BTreeMap<SettingKey, PendingChange> {
        &self.pending
    }

    /// The next candle close after the first pending change; `None` with nothing pending.
    pub fn promote_at(&self) -> Option<OffsetDateTime> {
        self.promote_at
    }

    /// Record the operator's wish for `key` at `now`. The new value is compared with the value
    /// in force, never with another pending one (FR-014).
    pub fn change(
        &mut self,
        key: SettingKey,
        new: SettingValue,
        action_id: Uuid,
        now: OffsetDateTime,
    ) -> Transition {
        if self.in_force.value(key) == new {
            let had_pending = self.pending.remove(&key).is_some();
            if self.pending.is_empty() {
                self.promote_at = None;
            }
            return if had_pending {
                Transition::CancelledPending
            } else {
                Transition::NoChange
            };
        }
        let replaced = self
            .pending
            .insert(
                key,
                PendingChange {
                    value: new,
                    action_id,
                    changed_at: now,
                },
            )
            .is_some();
        if self.promote_at.is_none() {
            self.promote_at = Some(self.interval.next_close_after(now));
        }
        Transition::Pending { replaced }
    }

    /// Whether the pending changes are due at `now`.
    pub fn is_due(&self, now: OffsetDateTime) -> bool {
        self.promote_at.is_some_and(|at| at <= now)
    }

    /// Put every pending change in force at once. `None` with nothing pending.
    pub fn promote(&mut self, now: OffsetDateTime) -> Option<Promotion> {
        if self.pending.is_empty() {
            return None;
        }
        let mut changes: Vec<_> = std::mem::take(&mut self.pending).into_iter().collect();
        changes.sort_by_key(|(_, change)| change.changed_at);
        self.promote_at = None;
        self.in_force = Arc::new(self.in_force.with_changes(&changes, now));
        Some(Promotion {
            action_ids: changes.iter().map(|(_, c)| c.action_id).collect(),
            in_force_from: now,
            in_force: Arc::clone(&self.in_force),
        })
    }

    /// The settings as the lifecycle record holds them.
    pub fn snapshot(&self) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::of(&self.in_force);
        snapshot.pending = self
            .pending
            .iter()
            .map(|(key, change)| SnapshotPending {
                key: key.form_key(),
                value: change.value.display(*key),
                action_id: change.action_id,
                changed_at: crate::clock::format_rfc3339(change.changed_at),
            })
            .collect();
        snapshot.promote_at = self.promote_at.map(crate::clock::format_rfc3339);
        snapshot
    }

    /// The answer already given to `request_id`, if any.
    pub fn outcome(&self, request_id: &Uuid) -> Option<&SettingsAnswer> {
        self.outcomes.get(request_id)
    }

    pub fn record_outcome(&mut self, request_id: Uuid, answer: SettingsAnswer) {
        self.outcomes.insert(request_id, answer);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::clock::{Clock, ManualClock};
    use time::macros::datetime;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn book() -> (SettingsBook, ManualClock) {
        let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
        let clock = ManualClock::new(datetime!(2026-12-30 10:15:03 UTC));
        let in_force = Arc::new(SettingsInForce::from_resolved(&config, clock.now()));
        (SettingsBook::new(in_force, Interval::H1), clock)
    }

    const RISK: SettingKey = SettingKey::Limit(LimitKey::RiskPerTrade);
    const DAILY: SettingKey = SettingKey::Limit(LimitKey::InstanceDailyLoss);

    fn limit(s: &str) -> SettingValue {
        SettingValue::Limit(dec(s))
    }

    #[test]
    fn a_change_is_pending_until_the_next_candle_close() {
        let (mut book, clock) = book();
        let t = book.change(RISK, limit("1.5"), id(1), clock.now());
        assert_eq!(t, Transition::Pending { replaced: false });
        assert_eq!(book.promote_at(), Some(datetime!(2026-12-30 11:00:00 UTC)));
        // the value in force is untouched
        assert_eq!(book.in_force().value(RISK), limit("1"));
        assert_eq!(book.pending().len(), 1);
        assert!(!book.is_due(clock.now()));
    }

    #[test]
    fn a_second_change_to_the_same_key_replaces_the_pending_one() {
        let (mut book, clock) = book();
        book.change(RISK, limit("1.5"), id(1), clock.now());
        let first_close = book.promote_at();
        clock.advance(Duration::from_secs(600));
        let t = book.change(RISK, limit("1.8"), id(2), clock.now());
        assert_eq!(t, Transition::Pending { replaced: true });
        assert_eq!(book.pending().len(), 1);
        assert_eq!(book.pending()[&RISK].value, limit("1.8"));
        assert_eq!(book.pending()[&RISK].action_id, id(2));
        assert_eq!(book.promote_at(), first_close);
    }

    #[test]
    fn changing_back_to_the_value_in_force_cancels_the_pending_change() {
        let (mut book, clock) = book();
        book.change(RISK, limit("1.5"), id(1), clock.now());
        book.change(DAILY, limit("4"), id(2), clock.now());
        assert_eq!(
            book.change(RISK, limit("1.00"), id(3), clock.now()),
            Transition::CancelledPending
        );
        assert_eq!(book.pending().len(), 1);
        assert!(book.promote_at().is_some());
        assert_eq!(
            book.change(DAILY, limit("3"), id(4), clock.now()),
            Transition::CancelledPending
        );
        assert!(book.pending().is_empty());
        assert_eq!(book.promote_at(), None);
    }

    #[test]
    fn the_same_value_with_nothing_pending_is_no_change() {
        let (mut book, clock) = book();
        assert_eq!(
            book.change(RISK, limit("1"), id(1), clock.now()),
            Transition::NoChange
        );
        assert!(book.pending().is_empty());
        assert_eq!(book.promote_at(), None);
    }

    #[test]
    fn promotion_puts_every_pending_change_in_force_at_once() {
        let (mut book, clock) = book();
        book.change(RISK, limit("1.5"), id(1), clock.now());
        clock.advance(Duration::from_secs(60));
        book.change(
            SettingKey::StrategyProfile,
            SettingValue::Strategy(StrategyProfile::Breakout),
            id(2),
            clock.now(),
        );
        let tier = SettingKey::Tier(AgentRole::MarketAnalyst);
        book.change(
            tier,
            SettingValue::Tier(ModelTier::Advanced),
            id(3),
            clock.now(),
        );
        clock.advance(Duration::from_secs(3600));
        assert!(book.is_due(clock.now()));
        let promotion = book.promote(clock.now()).unwrap();
        assert_eq!(promotion.action_ids, [id(1), id(2), id(3)]);
        assert_eq!(promotion.in_force_from, clock.now());
        let now = book.in_force();
        assert_eq!(now.value(RISK), limit("1.5"));
        assert_eq!(now.strategy.value, StrategyProfile::Breakout);
        assert_eq!(
            now.tiers[&AgentRole::MarketAnalyst].value,
            ModelTier::Advanced
        );
        assert_eq!(now.in_force_from, clock.now());
        assert!(matches!(now.source(RISK), Source::Operator { .. }));
        assert_eq!(now.source(DAILY), Source::Default);
        assert!(Arc::ptr_eq(&promotion.in_force, now));
        assert!(book.pending().is_empty());
        assert_eq!(book.promote_at(), None);
        assert!(book.promote(clock.now()).is_none());
    }

    #[test]
    fn a_published_snapshot_is_not_altered_by_a_later_promotion() {
        let (mut book, clock) = book();
        let before = Arc::clone(book.in_force());
        book.change(RISK, limit("2"), id(1), clock.now());
        book.promote(clock.now());
        assert_eq!(before.value(RISK), limit("1"));
        assert_eq!(book.in_force().value(RISK), limit("2"));
    }

    #[test]
    fn answers_are_kept_by_request_id() {
        let (mut book, _) = book();
        assert_eq!(book.outcome(&id(9)), None);
        book.record_outcome(id(9), SettingsAnswer::NoChange);
        assert_eq!(book.outcome(&id(9)), Some(&SettingsAnswer::NoChange));
    }

    #[test]
    fn form_keys_round_trip_for_all_fifteen_settings() {
        let all = SettingKey::all();
        assert_eq!(all.len(), 15);
        for key in all {
            assert_eq!(SettingKey::from_form_key(&key.form_key()), Some(key));
        }
        assert_eq!(SettingKey::from_form_key("pair_exposure"), None);
        assert_eq!(SettingKey::from_form_key("tier.nobody"), None);
    }

    #[test]
    fn policy_limits_come_from_the_snapshot() {
        let (mut book, clock) = book();
        book.change(RISK, limit("1.5"), id(1), clock.now());
        assert_eq!(book.in_force().policy_limits().risk_per_trade, dec("1"));
        book.promote(clock.now());
        assert_eq!(book.in_force().policy_limits().risk_per_trade, dec("1.5"));
    }
}
