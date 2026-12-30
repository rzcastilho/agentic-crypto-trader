//! Entry types stored inside envelopes: decision records, market snapshots, corrections (data-model.md §3).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};

use rust_decimal::Decimal;

use super::RECORD_FORMAT_V1;
pub use super::approval_entry::*;
pub use super::execution_entry::*;
pub use super::operator_action::{
    ActionValues, AiSpendChange, KillDetail, OPERATOR_ACTION_ENTRY_V1, OPERATOR_ACTION_ENTRY_V2,
    OPERATOR_ACTION_ENTRY_VERSION, OPERATOR_ACTION_ENVELOPE_VERSION,
    OPERATOR_ACTION_ENVELOPE_VERSION_V2, OPERATOR_ACTION_ENVELOPE_VERSION_V3, OperatorActionEntry,
    OperatorDecisionRef, Refusal, SettingsChange, SettingsChangeKind, SettingsPromoted,
    envelope_version_for,
};
pub use super::spend_entry::*;
use crate::agents::roles::{AgentRole, Confidence, EntryMethod, ModelTier, VerdictKind, View};
pub use crate::agents::strategy_profiles::StrategyChoice;
use crate::agents::strategy_profiles::StrategyProfile;
use crate::approval::request::RequestId;
use crate::gateway::usage::{ModelUsage, UsageOutcome};
use crate::ids::InstanceId;
use crate::policy::PolicyEvaluation;
use crate::policy::input::decimal_opt;
use crate::policy::risk_state::{
    HaltRule, PeakChoice, ResumeCondition, RiskEventKind, RiskStateSummary,
};

/// Fixed text for the agent fields while no agents exist (data-model.md §3).
pub const NO_AGENTS: &str = "none (no agents in this version)";

/// The only skip reason of this feature.
pub const SKIP_CANDLE_CLOSE_LEARNED_LATE: &str = "candle_close_learned_late";

/// `outcome_reason.detail` of a cycle skipped because the previous one was still running.
pub const SKIP_PREVIOUS_CYCLE_STILL_RUNNING: &str = "previous_cycle_still_running";

/// A decision entry that breaks a rule of data-model.md §3 or §4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError {
    pub field: &'static str,
    pub message: String,
}

impl RecordError {
    pub(crate) fn new(field: &'static str, message: impl Into<String>) -> Self {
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
    /// A price-move event cycle (feature 006, FR-023); written from format 4.
    Event,
    /// An Operator-requested cycle (feature 010); written from format 7.
    Requested,
    /// An Operator action: manual close, cancel entry, tighten stop (feature 010, format 7).
    Operator,
    /// The kill switch's own record (feature 010, format 7).
    KillSwitch,
}

/// Who caused a Decision Record (format 7, feature 010). Absent in formats 1-6, read as `agents`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Initiator {
    #[default]
    Agents,
    Operator,
    KillSwitch,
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
            record_format: RECORD_FORMAT_V1,
            agent_instructions: NO_AGENTS.to_owned(),
            models: NO_AGENTS.to_owned(),
        }
    }

    fn validate(&self) -> Result<(), RecordError> {
        if self.record_format != RECORD_FORMAT_V1 {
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

// ---------------------------------------------------------------------------------------------
// Decision Record v2 (feature 004, data-model.md §1, §6-§10)
// ---------------------------------------------------------------------------------------------

/// Record format of `DecisionRecordV2`.
pub const RECORD_FORMAT_V2: u32 = 2;

/// The third record format (feature 005): format 2 plus the policy evaluations.
pub const RECORD_FORMAT_V3: u32 = 3;

/// `DecisionRecordV3.policy_note` for an outcome with nothing to evaluate.
pub const NO_POLICY_EVALUATION: &str = "no policy evaluation: nothing to act on";

/// `versions.strategy_profile` of this feature.
pub const STRATEGY_PROFILE: &str = "trend_following@1";

/// Most model invocations one cycle may use (spec FR-029).
pub const MAX_INVOCATIONS: usize = 6;

/// `outcome_reason` of a v1 record read through the v2 view.
pub const NO_AGENTS_IN_THIS_VERSION: &str = "no_agents_in_this_version";

/// Why a cycle was skipped (data-model.md §1 `SkipReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    CandleCloseLearnedLate,
    PreviousCycleStillRunning,
    /// The daily AI spend cap is reached and no position is open: no agent was invoked (012).
    /// Named apart from [`NoActionReason::DailySpendCapReached`]: `Reason` is untagged.
    AiSpendCapSkipped,
}

/// Why a cycle ended with no action (data-model.md §1 `NoActionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoActionReason {
    StrategistDeclined,
    HoldWithNoOpenPosition,
    ValidationFailed,
    InvocationLimitReached,
    VetoedTwice,
    NoRevisionOfferedAfterVeto,
    PositionTooSmallToTrade,
    /// A `reduce` below the minimum is stored as given but counted as a veto.
    ReducedBelowMinimum,
    WarmUpIncomplete,
    MarketDataStale,
    CapitalUnavailable,
    InstanceNotRunning,
    InvalidPositionAction,
    EntryWhilePositionOpen,
    /// The cycle was an event cycle, which may only manage the position (FR-023).
    EntryNotPermittedInEventCycle,
    /// The Instance is Halted with a position, so the cycle may only manage it (FR-026).
    EntryNotPermittedWhileHalted,
    /// Another Approval Request is already pending, so this entry is discarded (FR-010).
    ApprovalRequestPending,
    /// The Approval Request could not be recorded, so nothing was parked or placed (FR-024).
    ApprovalRequestNotRecorded,
    /// The daily AI spend cap was reached, so no entry could proceed (feature 012, FR-012).
    DailySpendCapReached,
    /// A reduced cycle: the pre-check found the market quiet and the Market Analyst agreed
    /// (feature 012, FR-019).
    QuietMarket,
}

impl NoActionReason {
    /// The Decision Record `discard.reason` of an entry the cycle was not allowed to make.
    pub fn entry_discard(self) -> Option<&'static str> {
        match self {
            Self::EntryNotPermittedInEventCycle => Some("entries_not_permitted_in_event_cycle"),
            Self::EntryNotPermittedWhileHalted => Some("entries_not_permitted_while_halted"),
            Self::ApprovalRequestPending => Some("approval_request_pending"),
            Self::ApprovalRequestNotRecorded => Some("approval_request_not_recorded"),
            _ => None,
        }
    }
}

