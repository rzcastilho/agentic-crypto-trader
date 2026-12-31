//! The settings snapshot in the lifecycle record (feature 011, data-model.md
//! `SettingsBook.pending`, `SettingsBook.promote_at`, R16): held from start, and after every
//! change of the pending set and every promotion; a stop leaves the pending values in it.
//!
//! Hermetic: manual clock, a temporary home, no network.
mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::agents::strategy_profiles::StrategyProfile;
use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
use actrader::config::limits::LimitKey;
use actrader::config::settings::{
    SettingKey, SettingValue, SettingsBook, SettingsInForce, SettingsSnapshot,
};
use actrader::domain::interval::Interval;
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, SequenceIdGenerator};
use actrader::paths::Paths;
use actrader::store::{OwnedInstance, read_record};
use common::policy::T0;
use uuid::Uuid;

const RISK: SettingKey = SettingKey::Limit(LimitKey::RiskPerTrade);

struct Rig {
    _home: tempfile::TempDir,
    paths: Paths,
    clock: Arc<ManualClock>,
    ids: SequenceIdGenerator,
    owned: OwnedInstance,
    book: SettingsBook,
}

impl Rig {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let clock = Arc::new(ManualClock::new(T0));
        let ids = SequenceIdGenerator::new();
        let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
        let owned = OwnedInstance::create(&paths, clock.clone(), &ids, &config, None).unwrap();
        owned
            .persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let book = SettingsBook::new(
            Arc::new(SettingsInForce::from_resolved(&config, T0)),
            Interval::H1,
        );
        Self {
            _home: home,
            paths,
            clock,
            ids,
            owned,
            book,
        }
    }

    fn id(&self) -> Uuid {
        *self.ids.next_id().as_uuid()
    }

    /// What the desk does after each change: put the book's snapshot in the lifecycle record.
    fn persist(&self) {
        self.owned.persist_settings(self.book.snapshot()).unwrap();
    }

    /// The snapshot as a reader of the file on disk finds it.
    fn on_disk(&self) -> SettingsSnapshot {
        read_record(&self.paths.record_file(&self.owned.snapshot().id))
            .unwrap()
            .settings_snapshot
            .expect("a settings snapshot")
    }
}

fn limit(text: &str) -> SettingValue {
    SettingValue::Limit(text.parse().unwrap())
}

fn in_force<'a>(snapshot: &'a SettingsSnapshot, key: &str) -> &'a str {
    &snapshot
        .in_force
        .iter()
        .find(|r| r.key == key)
        .unwrap_or_else(|| panic!("no {key}"))
        .value
}

fn pending<'a>(snapshot: &'a SettingsSnapshot, key: &str) -> Option<&'a str> {
    snapshot
        .pending
        .iter()
        .find(|p| p.key == key)
        .map(|p| p.value.as_str())
}

#[test]
fn the_record_holds_every_setting_in_force_with_its_source_from_the_start() {
    let rig = Rig::new();
    let snapshot = rig.on_disk();
    assert_eq!(
        snapshot.in_force.len(),
        19,
        "ten limits, the profile, four tiers, four prices"
    );
    assert_eq!(in_force(&snapshot, "risk_per_trade"), "1%");
    assert_eq!(in_force(&snapshot, "strategy_profile"), "trend_following@1");
    assert_eq!(in_force(&snapshot, "tier.strategist"), "advanced");
    assert_eq!(in_force(&snapshot, "tier.market_analyst"), "standard");
    assert!(
        snapshot
            .in_force
            .iter()
            .all(|r| r.source == actrader::config::Source::Default)
    );
    assert!(snapshot.pending.is_empty() && snapshot.promote_at.is_none());
    assert_eq!(snapshot.in_force_from, actrader::clock::format_rfc3339(T0));
}

