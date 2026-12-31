//! The format 9 spend entries (feature 012, contracts/trail-entries-v9.md): the Decision Record
//! `ai_spend` block, the `ai_spend_event` entry and the `ai_spend_skip` entry. Every amount is a
//! decimal string, never a float. Re-exported from [`super::record`].

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};

use super::record::RecordError;
use crate::ids::InstanceId;

/// `ai_spend_event` / `ai_spend_skip` body `v`; the record format that introduced them.
pub const SPEND_ENTRY_VERSION: u32 = 9;

/// The body `kind` of an `ai_spend_event` entry.
pub const AI_SPEND_EVENT_KIND: &str = "ai_spend_event";

/// The body `kind` of an `ai_spend_skip` entry.
pub const AI_SPEND_SKIP_KIND: &str = "ai_spend_skip";

/// How the cycle ran under the spend controls (data-model.md §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CycleMode {
    Full,
    Reduced,
    ReducedEscalated,
    MinimumSet,
    EndedBySpendCap,
    SkippedBySpendCap,
}

/// Spend over a window: the sum of the known costs, how many requests, how many had no
/// computable cost (data-model.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpendFigure {
    /// Decimal string.
    pub spend: String,
    pub requests: u64,
    pub unknown: u64,
}

/// A proposal the cap dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DroppedProposal {
    pub reason: String,
    pub proposal_ref: String,
}

/// What the news check found (data-model.md §10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrecheckNews {
    Quiet,
    NewItem,
    FetchFailed,
    Disabled,
}

/// The pre-check's verdict (data-model.md §10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrecheckVerdict {
    Reduce,
    Full { reasons: Vec<String> },
}

/// `PrecheckResult` as stored on a Decision Record (data-model.md §10); decimals are strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecheckRecord {
    pub price_move: String,
    pub avg_range_14: Option<String>,
    pub price_quiet: bool,
    pub volume_ratio: Option<String>,
    pub volume_quiet: bool,
    pub news: PrecheckNews,
    pub state_quiet: bool,
    pub first_after_start: bool,
    pub consecutive_reduced: u8,
    pub compared_cycle: String,
    pub verdict: PrecheckVerdict,
}

/// The Decision Record `ai_spend` block (format 9 only; data-model.md §11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiSpend {
    pub cycle_cost: String,
    pub cycle_unknown: u64,
    pub invocations: u64,
    pub cycle_mode: CycleMode,
    pub day: SpendFigure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<String>,
    pub rolling_30d: SpendFigure,
    pub rolling_30d_pct: String,
    /// `full`, `partial` or `not_enforced`.
    pub enforcement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<PrecheckRecord>,
    /// Why a reduced cycle went on as a full one (`cycle_mode` `reduced_escalated` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_proposal: Option<DroppedProposal>,
    pub agents_run: Vec<String>,
    pub agents_not_run: Vec<String>,
}

fn decimal_ok(field: &'static str, text: &str) -> Result<(), RecordError> {
    text.parse::<Decimal>()
        .map(|_| ())
        .map_err(|_| RecordError::new(field, "must be a decimal string"))
}

impl SpendFigure {
    fn validate(&self, field: &'static str) -> Result<(), RecordError> {
        decimal_ok(field, &self.spend)
    }
}

impl AiSpend {
    /// Every amount parses as a decimal; a cycle that ended on the cap has no agents past the cut.
    pub fn validate(&self) -> Result<(), RecordError> {
        decimal_ok("ai_spend.cycle_cost", &self.cycle_cost)?;
        decimal_ok("ai_spend.rolling_30d_pct", &self.rolling_30d_pct)?;
        self.day.validate("ai_spend.day")?;
        self.rolling_30d.validate("ai_spend.rolling_30d")?;
        if let Some(cap) = &self.cap {
            decimal_ok("ai_spend.cap", cap)?;
        }
        Ok(())
    }
}

/// What an `ai_spend_event` entry reports (contracts/trail-entries-v9.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendEventKind {
    DailyCapReached,
    DailyCapReset,
    WarningRaised,
    WarningCleared,
    HaltTripped,
    HaltResumed,
    EnforcementChanged,
    ProposedCapInForce,
    UsageUnwritable,
    SettingsAtStart,
}

fn check_common(
    kind: &str,
    expected: &'static str,
    v: u32,
    at: OffsetDateTime,
) -> Result<(), RecordError> {
    if kind != expected {
        return Err(RecordError::new("kind", format!("must be {expected}")));
    }
    if v != SPEND_ENTRY_VERSION {
        return Err(RecordError::new("v", "must be 9"));
    }
    if at.offset() != UtcOffset::UTC {
        return Err(RecordError::new("at", "must be a UTC time"));
    }
    Ok(())
}

/// An `ai_spend_event` entry (`kind = "ai_spend_event"`, envelope `v = 9`, body `v = 9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiSpendEventEntry {
    pub kind: String,
    pub v: u32,
    pub record_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub event: SpendEventKind,
    /// Decimal strings by name (`day`, `cap`, `rolling_30d`, `pct`, `allocation`); for
    /// `settings_at_start` also the cap and per-tier prices with their sources.
    pub figures: Map<String, Value>,
    pub detail: String,
}