/// Why a cycle was abandoned (data-model.md §1 `AbandonReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbandonReason {
    CycleDeadlineReached,
    ProviderFailure,
    RequestRefusedSecretInContent,
    /// The Operator's kill switch abandoned the cycle (format 7, feature 010).
    Kill,
}

/// The one reason of a v1 record read through the v2 view; never stored in a v2 record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyReason {
    NoAgentsInThisVersion,
}

/// The reason of an `entry_proposed` outcome that did not go straight to the Executor (record
/// format 6, feature 009). The outcome stays `entry_proposed`; the request is named by the
/// record's `approval_request_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalReason {
    AwaitingApproval,
    /// The pending request was cancelled by the kill switch (format 7, feature 010).
    KillSwitch,
}

/// A reason from any of the closed sets; the sets share no value, so the text alone says
/// which one it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reason {
    NoAction(NoActionReason),
    Abandoned(AbandonReason),
    Skipped(SkipReason),
    Legacy(LegacyReason),
    Approval(ApprovalReason),
}

/// `outcome_reason`: the closed reason plus free `detail` (e.g. which agent failed and why).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeReason {
    pub reason: Reason,
    pub detail: String,
}

/// The only side this feature knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
}

/// What the Operator-visible figures of one agent invocation looked like (data-model.md §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSummary {
    pub snapshot_bytes: u64,
    pub prior_outputs: Vec<AgentRole>,
    pub discrepancies_given: u32,
    pub disagreement_given: bool,
}

/// One agent invocation (data-model.md §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentReport {
    pub role: AgentRole,
    pub model: String,
    pub tier: ModelTier,
    pub instructions_version: String,
    /// `1`, or `2` for the validation retry.
    pub attempt: u8,
    pub input_summary: InputSummary,
    /// The tool input as received, kept for replay; `null` when none came back.
    pub raw_output: Option<Value>,
    pub structured_output: Option<Value>,
    pub validation_error: Option<String>,
    pub reasoning: String,
    pub reasoning_truncated_chars: u64,
    pub confidence: Option<Confidence>,
    pub invalidation: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    /// Index of this report's last request in `usage`; `null` when no request was made.
    pub usage_ref: Option<usize>,
    pub transport_retry: bool,
}

/// A `{key, value}` citation of the Agent Snapshot.
pub type Evidence = crate::agents::roles::EvidenceItem;

/// The Strategist's entry proposal with the system's figures (data-model.md §6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizedTradeProposal {
    pub side: Side,
    pub entry_method: EntryMethod,
    pub reference_price: String,
    pub tolerance: String,
    pub stop_price: String,
    pub target_price: Option<String>,
    pub time_exit_candles: Option<u32>,
    pub confidence: Confidence,
    pub rationale: String,
    pub evidence: Vec<Evidence>,
    pub requested_quantity: Option<String>,
    /// Best ask (market) or limit price.
    pub effective_reference_price: String,
    pub fee_rate: String,
    pub slippage: String,
    pub risk_fraction: String,
    pub per_unit_risk: String,
    pub computed_quantity: String,
    pub quantity: String,
    pub order_value: String,
    pub max_loss: String,
    /// Four decimal places, or `"not_applicable"`.
    pub reward_to_risk: String,
    pub flags: Vec<String>,
    /// `0` original, `1` revised.
    pub revision: u8,
}

/// The Risk Manager's answer to one proposal (data-model.md §5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskVerdict {
    pub verdict: VerdictKind,
    /// Present exactly when `verdict = reduce`.
    pub quantity: Option<String>,
    pub reasons: Vec<String>,
    pub concerns: Vec<String>,
    pub reasoning: String,
    pub invalidation: String,
}

/// An agent's statement that does not match the snapshot (data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discrepancy {
    pub role: AgentRole,
    pub key: String,
    pub stated: String,
    /// The snapshot's value, or `"not in snapshot"`.
    pub computed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewConfidence {
    pub view: View,
    pub confidence: Confidence,
}

/// Present when one analyst is `bullish` and the other `bearish`; strong when both are at least
/// `medium` (data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disagreement {
    pub present: bool,
    pub strong: bool,
    pub market: ViewConfidence,
    pub news: ViewConfidence,
}

/// A setting- or state-changing attempt found in agent output and ignored (research B15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IgnoredControlAttempt {
    pub role: AgentRole,
    pub key_path: String,
    /// At most 200 characters.
    pub attempted: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationError {
    pub role: AgentRole,
    pub attempt: u8,
    pub error: String,
}

/// `versions` of a v2 record (data-model.md §10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionsV2 {
    pub product: String,
    pub record_format: u32,
    pub agent_instructions: BTreeMap<AgentRole, String>,
    pub models: BTreeMap<AgentRole, String>,
    pub strategy_profile: String,
}

impl VersionsV2 {
    /// Versions in force with no agent involved (empty maps).
    pub fn without_agents(product: impl Into<String>) -> Self {
        Self {
            product: product.into(),
            record_format: RECORD_FORMAT_V2,
            agent_instructions: BTreeMap::new(),
            models: BTreeMap::new(),
            strategy_profile: STRATEGY_PROFILE.to_owned(),
        }
    }
}

