//! Entry types stored inside envelopes: decision records, market snapshots, corrections (data-model.md §3).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};

use super::RECORD_FORMAT_VERSION;
use crate::ids::InstanceId;

/// Fixed text for the agent fields while no agents exist (data-model.md §3).
pub const NO_AGENTS: &str = "none (no agents in this version)";

/// The only skip reason of this feature.
pub const SKIP_CANDLE_CLOSE_LEARNED_LATE: &str = "candle_close_learned_late";

/// A decision entry that breaks a rule of data-model.md §3 or §4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError {
    pub field: &'static str,
    pub message: String,
}

impl RecordError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for RecordError {}

fn require_utc(field: &'static str, at: OffsetDateTime) -> Result<(), RecordError> {
    if at.offset() == UtcOffset::UTC {
        Ok(())
    } else {
        Err(RecordError::new(field, "must be a UTC time"))
    }
}

/// What the cycle concluded. `entry_proposed`, `position_action` and `abandoned` are reserved for
/// later features; this feature writes `no_action` and `skipped` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    NoAction,
    Skipped,
    EntryProposed,
    PositionAction,
    Abandoned,
}

impl Outcome {
    /// The name the outcome has in the trail and the operational log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoAction => "no_action",
            Self::Skipped => "skipped",
            Self::EntryProposed => "entry_proposed",
            Self::PositionAction => "position_action",
            Self::Abandoned => "abandoned",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Scheduled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feed {
    Live,
    Polling,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Versions {
    pub product: String,
    pub record_format: u32,
    pub agent_instructions: String,
    pub models: String,
}

impl Versions {
    /// The versions in force: this product, the current record format, no agents.
    pub fn current(product: impl Into<String>) -> Self {
        Self {
            product: product.into(),
            record_format: RECORD_FORMAT_VERSION,
            agent_instructions: NO_AGENTS.to_owned(),
            models: NO_AGENTS.to_owned(),
        }
    }

    fn validate(&self) -> Result<(), RecordError> {
        if self.record_format != RECORD_FORMAT_VERSION {
            return Err(RecordError::new("versions.record_format", "must be 1"));
        }
        if self.agent_instructions != NO_AGENTS || self.models != NO_AGENTS {
            return Err(RecordError::new(
                "versions",
                format!("agent_instructions and models must be \"{NO_AGENTS}\""),
            ));
        }
        Ok(())
    }
}

/// One closed candle, decimals as strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandleSnapshot {
    #[serde(with = "time::serde::rfc3339")]
    pub open_time: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub close_time: OffsetDateTime,
    pub open: String,
    pub high: String,
    pub low: String,
    pub close: String,
    pub volume: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesRange {
    pub first_open: Option<String>,
    pub last_open: Option<String>,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesSnapshot {
    pub interval: String,
    pub latest_closed: Option<CandleSnapshot>,
    pub range: SeriesRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Freshness {
    pub stale: bool,
    pub reasons: Vec<String>,
    pub bid_ask_age_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarmUp {
    pub complete: bool,
    pub remaining: BTreeMap<String, u64>,
}

/// Everything the cycle saw, copied by value. No floats: every number that is money or a price is
/// a decimal string (Constitution IV).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketSnapshot {
    pub pair: String,
    pub series: Vec<SeriesSnapshot>,
    /// Name → decimal string or `"unavailable"`.
    pub indicators: BTreeMap<String, String>,
    pub best_bid: Option<String>,
    pub best_ask: Option<String>,
    pub spread: Option<String>,
    pub recent_volume: Option<String>,
    pub freshness: Freshness,
    pub warm_up: WarmUp,
    /// `tick_size`, `step_size`, `min_qty`, `min_notional`, … as decimal strings.
    pub trading_rules: BTreeMap<String, String>,
    pub clock_offset_ms: Option<i64>,
    pub clock_flagged: bool,
    pub feed: Feed,
}

/// One Decision Record (`kind = "decision"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRecord {
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub cycle_time: OffsetDateTime,
    pub trigger: Trigger,
    #[serde(with = "time::serde::rfc3339")]
    pub candle_close_time: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub written_at: OffsetDateTime,
    pub written_late: bool,
    pub outcome: Outcome,
    pub skip_reason: Option<String>,
    pub cycle_duration_ms: u64,
    pub snapshot: MarketSnapshot,
    /// Resolved configuration: `{key: {value, source}}`.
    pub config: Map<String, Value>,
    /// Active limit values.
    pub limits: Map<String, Value>,
    pub versions: Versions,
}

impl DecisionRecord {
    /// Rules of data-model.md §3 that need only this record. Order across records
    /// (`candle_close_time` strictly increasing) is enforced where the chain is.
    pub fn validate(&self) -> Result<(), RecordError> {
        for (field, at) in [
            ("cycle_time", self.cycle_time),
            ("candle_close_time", self.candle_close_time),
            ("written_at", self.written_at),
        ] {
            require_utc(field, at)?;
        }
        let skipped = self.outcome == Outcome::Skipped;
        match (&self.skip_reason, skipped) {
            (Some(reason), true) if reason == SKIP_CANDLE_CLOSE_LEARNED_LATE => {}
            (Some(_), true) => {
                return Err(RecordError::new(
                    "skip_reason",
                    format!("must be \"{SKIP_CANDLE_CLOSE_LEARNED_LATE}\""),
                ));
            }
            (Some(_), false) => {
                return Err(RecordError::new(
                    "skip_reason",
                    "must be absent unless the outcome is skipped",
                ));
            }
            (None, true) => {
                return Err(RecordError::new(
                    "skip_reason",
                    "is required when the outcome is skipped",
                ));
            }
            (None, false) => {}
        }
        if self.written_late != skipped {
            return Err(RecordError::new(
                "written_late",
                "must be true exactly when the outcome is skipped",
            ));
        }
        if self.cycle_time < self.candle_close_time {
            return Err(RecordError::new(
                "cycle_time",
                "must not be before candle_close_time",
            ));
        }
        self.versions.validate()
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("record", format!("cannot be serialised: {e}")))
    }
}

/// A correction (`kind = "correction"`): a new entry that points back at an earlier one; the
/// earlier entry is never changed (FR-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub written_at: OffsetDateTime,
    pub corrects_seq: u64,
    pub corrects_record_id: InstanceId,
    /// The replaced fields, as a free-form JSON object.
    pub corrected: Map<String, Value>,
    pub reason: String,
}

impl Correction {
    /// Rules that need only this entry. `corrects_seq < own seq` and
    /// `corrects_record_id == record_id at corrects_seq` are checked against the chain.
    pub fn validate(&self) -> Result<(), RecordError> {
        require_utc("written_at", self.written_at)?;
        if self.corrects_seq < 1 {
            return Err(RecordError::new("corrects_seq", "must be at least 1"));
        }
        if self.reason.trim().is_empty() {
            return Err(RecordError::new("reason", "must not be empty"));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("correction", format!("cannot be serialised: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    fn snapshot() -> MarketSnapshot {
        MarketSnapshot {
            pair: "BTC/USDT".into(),
            series: vec![SeriesSnapshot {
                interval: "5m".into(),
                latest_closed: Some(CandleSnapshot {
                    open_time: datetime!(2026-12-20 16:00:00 UTC),
                    close_time: datetime!(2026-12-20 16:04:59.999 UTC),
                    open: "100.10".into(),
                    high: "101".into(),
                    low: "99.5".into(),
                    close: "100.9".into(),
                    volume: "12.345".into(),
                }),
                range: SeriesRange {
                    first_open: Some("2026-12-19T16:00:00Z".into()),
                    last_open: Some("2026-12-20T16:00:00Z".into()),
                    count: 289,
                },
            }],
            indicators: BTreeMap::from([
                ("sma_20".into(), "100.55".into()),
                ("rsi_14".into(), "unavailable".into()),
            ]),
            best_bid: Some("100.89".into()),
            best_ask: Some("100.91".into()),
            spread: Some("0.02".into()),
            recent_volume: None,
            freshness: Freshness {
                stale: false,
                reasons: vec![],
                bid_ask_age_ms: Some(120),
            },
            warm_up: WarmUp {
                complete: true,
                remaining: BTreeMap::new(),
            },
            trading_rules: BTreeMap::from([("tick_size".into(), "0.01".into())]),
            clock_offset_ms: Some(-4),
            clock_flagged: false,
            feed: Feed::Live,
        }
    }

    fn record() -> DecisionRecord {
        let ids = SequenceIdGenerator::new();
        let mut config = Map::new();
        config.insert(
            "interval".into(),
            serde_json::json!({"value": "5m", "source": "command line"}),
        );
        DecisionRecord {
            record_id: ids.next_id(),
            instance_id: ids.next_id(),
            cycle_time: datetime!(2026-12-20 16:05:00.2 UTC),
            trigger: Trigger::Scheduled,
            candle_close_time: datetime!(2026-12-20 16:05:00 UTC),
            written_at: datetime!(2026-12-20 16:05:00.3 UTC),
            written_late: false,
            outcome: Outcome::NoAction,
            skip_reason: None,
            cycle_duration_ms: 100,
            snapshot: snapshot(),
            config,
            limits: Map::new(),
            versions: Versions::current("0.1.0"),
        }
    }

    fn skipped() -> DecisionRecord {
        DecisionRecord {
            outcome: Outcome::Skipped,
            written_late: true,
            skip_reason: Some(SKIP_CANDLE_CLOSE_LEARNED_LATE.into()),
            ..record()
        }
    }

    #[test]
    fn decision_record_round_trips_with_every_field() {
        for r in [record(), skipped()] {
            let json = r.to_json().unwrap();
            let back: DecisionRecord = serde_json::from_str(&json).unwrap();
            assert_eq!(back, r);
            back.validate().unwrap();
        }
    }

    #[test]
    fn serialised_record_has_the_contract_fields_and_utc_z_times() {
        let value: Value = serde_json::from_str(&record().to_json().unwrap()).unwrap();
        let object = value.as_object().unwrap();
        for key in [
            "record_id",
            "instance_id",
            "cycle_time",
            "trigger",
            "candle_close_time",
            "written_at",
            "written_late",
            "outcome",
            "skip_reason",
            "cycle_duration_ms",
            "snapshot",
            "config",
            "limits",
            "versions",
        ] {
            assert!(object.contains_key(key), "missing {key}");
        }
        assert_eq!(object["trigger"], "scheduled");
        assert_eq!(object["outcome"], "no_action");
        assert_eq!(object["skip_reason"], Value::Null);
        assert_eq!(object["candle_close_time"], "2026-12-20T16:05:00Z");
        assert_eq!(object["versions"]["record_format"], 1);
        assert_eq!(object["versions"]["models"], NO_AGENTS);
    }

    #[test]
    fn snapshot_holds_decimals_as_strings_and_no_floats() {
        let value: Value = serde_json::to_value(snapshot()).unwrap();
        fn no_floats(v: &Value) {
            match v {
                Value::Number(n) => assert!(!n.is_f64(), "float {n}"),
                Value::Array(a) => a.iter().for_each(no_floats),
                Value::Object(o) => o.values().for_each(no_floats),
                _ => {}
            }
        }
        no_floats(&value);
        assert_eq!(value["best_bid"], "100.89");
        assert_eq!(value["series"][0]["latest_closed"]["close"], "100.9");
        assert_eq!(value["indicators"]["rsi_14"], "unavailable");
        assert_eq!(value["feed"], "live");
        assert_eq!(value["recent_volume"], Value::Null);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let mut value: Value = serde_json::from_str(&record().to_json().unwrap()).unwrap();
        value["surprise"] = Value::Bool(true);
        assert!(serde_json::from_value::<DecisionRecord>(value).is_err());
        let mut value: Value = serde_json::to_value(snapshot()).unwrap();
        value["surprise"] = Value::Bool(true);
        assert!(serde_json::from_value::<MarketSnapshot>(value).is_err());
    }

    #[test]
    fn outcome_vocabulary_includes_the_reserved_values() {
        for (text, outcome) in [
            ("no_action", Outcome::NoAction),
            ("skipped", Outcome::Skipped),
            ("entry_proposed", Outcome::EntryProposed),
            ("position_action", Outcome::PositionAction),
            ("abandoned", Outcome::Abandoned),
        ] {
            let json = format!("\"{text}\"");
            assert_eq!(serde_json::from_str::<Outcome>(&json).unwrap(), outcome);
            assert_eq!(serde_json::to_string(&outcome).unwrap(), json);
        }
        assert!(serde_json::from_str::<Outcome>("\"other\"").is_err());
    }

    #[test]
    fn trigger_accepts_only_scheduled() {
        assert!(serde_json::from_str::<Trigger>("\"scheduled\"").is_ok());
        assert!(serde_json::from_str::<Trigger>("\"manual\"").is_err());
    }

    #[test]
    fn skip_reason_is_present_exactly_when_skipped() {
        skipped().validate().unwrap();
        let mut r = skipped();
        r.skip_reason = None;
        assert_eq!(r.validate().unwrap_err().field, "skip_reason");
        let mut r = record();
        r.skip_reason = Some(SKIP_CANDLE_CLOSE_LEARNED_LATE.into());
        assert_eq!(r.validate().unwrap_err().field, "skip_reason");
        let mut r = skipped();
        r.skip_reason = Some("other".into());
        assert_eq!(r.validate().unwrap_err().field, "skip_reason");
    }

    #[test]
    fn written_late_is_true_exactly_when_skipped() {
        let mut r = record();
        r.written_late = true;
        assert_eq!(r.validate().unwrap_err().field, "written_late");
        let mut r = skipped();
        r.written_late = false;
        assert_eq!(r.validate().unwrap_err().field, "written_late");
    }

    #[test]
    fn cycle_time_may_not_precede_the_candle_close() {
        let mut r = record();
        r.cycle_time = datetime!(2026-12-20 16:04:59 UTC);
        assert_eq!(r.validate().unwrap_err().field, "cycle_time");
        r.cycle_time = r.candle_close_time;
        r.validate().unwrap();
    }

    #[test]
    fn times_must_be_utc() {
        let mut r = record();
        r.candle_close_time = datetime!(2026-12-20 13:05:00 -03:00);
        r.cycle_time = datetime!(2026-12-20 13:05:01 -03:00);
        assert_eq!(r.validate().unwrap_err().field, "cycle_time");
    }

    #[test]
    fn versions_are_fixed_in_this_feature() {
        let mut r = record();
        r.versions.record_format = 2;
        assert_eq!(r.validate().unwrap_err().field, "versions.record_format");
        let mut r = record();
        r.versions.models = "gpt".into();
        assert_eq!(r.validate().unwrap_err().field, "versions");
        let mut r = record();
        r.versions.agent_instructions = "x".into();
        assert!(r.validate().is_err());
    }

    fn correction() -> Correction {
        let ids = SequenceIdGenerator::new();
        Correction {
            record_id: ids.next_id(),
            instance_id: ids.next_id(),
            written_at: datetime!(2026-12-21 09:00:00 UTC),
            corrects_seq: 3,
            corrects_record_id: ids.next_id(),
            corrected: Map::from_iter([("outcome".to_owned(), Value::from("no_action"))]),
            reason: "snapshot mislabelled the feed".into(),
        }
    }

    #[test]
    fn correction_round_trips() {
        let c = correction();
        let back: Correction = serde_json::from_str(&c.to_json().unwrap()).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn correction_rules_hold() {
        let mut c = correction();
        c.corrects_seq = 0;
        assert_eq!(c.validate().unwrap_err().field, "corrects_seq");
        let mut c = correction();
        c.reason = "   ".into();
        assert_eq!(c.validate().unwrap_err().field, "reason");
        let mut c = correction();
        c.written_at = datetime!(2026-12-21 06:00:00 -03:00);
        assert_eq!(c.validate().unwrap_err().field, "written_at");
        let mut value = serde_json::to_value(correction()).unwrap();
        value["extra"] = Value::Null;
        assert!(serde_json::from_value::<Correction>(value).is_err());
        let mut value = serde_json::to_value(correction()).unwrap();
        value.as_object_mut().unwrap().remove("corrects_record_id");
        assert!(serde_json::from_value::<Correction>(value).is_err());
    }
}