impl AiSpendEventEntry {
    pub fn new(
        record_id: InstanceId,
        at: OffsetDateTime,
        event: SpendEventKind,
        figures: Map<String, Value>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            kind: AI_SPEND_EVENT_KIND.to_owned(),
            v: SPEND_ENTRY_VERSION,
            record_id,
            at,
            event,
            figures,
            detail: detail.into(),
        }
    }

    pub fn validate(&self) -> Result<(), RecordError> {
        check_common(&self.kind, AI_SPEND_EVENT_KIND, self.v, self.at)?;
        if self.figures.values().any(Value::is_number) {
            return Err(RecordError::new("figures", "amounts are decimal strings"));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("ai_spend_event", format!("cannot be serialised: {e}")))
    }

    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let entry: Self = serde_json::from_str(text)
            .map_err(|e| RecordError::new("ai_spend_event", e.to_string()))?;
        entry.validate()?;
        Ok(entry)
    }
}

/// An `ai_spend_skip` entry: a cycle skipped by the cap with no position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiSpendSkipEntry {
    pub kind: String,
    pub v: u32,
    pub record_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub cycle_id: String,
    pub reason: String,
    /// Decimal string; `0` for a skipped cycle.
    pub cost: String,
}

impl AiSpendSkipEntry {
    pub fn new(
        record_id: InstanceId,
        at: OffsetDateTime,
        cycle_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            kind: AI_SPEND_SKIP_KIND.to_owned(),
            v: SPEND_ENTRY_VERSION,
            record_id,
            at,
            cycle_id: cycle_id.into(),
            reason: reason.into(),
            cost: "0".to_owned(),
        }
    }

    pub fn validate(&self) -> Result<(), RecordError> {
        check_common(&self.kind, AI_SPEND_SKIP_KIND, self.v, self.at)?;
        decimal_ok("cost", &self.cost)
    }

    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("ai_spend_skip", format!("cannot be serialised: {e}")))
    }

    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let entry: Self = serde_json::from_str(text)
            .map_err(|e| RecordError::new("ai_spend_skip", e.to_string()))?;
        entry.validate()?;
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    fn figure(spend: &str) -> SpendFigure {
        SpendFigure {
            spend: spend.into(),
            requests: 30,
            unknown: 0,
        }
    }

    #[test]
    fn the_ai_spend_block_round_trips_with_string_amounts() {
        let block = AiSpend {
            cycle_cost: "0.0342".into(),
            cycle_unknown: 0,
            invocations: 4,
            cycle_mode: CycleMode::EndedBySpendCap,
            day: figure("2.95"),
            cap: Some("3.00".into()),
            rolling_30d: figure("12.34"),
            rolling_30d_pct: "1.234".into(),
            enforcement: "full".into(),
            precheck: None,
            escalation_reason: None,
            dropped_proposal: Some(DroppedProposal {
                reason: "daily AI spend cap reached".into(),
                proposal_ref: "p1".into(),
            }),
            agents_run: vec!["market_analyst".into()],
            agents_not_run: vec!["strategist".into()],
        };
        block.validate().unwrap();
        let json = serde_json::to_value(&block).unwrap();
        assert_eq!(json["cycle_mode"], "ended_by_spend_cap");
        assert_eq!(json["day"]["spend"], "2.95");
        assert_eq!(serde_json::from_value::<AiSpend>(json).unwrap(), block);
    }

    #[test]
    fn an_event_and_a_skip_round_trip_and_refuse_foreign_kinds() {
        let ids = SequenceIdGenerator::new();
        let at = datetime!(2026-12-30 09:00:00 UTC);
        let mut figures = Map::new();
        figures.insert("day".into(), Value::String("3.02".into()));
        let event = AiSpendEventEntry::new(
            ids.next_id(),
            at,
            SpendEventKind::DailyCapReached,
            figures,
            "cap reached",
        );
        let json = event.to_json().unwrap();
        assert!(json.contains(r#""kind":"ai_spend_event""#) && json.contains(r#""v":9"#));
        assert_eq!(AiSpendEventEntry::from_json(&json).unwrap(), event);
        assert!(AiSpendSkipEntry::from_json(&json).is_err());

        let skip = AiSpendSkipEntry::new(ids.next_id(), at, "c1", "daily AI spend cap reached");
        let json = skip.to_json().unwrap();
        assert_eq!(AiSpendSkipEntry::from_json(&json).unwrap(), skip);
        assert_eq!(skip.cost, "0");
    }

    #[test]
    fn a_numeric_amount_is_refused() {
        let ids = SequenceIdGenerator::new();
        let mut figures = Map::new();
        figures.insert("day".into(), Value::from(3.02));
        let event = AiSpendEventEntry::new(
            ids.next_id(),
            datetime!(2026-12-30 09:00:00 UTC),
            SpendEventKind::WarningRaised,
            figures,
            "",
        );
        assert!(event.to_json().is_err());
    }
}