/// One Decision Record, format 2 (`kind = "decision"`, envelope `v = 2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRecordV2 {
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
    pub skip_reason: Option<SkipReason>,
    pub cycle_duration_ms: u64,
    pub snapshot: MarketSnapshot,
    pub config: Map<String, Value>,
    pub limits: Map<String, Value>,
    pub versions: VersionsV2,

    pub agents_ran: bool,
    /// Absent for `entry_proposed`, which needs no explanation.
    pub outcome_reason: Option<OutcomeReason>,
    /// The bounded snapshot the agents were given; `null` when they did not run.
    pub agent_snapshot: Option<Value>,
    /// Indexes into `agent_snapshot.news.items` that matched an instruction pattern.
    pub flagged_news: Vec<usize>,
    pub reports: Vec<AgentReport>,
    pub disagreement: Option<Disagreement>,
    pub proposals: Vec<SizedTradeProposal>,
    pub verdicts: Vec<RiskVerdict>,
    /// Never written in this feature: no position can exist.
    pub position_action: Option<Value>,
    pub discrepancies: Vec<Discrepancy>,
    pub ignored_control_attempts: Vec<IgnoredControlAttempt>,
    pub validation_errors: Vec<ValidationError>,
    pub invocations: u8,
    pub usage: Vec<ModelUsage>,
    /// Decimal string, or `"unknown"`.
    pub ai_cost: String,
    #[serde(with = "time::serde::rfc3339")]
    pub deadline: OffsetDateTime,
    /// `true` when `outcome = entry_proposed`: a proposal only, nothing was permitted (FR-022).
    pub pending_policy: bool,
}

fn decimal_field(field: &'static str, text: &str) -> Result<Decimal, RecordError> {
    text.parse::<Decimal>()
        .map_err(|_| RecordError::new(field, format!("\"{text}\" is not a decimal")))
}

/// One Decision Record, format 3 (`kind = "decision"`, envelope `v = 3`): every format 2 field
/// (`base`, with `versions.record_format = 3` and `pending_policy = false`) plus the policy
/// evaluations, a note when there was nothing to evaluate, and the risk state at evaluation time.
///
/// Stored as one flat JSON object. The three added fields are split off on read and the rest is
/// read as a strict [`DecisionRecordV2`], so unknown fields stay an error.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRecordV3 {
    pub base: DecisionRecordV2,
    /// One per evaluated action; empty when nothing was acted on.
    pub policy_evaluations: Vec<PolicyEvaluation>,
    /// `Some(NO_POLICY_EVALUATION)` when `policy_evaluations` is empty.
    pub policy_note: Option<String>,
    pub risk_state: Option<RiskStateSummary>,
}

const V3_FIELDS: [&str; 3] = ["policy_evaluations", "policy_note", "risk_state"];

impl DecisionRecordV3 {
    /// The format 3 view of a format 1 or 2 record, as read: no evaluations, no note, no risk
    /// state. Stored bytes are never rewritten.
    pub fn upgrade(base: DecisionRecordV2) -> Self {
        Self {
            base,
            policy_evaluations: Vec::new(),
            policy_note: None,
            risk_state: None,
        }
    }

    /// A record about to be written: format 3, policy not pending.
    pub fn new(
        mut base: DecisionRecordV2,
        policy_evaluations: Vec<PolicyEvaluation>,
        policy_note: Option<String>,
        risk_state: Option<RiskStateSummary>,
    ) -> Self {
        base.versions.record_format = RECORD_FORMAT_V3;
        base.pending_policy = false;
        Self {
            base,
            policy_evaluations,
            policy_note,
            risk_state,
        }
    }

    /// The rules of contracts/trail-entries-v3.md on top of the format 2 ones.
    pub fn validate(&self) -> Result<(), RecordError> {
        if self.base.versions.record_format != RECORD_FORMAT_V3 {
            return Err(RecordError::new("versions.record_format", "must be 3"));
        }
        self.base.validate()?;
        self.validate_policy_fields()
    }

    /// The policy-field rules shared by formats 3 and 4 (the format 2 body is validated apart).
    fn validate_policy_fields(&self) -> Result<(), RecordError> {
        let acts = matches!(
            self.base.outcome,
            Outcome::EntryProposed | Outcome::PositionAction
        );
        if acts {
            if self.policy_evaluations.is_empty() {
                return Err(RecordError::new(
                    "policy_evaluations",
                    "an outcome with an action to evaluate needs at least one evaluation",
                ));
            }
            if self.policy_note.is_some() {
                return Err(RecordError::new(
                    "policy_note",
                    "must be absent when there is an evaluation",
                ));
            }
        } else {
            if !self.policy_evaluations.is_empty() {
                return Err(RecordError::new(
                    "policy_evaluations",
                    "must be empty when there is nothing to act on",
                ));
            }
            if self.policy_note.is_none() {
                return Err(RecordError::new(
                    "policy_note",
                    "must say there was no evaluation when there is nothing to act on",
                ));
            }
        }
        for evaluation in &self.policy_evaluations {
            evaluation
                .validate()
                .map_err(|e| RecordError::new("policy_evaluations", e.to_string()))?;
            if evaluation.cycle_id != *self.base.record_id.as_uuid() {
                return Err(RecordError::new(
                    "policy_evaluations",
                    "an evaluation names the cycle that holds it",
                ));
            }
        }
        Ok(())
    }

    /// The flat JSON object: every format 2 field plus the three policy fields. No validation, so
    /// it also shows a record upgraded on read.
    pub fn to_value(&self) -> Result<Value, RecordError> {
        let fail =
            |e: serde_json::Error| RecordError::new("record", format!("cannot be serialised: {e}"));
        let Value::Object(mut object) = serde_json::to_value(&self.base).map_err(fail)? else {
            return Err(RecordError::new("record", "is not an object"));
        };
        object.insert(
            "policy_evaluations".into(),
            serde_json::to_value(&self.policy_evaluations).map_err(fail)?,
        );
        object.insert(
            "policy_note".into(),
            serde_json::to_value(&self.policy_note).map_err(fail)?,
        );
        object.insert(
            "risk_state".into(),
            serde_json::to_value(&self.risk_state).map_err(fail)?,
        );
        Ok(Value::Object(object))
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(&self.to_value()?)
            .map_err(|e| RecordError::new("record", format!("cannot be serialised: {e}")))
    }

