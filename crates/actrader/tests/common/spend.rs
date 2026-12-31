//! Spend test support (feature 012): a fake provider reporting fixed units per role, per-tier
//! price fixtures, a clock set to a UTC instant, and a trail seeded with usage entries of a given
//! cost and time. Hermetic: no network, no system clock.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::usage::{ModelUsage, PriceTable, TierPrice, UsageOutcome, ai_cost};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use rust_decimal::Decimal;
use serde_json::Value;
use time::OffsetDateTime;

use super::trail::{FIRST_CLOSE, V2Kind, decision_v7};

/// The `standard` tier price: 1 per million input units, 4 per million output units.
pub fn standard_price() -> TierPrice {
    TierPrice::new(Decimal::from(1), Decimal::from(4))
}

/// The `advanced` tier price: 5 per million input units, 25 per million output units.
pub fn advanced_price() -> TierPrice {
    TierPrice::new(Decimal::from(5), Decimal::from(25))
}

/// Both tiers priced as above.
pub fn price_table() -> PriceTable {
    PriceTable {
        standard: standard_price(),
        advanced: advanced_price(),
    }
}

/// The price of `tier` in [`price_table`].
pub fn price_of(tier: ModelTier) -> TierPrice {
    price_table().for_tier(tier)
}

/// A clock set to `at` (UTC) that only moves when the test advances it.
pub fn clock_at(at: OffsetDateTime) -> Arc<ManualClock> {
    Arc::new(ManualClock::new(at))
}

/// A scripted provider that answers every request of a role with fixed token counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Units {
    pub input: u64,
    pub output: u64,
}

impl Units {
    pub fn new(input: u64, output: u64) -> Self {
        Self { input, output }
    }

    /// The cost of these units at `price`, exact.
    pub fn cost(self, price: TierPrice) -> Decimal {
        let (input, output) = price.both().expect("a priced tier");
        (Decimal::from(self.input) * input + Decimal::from(self.output) * output)
            / Decimal::from(1_000_000)
    }
}

/// Queue `count` replies for `role`, each calling its tool with `value` and reporting `units`.
pub fn script_role(
    provider: &ScriptedProvider,
    role: AgentRole,
    value: &Value,
    units: Units,
    count: usize,
) {
    for _ in 0..count {
        provider.push(
            role,
            Step::respond_with_units(value.clone(), units.input, units.output),
        );
    }
}

/// One successful usage entry for `role` at `at` whose stored cost is exactly `cost` (a decimal
/// string, or `"unknown"`); prices are the fixtures for the role's default tier.
pub fn usage_entry(role: AgentRole, cost: &str, at: OffsetDateTime) -> ModelUsage {
    let tier = role.default_tier();
    let mut usage = ModelUsage::new(
        role,
        tier,
        "fake-model",
        Some((1_000, 200)),
        price_of(tier),
        at,
        UsageOutcome::Ok,
    )
    .with_provider("anthropic");
    usage.cost = cost.to_owned();
    usage
}

/// A trail in a temporary directory, seeded with one decision record per call to
/// [`SpendTrail::append_cycle`].
pub struct SpendTrail {
    pub instance_id: InstanceId,
    pub trail: PathBuf,
    pub checkpoint: PathBuf,
    ids: SequenceIdGenerator,
    writer: TrailWriter,
    appended: u64,
}

impl SpendTrail {
    /// Files go in `dir`: `trail.jsonl` and `checkpoint.json`.
    pub fn new(dir: &Path) -> Self {
        let ids = SequenceIdGenerator::new();
        let instance_id = ids.next_id();
        let trail = dir.join("trail.jsonl");
        let checkpoint = dir.join("checkpoint.json");
        let clock = clock_at(FIRST_CLOSE);
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).expect("empty checkpoint");
        let writer =
            TrailWriter::open(&trail, &checkpoint, clock).expect("open the trail for writing");
        Self {
            instance_id,
            trail,
            checkpoint,
            ids,
            writer,
            appended: 0,
        }
    }

    /// Append one declined-cycle decision record (Market Analyst, News Analyst, Strategist) whose
    /// three usage entries cost `costs` (decimal strings, or `"unknown"`) and are stamped `at`.
    pub fn append_cycle(&mut self, at: OffsetDateTime, costs: [&str; 3]) {
        let mut record = decision_v7(&self.ids, self.instance_id, self.appended, V2Kind::Declined);
        let usage: Vec<ModelUsage> = record
            .base
            .base
            .usage
            .iter()
            .zip(costs)
            .map(|(u, cost)| usage_entry(u.role, cost, at))
            .collect();
        assert_eq!(
            usage.len(),
            costs.len(),
            "a declined cycle holds three usages"
        );
        record.base.base.ai_cost = ai_cost(&usage);
        record.base.base.usage = usage;
        self.writer
            .append_decision_v6(&record)
            .expect("append a record with usage");
        self.appended += 1;
    }

    /// Append one `ai_spend_event` of `kind` stamped `at`, whose figures are `figures`.
    pub fn append_event(
        &mut self,
        at: OffsetDateTime,
        kind: actrader::audit::spend_entry::SpendEventKind,
        figures: Value,
    ) {
        let Value::Object(figures) = figures else {
            panic!("figures are an object");
        };
        let entry = actrader::audit::spend_entry::AiSpendEventEntry::new(
            self.instance_id,
            at,
            kind,
            figures,
            "test",
        );
        self.writer
            .append_ai_spend_event(&entry)
            .expect("append an ai_spend_event");
    }
}