#[test]
fn the_snapshot_follows_a_pending_change_created_replaced_and_cancelled() {
    let mut rig = Rig::new();

    // created
    let first = rig.id();
    rig.book.change(RISK, limit("1.5"), first, rig.clock_now());
    rig.persist();
    let snapshot = rig.on_disk();
    assert_eq!(
        in_force(&snapshot, "risk_per_trade"),
        "1%",
        "in force is unchanged"
    );
    assert_eq!(pending(&snapshot, "risk_per_trade"), Some("1.5%"));
    assert_eq!(snapshot.pending[0].action_id, first);
    assert_eq!(
        snapshot.promote_at.as_deref(),
        Some(actrader::clock::format_rfc3339(rig.book.promote_at().unwrap()).as_str())
    );

    // replaced
    let second = rig.id();
    rig.book.change(RISK, limit("1.8"), second, rig.clock_now());
    rig.persist();
    let snapshot = rig.on_disk();
    assert_eq!(snapshot.pending.len(), 1);
    assert_eq!(pending(&snapshot, "risk_per_trade"), Some("1.8%"));
    assert_eq!(snapshot.pending[0].action_id, second);

    // cancelled by changing back to the value in force
    let third = rig.id();
    rig.book.change(RISK, limit("1"), third, rig.clock_now());
    rig.persist();
    let snapshot = rig.on_disk();
    assert!(snapshot.pending.is_empty());
    assert_eq!(snapshot.promote_at, None);
}

#[test]
fn a_promotion_moves_every_pending_value_into_force_with_the_operator_source() {
    let mut rig = Rig::new();
    let tier = SettingKey::Tier(AgentRole::MarketAnalyst);
    for (key, value) in [
        (RISK, limit("1.5")),
        (
            SettingKey::StrategyProfile,
            SettingValue::Strategy(StrategyProfile::Breakout),
        ),
        (tier, SettingValue::Tier(ModelTier::Advanced)),
    ] {
        let id = rig.id();
        rig.book.change(key, value, id, rig.clock_now());
    }
    rig.persist();
    assert_eq!(rig.on_disk().pending.len(), 3);

    rig.clock.advance(Duration::from_secs(3600));
    let promotion = rig.book.promote(rig.clock_now()).expect("due");
    assert_eq!(promotion.action_ids.len(), 3);
    rig.persist();

    let snapshot = rig.on_disk();
    assert!(snapshot.pending.is_empty() && snapshot.promote_at.is_none());
    assert_eq!(in_force(&snapshot, "risk_per_trade"), "1.5%");
    assert_eq!(in_force(&snapshot, "strategy_profile"), "breakout@1");
    assert_eq!(in_force(&snapshot, "tier.market_analyst"), "advanced");
    assert_eq!(
        snapshot.in_force_from,
        actrader::clock::format_rfc3339(rig.clock_now())
    );
    let changed = snapshot
        .in_force
        .iter()
        .find(|r| r.key == "risk_per_trade")
        .unwrap();
    assert!(matches!(
        changed.source,
        actrader::config::Source::Operator { .. }
    ));
    let untouched = snapshot
        .in_force
        .iter()
        .find(|r| r.key == "spread_limit")
        .unwrap();
    assert_eq!(untouched.source, actrader::config::Source::Default);
}

#[test]
fn after_a_stop_the_last_snapshot_keeps_the_pending_value_as_never_took_effect() {
    let mut rig = Rig::new();
    let id = rig.id();
    rig.book.change(RISK, limit("2"), id, rig.clock_now());
    rig.persist();
    rig.owned
        .persist_transition(InstanceState::Stopping, "stop requested")
        .unwrap();
    rig.owned
        .persist_transition(InstanceState::Stopped, "stopped")
        .unwrap();

    let record = read_record(&rig.paths.record_file(&rig.owned.snapshot().id)).unwrap();
    assert_eq!(record.state, InstanceState::Stopped);
    let snapshot = record.settings_snapshot.expect("a snapshot");
    assert_eq!(pending(&snapshot, "risk_per_trade"), Some("2%"));
    assert_eq!(in_force(&snapshot, "risk_per_trade"), "1%");
    assert!(snapshot.promote_at.is_some());
}

impl Rig {
    fn clock_now(&self) -> time::OffsetDateTime {
        use actrader::clock::Clock as _;
        self.clock.now()
    }
}