    /// Read a stored format 3 entry: the three added fields are required, everything else must
    /// be a valid format 2 body.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let fail = |e: serde_json::Error| RecordError::new("record", e.to_string());
        let Value::Object(object) = serde_json::from_str::<Value>(text).map_err(fail)? else {
            return Err(RecordError::new("record", "is not an object"));
        };
        let record = Self::from_object(object)?;
        record.validate()?;
        Ok(record)
    }

    /// Split the three added fields off `object` and read the rest as a strict format 2 body.
    /// No validation.
    fn from_object(mut object: Map<String, Value>) -> Result<Self, RecordError> {
        let fail = |e: serde_json::Error| RecordError::new("record", e.to_string());
        let mut take = |name: &'static str| {
            object
                .remove(name)
                .ok_or_else(|| RecordError::new(name, "is missing"))
        };
        let [evaluations, note, risk] = V3_FIELDS.map(&mut take);
        let record = Self {
            policy_evaluations: serde_json::from_value(evaluations?).map_err(fail)?,
            policy_note: serde_json::from_value(note?).map_err(fail)?,
            risk_state: serde_json::from_value(risk?).map_err(fail)?,
            base: serde_json::from_value(Value::Object(object)).map_err(fail)?,
        };
        Ok(record)
    }
}

// ---------------------------------------------------------------------------------------------
// Decision Record v4 (feature 006, contracts/trail-entries-v4.md)
// ---------------------------------------------------------------------------------------------

/// The fourth record format (feature 006): format 3 plus the event-cycle fields.
pub const RECORD_FORMAT_V4: u32 = 4;
/// Format 4 plus the provider name in every usage entry (feature 008). Same in-memory type.
pub const RECORD_FORMAT_V5: u32 = 5;
/// Format 5 plus the approval gate (feature 009): outcome reason `awaiting_approval` with
/// `approval_request_id`, and the discard reasons `approval_request_pending` and
/// `approval_request_not_recorded`. Same in-memory type.
pub const RECORD_FORMAT_V6: u32 = 6;
/// Format 6 plus the Operator control fields (feature 010): `initiator`, the triggers
/// `requested`, `operator` and `kill_switch`, the abandon reason `kill` and the approval reason
/// `kill_switch`. Same in-memory type.
pub const RECORD_FORMAT_V7: u32 = 7;
/// Format 7 plus the strategy profile (feature 011): `strategy_choice`, any shipped
/// `versions.strategy_profile`, and the `operator_action` body v2. Same in-memory type.
pub const RECORD_FORMAT_V8: u32 = 8;
/// Format 8 plus AI spend controls (feature 012): the Decision Record `ai_spend` block, the
/// `ai_spend_event` and `ai_spend_skip` entries, and the `operator_action` body v3. Same in-memory
/// type.
pub const RECORD_FORMAT_V9: u32 = 9;

/// Which outcomes a cycle may produce (`DecisionRecordV4.allowed_outcomes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedOutcomes {
    All,
    /// Event cycles and Halted-with-position cycles.
    PositionActionsOnly,
}

/// What a discarded cycle was going to do (`Discard.original_decision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginalDecision {
    Entry,
    PositionAction,
}

/// Discard reasons written in a Decision Record, before policy evaluation.
pub const PRE_POLICY_DISCARD_REASONS: [&str; 8] = [
    "exceeds_held",
    "stop_not_tighter",
    "no_position",
    "position_exists",
    "entries_not_permitted_in_event_cycle",
    "entries_not_permitted_while_halted",
    "approval_request_pending",
    "approval_request_not_recorded",
];

/// The discard reasons that exist only from record format 6.
pub const FORMAT_6_DISCARD_REASONS: [&str; 2] =
    ["approval_request_pending", "approval_request_not_recorded"];

/// Discard reasons written in an `execution/action_discarded` entry, at execution.
pub const EXECUTION_DISCARD_REASONS: [&str; 3] =
    ["insufficient_cash", "nonconforming", "no_entry_order"];

/// An outcome discarded before policy evaluation; the cycle's outcome is then `no_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discard {
    /// One of [`PRE_POLICY_DISCARD_REASONS`].
    pub reason: String,
    #[serde(with = "decimal_opt")]
    pub requested: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub held: Option<Decimal>,
    pub original_decision: OriginalDecision,
}

/// One Decision Record, format 4 (`kind = "decision"`, envelope `v = 4`): every format 3 field
/// (`base`, with `versions.record_format = 4`; `base.base.trigger` may now be `event`) plus
/// `event_reference_bid`, `allowed_outcomes` and `discard`. Stored as one flat JSON object.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRecordV4 {
    pub base: DecisionRecordV3,
    /// Price recorded at the previous cycle's start (event cycles only).
    pub event_reference_bid: Option<Decimal>,
    pub allowed_outcomes: AllowedOutcomes,
    pub discard: Option<Discard>,
    /// The Approval Request this entry waits on (format 6, outcome reason `awaiting_approval`).
    pub approval_request_id: Option<RequestId>,
    /// Who caused this record (format 7); `agents` for every earlier format.
    pub initiator: Initiator,
    /// The profile the cycle ran under (format 8). `None` on a record read from an earlier
    /// format; [`DecisionRecordV4::strategy_choice`] then gives `trend_following@1`.
    pub strategy_choice: Option<StrategyChoice>,
    /// The spend figures of the cycle (format 9). `None` on a record read from an earlier format.
    pub ai_spend: Option<AiSpend>,
}

/// Stored from format 9 on; absent on an earlier record.
const AI_SPEND_FIELD: &str = "ai_spend";

/// Stored from format 8 on; absent means `trend_following@1` with no style.
const STRATEGY_CHOICE_FIELD: &str = "strategy_choice";

/// Stored from format 7 on; absent means `agents`.
const INITIATOR_FIELD: &str = "initiator";

/// Stored only when present, so a format 4 or 5 body is byte-for-byte what it was.
const APPROVAL_REQUEST_ID_FIELD: &str = "approval_request_id";

const V4_FIELDS: [&str; 3] = ["event_reference_bid", "allowed_outcomes", "discard"];

impl DecisionRecordV4 {
    /// The format 4 view of a format 1-3 record, as read: scheduled, no reference bid, all
    /// outcomes allowed, nothing discarded. Stored bytes are never rewritten.
    pub fn upgrade(base: DecisionRecordV3) -> Self {
        Self {
            base,
            event_reference_bid: None,
            allowed_outcomes: AllowedOutcomes::All,
            discard: None,
            approval_request_id: None,
            initiator: Initiator::Agents,
            strategy_choice: None,
            ai_spend: None,
        }
    }

    /// The cycle's spend figures (format 9).
    #[must_use]
    pub fn with_ai_spend(mut self, ai_spend: AiSpend) -> Self {
        self.ai_spend = Some(ai_spend);
        self
    }

    /// The profile this record's cycle ran under; `trend_following@1` for an earlier format.
    pub fn strategy_choice(&self) -> StrategyChoice {
        self.strategy_choice.unwrap_or_default()
    }

    /// The cycle ran under `choice`; `versions.strategy_profile` follows it (format 8).
    #[must_use]
    pub fn with_strategy(mut self, choice: StrategyChoice) -> Self {
        self.base.base.versions.strategy_profile = choice.profile().id();
        self.strategy_choice = Some(choice);
        self
    }

    /// A record about to be written: format 9.
    pub fn new(
        mut base: DecisionRecordV3,
        event_reference_bid: Option<Decimal>,
        allowed_outcomes: AllowedOutcomes,
        discard: Option<Discard>,
    ) -> Self {
        base.base.versions.record_format = RECORD_FORMAT_V9;
        let choice = StrategyChoice::default();
        base.base.versions.strategy_profile = choice.profile().id();
        Self {
            base,
            event_reference_bid,
            allowed_outcomes,
            discard,
            approval_request_id: None,
            initiator: Initiator::Agents,
            strategy_choice: Some(choice),
            ai_spend: None,
        }
    }

    /// This record's entry waits on `request`: outcome reason `awaiting_approval` (format 6).
    #[must_use]
    pub fn awaiting_approval(mut self, request: RequestId) -> Self {
        self.base.base.outcome_reason = Some(OutcomeReason {
            reason: Reason::Approval(ApprovalReason::AwaitingApproval),
            detail: "the entry waits for the Operator's decision".to_owned(),
        });
        self.approval_request_id = Some(request);
        self
    }

    /// This record was caused by `initiator` (format 7).
    #[must_use]
    pub fn initiated_by(mut self, initiator: Initiator) -> Self {
        self.initiator = initiator;
        self
    }

    /// A scheduled cycle's record: every outcome allowed, nothing discarded.
    pub fn scheduled(base: DecisionRecordV3) -> Self {
        Self::new(base, None, AllowedOutcomes::All, None)
    }

    /// The rules of contracts/trail-entries-v4.md on top of the format 3 ones.
    pub fn validate(&self) -> Result<(), RecordError> {
        if !matches!(
            self.base.base.versions.record_format,
            RECORD_FORMAT_V4
                | RECORD_FORMAT_V5
                | RECORD_FORMAT_V6
                | RECORD_FORMAT_V7
                | RECORD_FORMAT_V8
                | RECORD_FORMAT_V9
        ) {
            return Err(RecordError::new(
                "versions.record_format",
                "must be 4, 5, 6, 7, 8 or 9",
            ));
        }
        self.validate_format_7()?;
        self.validate_format_8()?;
        self.validate_format_9()?;
        self.validate_approval()?;
        self.base.base.validate()?;
        self.base.validate_policy_fields()?;
        if self.event_reference_bid.is_some() && self.base.base.trigger != Trigger::Event {
            return Err(RecordError::new(
                "event_reference_bid",
                "is present only for an event cycle",
            ));
        }
        if let Some(discard) = &self.discard {
            if self.base.base.outcome != Outcome::NoAction {
                return Err(RecordError::new(
                    "discard",
                    "a discarded cycle's outcome is no_action",
                ));
            }
            if !PRE_POLICY_DISCARD_REASONS.contains(&discard.reason.as_str()) {
                return Err(RecordError::new(
                    "discard.reason",
                    "must be a reason decided before policy evaluation",
                ));
            }
            if self.base.base.versions.record_format < RECORD_FORMAT_V6
                && FORMAT_6_DISCARD_REASONS.contains(&discard.reason.as_str())
            {
                return Err(RecordError::new(
                    "discard.reason",
                    "is written only in a format 6 or later record",
                ));
            }
        }
        Ok(())
    }

    /// What exists from format 7 only: the `initiator`, the three new triggers, the `kill`
    /// abandon reason and the `kill_switch` approval reason.
    fn validate_format_7(&self) -> Result<(), RecordError> {
        if self.base.base.versions.record_format >= RECORD_FORMAT_V7 {
            return Ok(());
        }
        let newer = |field: &'static str| {
            Err(RecordError::new(
                field,
                "is written only in a format 7 or later record",
            ))
        };
        if self.initiator != Initiator::Agents {
            return newer(INITIATOR_FIELD);
        }
        if matches!(
            self.base.base.trigger,
            Trigger::Requested | Trigger::Operator | Trigger::KillSwitch
        ) {
            return newer("trigger");
        }
        if matches!(
            self.base.base.outcome_reason.as_ref().map(|r| r.reason),
            Some(Reason::Abandoned(AbandonReason::Kill))
                | Some(Reason::Approval(ApprovalReason::KillSwitch))
        ) {
            return newer("outcome_reason");
        }
        Ok(())
    }

    /// What exists from format 9 only: the `ai_spend` block.
    fn validate_format_9(&self) -> Result<(), RecordError> {
        match &self.ai_spend {
            Some(_) if self.base.base.versions.record_format < RECORD_FORMAT_V9 => {
                Err(RecordError::new(
                    AI_SPEND_FIELD,
                    "is written only in a format 9 or later record",
                ))
            }
            Some(block) => block.validate(),
            None => Ok(()),
        }
    }

    /// What exists from format 8 only: `strategy_choice`. The version record names the same
    /// profile, and the profile id is `trend_following@1` before format 8.
    fn validate_format_8(&self) -> Result<(), RecordError> {
        let named = &self.base.base.versions.strategy_profile;
        if self.base.base.versions.record_format < RECORD_FORMAT_V8 {
            if self.strategy_choice.is_some() {
                return Err(RecordError::new(
                    STRATEGY_CHOICE_FIELD,
                    "is written only in a format 8 or later record",
                ));
            }
            if named != STRATEGY_PROFILE {
                return Err(RecordError::new(
                    "versions.strategy_profile",
                    format!("must be \"{STRATEGY_PROFILE}\" before format 8"),
                ));
            }
            return Ok(());
        }
        let Some(choice) = self.strategy_choice else {
            return Err(RecordError::new(STRATEGY_CHOICE_FIELD, "is missing"));
        };
        if *named != choice.profile().id() {
            return Err(RecordError::new(
                "versions.strategy_profile",
                "must name the profile of strategy_choice",
            ));
        }
        Ok(())
    }

    /// `approval_request_id` is present exactly when the outcome reason is `awaiting_approval`,
    /// which exists from format 6 only.
    fn validate_approval(&self) -> Result<(), RecordError> {
        let awaiting = matches!(
            self.base.base.outcome_reason.as_ref().map(|r| r.reason),
            Some(Reason::Approval(ApprovalReason::AwaitingApproval))
        );
        if awaiting != self.approval_request_id.is_some() {
            return Err(RecordError::new(
                APPROVAL_REQUEST_ID_FIELD,
                "is present exactly when the outcome reason is awaiting_approval",
            ));
        }
        Ok(())
    }

    /// The flat JSON object: every format 3 field plus the three format 4 fields. No validation.
    pub fn to_value(&self) -> Result<Value, RecordError> {
        let fail =
            |e: serde_json::Error| RecordError::new("record", format!("cannot be serialised: {e}"));
        let Value::Object(mut object) = self.base.to_value()? else {
            return Err(RecordError::new("record", "is not an object"));
        };
        object.insert(
            "event_reference_bid".into(),
            serde_json::to_value(self.event_reference_bid.map(|d| d.to_string())).map_err(fail)?,
        );
        object.insert(
            "allowed_outcomes".into(),
            serde_json::to_value(self.allowed_outcomes).map_err(fail)?,
        );
        object.insert(
            "discard".into(),
            serde_json::to_value(&self.discard).map_err(fail)?,
        );
        if self.base.base.versions.record_format >= RECORD_FORMAT_V7 {
            object.insert(
                INITIATOR_FIELD.into(),
                serde_json::to_value(self.initiator).map_err(fail)?,
            );
        }
        if let Some(choice) = &self.strategy_choice {
            object.insert(
                STRATEGY_CHOICE_FIELD.into(),
                serde_json::to_value(choice).map_err(fail)?,
            );
        }
        if let Some(block) = &self.ai_spend {
            object.insert(
                AI_SPEND_FIELD.into(),
                serde_json::to_value(block).map_err(fail)?,
            );
        }
        if let Some(request) = self.approval_request_id {
            object.insert(
                APPROVAL_REQUEST_ID_FIELD.into(),
                Value::String(request.to_string()),
            );
        }
        Ok(Value::Object(object))
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(&self.to_value()?)
            .map_err(|e| RecordError::new("record", format!("cannot be serialised: {e}")))
    }

    /// Read a stored format 4 entry: the three added fields are required, everything else must
    /// be a valid format 3 body.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let fail = |e: serde_json::Error| RecordError::new("record", e.to_string());
        let Value::Object(mut object) = serde_json::from_str::<Value>(text).map_err(fail)? else {
            return Err(RecordError::new("record", "is not an object"));
        };
        let approval_request_id = object
            .remove(APPROVAL_REQUEST_ID_FIELD)
            .map(|v| serde_json::from_value::<RequestId>(v).map_err(fail))
            .transpose()?;
        let initiator = object
            .remove(INITIATOR_FIELD)
            .map(|v| serde_json::from_value::<Initiator>(v).map_err(fail))
            .transpose()?
            .unwrap_or_default();
        let strategy_choice = object
            .remove(STRATEGY_CHOICE_FIELD)
            .map(|v| serde_json::from_value::<StrategyChoice>(v).map_err(fail))
            .transpose()?;
        let ai_spend = object
            .remove(AI_SPEND_FIELD)
            .map(|v| serde_json::from_value::<AiSpend>(v).map_err(fail))
            .transpose()?;
        let mut take = |name: &'static str| {
            object
                .remove(name)
                .ok_or_else(|| RecordError::new(name, "is missing"))
        };
        let [bid, allowed, discard] = V4_FIELDS.map(&mut take);
        let bid: Option<String> = serde_json::from_value(bid?).map_err(fail)?;
        let event_reference_bid = bid
            .map(|t| decimal_field("event_reference_bid", &t))
            .transpose()?;
        let allowed_outcomes = serde_json::from_value(allowed?).map_err(fail)?;
        let discard = serde_json::from_value(discard?).map_err(fail)?;
        let record = Self {
            base: DecisionRecordV3::from_object(object)?,
            event_reference_bid,
            allowed_outcomes,
            discard,
            approval_request_id,
            initiator,
            strategy_choice,
            ai_spend,
        };
        record.validate()?;
        Ok(record)
    }
}

/// What the Operator chose when resuming, for a `risk_event` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorAction {
    /// `command_line`.
    pub origin: String,
    pub acknowledged: bool,
    pub peak: PeakChoice,
}

/// A `risk_event` entry (v1): a halt tripped or cleared, a daily reset, a cancelled pending entry,
/// an Operator resume or a refused one (contracts/trail-entries-v3.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskEventEntry {
    pub event_id: InstanceId,
    pub instance_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub event: RiskEventKind,
    pub rule: Option<HaltRule>,
    pub measured: Option<String>,
    pub limit: Option<String>,
    pub resume: Option<ResumeCondition>,
    pub reason: String,
    pub operator_action: Option<OperatorAction>,
    pub state_before: String,
    pub state_after: String,
}

impl RiskEventEntry {
    /// Serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        require_utc("at", self.at)?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("record", format!("cannot be serialised: {e}")))
    }
}

impl SizedTradeProposal {
    fn validate(&self) -> Result<(), RecordError> {
        if self.revision > 1 {
            return Err(RecordError::new("proposals.revision", "must be 0 or 1"));
        }
        for (field, text) in [
            ("proposals.reference_price", &self.reference_price),
            ("proposals.tolerance", &self.tolerance),
            ("proposals.stop_price", &self.stop_price),
            (
                "proposals.effective_reference_price",
                &self.effective_reference_price,
            ),
            ("proposals.fee_rate", &self.fee_rate),
            ("proposals.slippage", &self.slippage),
            ("proposals.risk_fraction", &self.risk_fraction),
            ("proposals.per_unit_risk", &self.per_unit_risk),
            ("proposals.computed_quantity", &self.computed_quantity),
            ("proposals.quantity", &self.quantity),
            ("proposals.order_value", &self.order_value),
            ("proposals.max_loss", &self.max_loss),
        ] {
            decimal_field(field, text)?;
        }
        for (field, text) in [
            ("proposals.target_price", &self.target_price),
            ("proposals.requested_quantity", &self.requested_quantity),
        ] {
            if let Some(text) = text {
                decimal_field(field, text)?;
            }
        }
        if self.reward_to_risk != crate::sizing::NOT_APPLICABLE {
            decimal_field("proposals.reward_to_risk", &self.reward_to_risk)?;
        }
        if self.target_price.is_none() && self.time_exit_candles.is_none() {
            return Err(RecordError::new(
                "proposals",
                "needs a target price or a time exit",
            ));
        }
        Ok(())
    }
}

impl DecisionRecordV2 {
    /// The rules of data-model.md §10 on top of those of §3 that need only this record.
    pub fn validate(&self) -> Result<(), RecordError> {
        for (field, at) in [
            ("cycle_time", self.cycle_time),
            ("candle_close_time", self.candle_close_time),
            ("written_at", self.written_at),
            ("deadline", self.deadline),
        ] {
            require_utc(field, at)?;
        }
        if self.cycle_time < self.candle_close_time {
            return Err(RecordError::new(
                "cycle_time",
                "must not be before candle_close_time",
            ));
        }
        if !matches!(
            self.versions.record_format,
            RECORD_FORMAT_V2
                | RECORD_FORMAT_V3
                | RECORD_FORMAT_V4
                | RECORD_FORMAT_V5
                | RECORD_FORMAT_V6
                | RECORD_FORMAT_V7
                | RECORD_FORMAT_V8
                | RECORD_FORMAT_V9
        ) {
            return Err(RecordError::new(
                "versions.record_format",
                "must be 2, 3, 4, 5, 6, 7, 8 or 9",
            ));
        }
        self.validate_providers()?;
        self.validate_outcome()?;
        self.validate_agents()?;
        self.validate_entry_and_costs()
    }

    /// Format 5 names the provider of every request; older formats never do.
    fn validate_providers(&self) -> Result<(), RecordError> {
        let named = self.versions.record_format >= RECORD_FORMAT_V5;
        let ok = self.usage.iter().all(|u| match &u.provider {
            Some(name) => named && !name.is_empty(),
            None => !named,
        });
        if ok {
            return Ok(());
        }
        Err(RecordError::new(
            "usage.provider",
            if named {
                "is required and must not be empty"
            } else {
                "is not part of this record format"
            },
        ))
    }

    fn validate_outcome(&self) -> Result<(), RecordError> {
        let skipped = self.outcome == Outcome::Skipped;
        if skipped != self.skip_reason.is_some() {
            return Err(RecordError::new(
                "skip_reason",
                "must be present exactly when the outcome is skipped",
            ));
        }
        if skipped && (self.agents_ran || !self.reports.is_empty()) {
            return Err(RecordError::new(
                "agents_ran",
                "a skipped cycle ran no agents and has no reports",
            ));
        }
        // A cycle the daily AI spend cap skipped was not written late (feature 012).
        let late = skipped && self.skip_reason != Some(SkipReason::AiSpendCapSkipped);
        if self.written_late != late {
            return Err(RecordError::new(
                "written_late",
                "must be true exactly when the outcome is skipped",
            ));
        }
        let acts_on_position = self.outcome == Outcome::PositionAction;
        if acts_on_position != self.position_action.is_some() {
            return Err(RecordError::new(
                "position_action",
                "is present exactly when the outcome is position_action",
            ));
        }
        if acts_on_position && self.versions.record_format < RECORD_FORMAT_V3 {
            return Err(RecordError::new(
                "outcome",
                "position_action is written only in a format 3 or later record",
            ));
        }
        let reason = self.outcome_reason.as_ref().map(|r| r.reason);
        let fits = match (self.outcome, reason) {
            (Outcome::EntryProposed | Outcome::PositionAction, None) => true,
            // A cycle the daily AI spend cap ended still carries out the Position Action the
            // Strategist decided (feature 012, FR-012).
            (
                Outcome::PositionAction,
                Some(Reason::NoAction(NoActionReason::DailySpendCapReached)),
            ) => true,
            (Outcome::EntryProposed, Some(Reason::Approval(_))) => {
                self.versions.record_format >= RECORD_FORMAT_V6
            }
            (Outcome::NoAction, Some(Reason::NoAction(_))) => true,
            (Outcome::Abandoned, Some(Reason::Abandoned(_))) => true,
            (Outcome::Skipped, Some(Reason::Skipped(why))) => Some(why) == self.skip_reason,
            _ => false,
        };
        if !fits {
            return Err(RecordError::new(
                "outcome_reason",
                "must be a reason of the set that belongs to the outcome (none for entry_proposed)",
            ));
        }
        Ok(())
    }

    fn validate_agents(&self) -> Result<(), RecordError> {
        if self.agents_ran != self.agent_snapshot.is_some() {
            return Err(RecordError::new(
                "agent_snapshot",
                "must be present exactly when the agents ran",
            ));
        }
        if !self.agents_ran
            && (!self.reports.is_empty()
                || !self.usage.is_empty()
                || self.invocations != 0
                || !self.versions.agent_instructions.is_empty()
                || !self.versions.models.is_empty())
        {
            return Err(RecordError::new(
                "agents_ran",
                "a cycle without agents has no reports, usage, invocations or agent versions",
            ));
        }
        if StrategyProfile::parse_id(&self.versions.strategy_profile).is_none() {
            return Err(RecordError::new(
                "versions.strategy_profile",
                "must be a shipped strategy profile id such as \"trend_following@1\"",
            ));
        }
        let answered = |report: &AgentReport| -> Result<bool, RecordError> {
            match report.usage_ref {
                None => Ok(false),
                Some(i) => self
                    .usage
                    .get(i)
                    .map(|u| matches!(u.outcome, UsageOutcome::Ok | UsageOutcome::NoToolCall))
                    .ok_or_else(|| RecordError::new("reports.usage_ref", "points outside usage")),
            }
        };
        let mut with_response = 0;
        for report in &self.reports {
            if !(1..=2).contains(&report.attempt) {
                return Err(RecordError::new("reports.attempt", "must be 1 or 2"));
            }
            require_utc("reports.started_at", report.started_at)?;
            require_utc("reports.finished_at", report.finished_at)?;
            with_response += usize::from(answered(report)?);
        }
        if usize::from(self.invocations) != with_response || with_response > MAX_INVOCATIONS {
            return Err(RecordError::new(
                "invocations",
                format!("must equal the reports with a response and be at most {MAX_INVOCATIONS}"),
            ));
        }
        if self.usage.len() < usize::from(self.invocations) {
            return Err(RecordError::new(
                "usage",
                "needs at least one entry per invocation",
            ));
        }
        let news_items = self
            .agent_snapshot
            .as_ref()
            .and_then(|s| s.pointer("/news/items"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if self.flagged_news.iter().any(|i| *i >= news_items) {
            return Err(RecordError::new(
                "flagged_news",
                "must index agent_snapshot.news.items",
            ));
        }
        for attempt in &self.ignored_control_attempts {
            if attempt.attempted.chars().count() > 200 {
                return Err(RecordError::new(
                    "ignored_control_attempts.attempted",
                    "is at most 200 characters",
                ));
            }
        }
        Ok(())
    }

    fn validate_entry_and_costs(&self) -> Result<(), RecordError> {
        if self.proposals.len() > 2 || self.verdicts.len() > self.proposals.len() {
            return Err(RecordError::new(
                "proposals",
                "at most two proposals, and no verdict without its proposal",
            ));
        }
        for proposal in &self.proposals {
            proposal.validate()?;
        }
        for verdict in &self.verdicts {
            if verdict.reasons.is_empty() {
                return Err(RecordError::new("verdicts.reasons", "must not be empty"));
            }
            match (verdict.verdict, &verdict.quantity) {
                (VerdictKind::Reduce, Some(q)) => {
                    decimal_field("verdicts.quantity", q)?;
                }
                (VerdictKind::Reduce, None)
                | (VerdictKind::Approve | VerdictKind::Veto, Some(_)) => {
                    return Err(RecordError::new(
                        "verdicts.quantity",
                        "is present exactly when the verdict is reduce",
                    ));
                }
                (VerdictKind::Approve | VerdictKind::Veto, None) => {}
            }
        }
        let entry = self.outcome == Outcome::EntryProposed;
        // Format 2 only proposed (policy pending); format 3 carries the evaluation itself.
        let pending = entry && self.versions.record_format == RECORD_FORMAT_V2;
        if self.pending_policy != pending {
            return Err(RecordError::new(
                "pending_policy",
                "must be true exactly when a format 2 outcome is entry_proposed",
            ));
        }
        if entry {
            let (Some(last), true) = (self.verdicts.last(), !self.proposals.is_empty()) else {
                return Err(RecordError::new(
                    "outcome",
                    "entry_proposed needs a proposal and a verdict",
                ));
            };
            let acceptable = match (last.verdict, &last.quantity) {
                (VerdictKind::Approve, _) => true,
                (VerdictKind::Reduce, Some(q)) => {
                    let quantity = decimal_field("verdicts.quantity", q)?;
                    let minimum = self
                        .agent_snapshot
                        .as_ref()
                        .and_then(|s| s.pointer("/rules/min_order_size"))
                        .and_then(Value::as_str)
                        .and_then(|m| m.parse::<Decimal>().ok());
                    minimum.is_none_or(|m| quantity >= m)
                }
                _ => false,
            };
            if !acceptable {
                return Err(RecordError::new(
                    "verdicts",
                    "the last verdict of an entry_proposed must approve, or reduce to at least the minimum",
                ));
            }
        }
        if self.ai_cost != crate::gateway::usage::ai_cost(&self.usage) {
            return Err(RecordError::new(
                "ai_cost",
                "must equal the sum of the usage costs",
            ));
        }
        Ok(())
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("record", format!("cannot be serialised: {e}")))
    }

    /// The v2 view of a stored v1 record (data-model.md §10 Compatibility): no agents ran, every
    /// list is empty, the cost is `"0"`. Stored bytes are never rewritten; this is read-side only.
    pub fn upgrade_v1(v1: &DecisionRecord) -> Self {
        let skip_reason = v1
            .skip_reason
            .as_deref()
            .map(|_| SkipReason::CandleCloseLearnedLate);
        let outcome_reason = match skip_reason {
            Some(why) => OutcomeReason {
                reason: Reason::Skipped(why),
                detail: String::new(),
            },
            None => OutcomeReason {
                reason: Reason::Legacy(LegacyReason::NoAgentsInThisVersion),
                detail: NO_AGENTS_IN_THIS_VERSION.to_owned(),
            },
        };
        Self {
            record_id: v1.record_id,
            instance_id: v1.instance_id,
            cycle_time: v1.cycle_time,
            trigger: v1.trigger,
            candle_close_time: v1.candle_close_time,
            written_at: v1.written_at,
            written_late: v1.written_late,
            outcome: v1.outcome,
            skip_reason,
            cycle_duration_ms: v1.cycle_duration_ms,
            snapshot: v1.snapshot.clone(),
            config: v1.config.clone(),
            limits: v1.limits.clone(),
            versions: VersionsV2 {
                record_format: v1.versions.record_format,
                ..VersionsV2::without_agents(v1.versions.product.clone())
            },
            agents_ran: false,
            outcome_reason: Some(outcome_reason),
            agent_snapshot: None,
            flagged_news: Vec::new(),
            reports: Vec::new(),
            disagreement: None,
            proposals: Vec::new(),
            verdicts: Vec::new(),
            position_action: None,
            discrepancies: Vec::new(),
            ignored_control_attempts: Vec::new(),
            validation_errors: Vec::new(),
            invocations: 0,
            usage: Vec::new(),
            ai_cost: "0".to_owned(),
            deadline: v1.candle_close_time,
            pending_policy: false,
        }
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
