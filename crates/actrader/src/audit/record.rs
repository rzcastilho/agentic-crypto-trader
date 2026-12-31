//! Entry types stored inside envelopes: decision records, market snapshots, corrections (data-model.md §3).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use rust_decimal::Decimal;

use super::RECORD_FORMAT_V1;
pub use super::approval_entry::*;
pub use super::execution_entry::*;
pub use super::operator_action::{
    ActionValues, AiSpendChange, HowGiven, KillDetail, OPERATOR_ACTION_ENTRY_V1,
    OPERATOR_ACTION_ENTRY_V2, OPERATOR_ACTION_ENTRY_V4, OPERATOR_ACTION_ENTRY_VERSION,
    OPERATOR_ACTION_ENVELOPE_VERSION, OPERATOR_ACTION_ENVELOPE_VERSION_V2,
    OPERATOR_ACTION_ENVELOPE_VERSION_V3, OPERATOR_ACTION_ENVELOPE_VERSION_V4, OperatorActionEntry,
    OperatorDecisionRef, RecoveryAction, RecoveryActionEntry, Refusal, SettingsChange,
    SettingsChangeKind, SettingsPromoted, StartChoice, StartDifference, envelope_version_for,
};
pub use super::quarantine::Store as QuarantineStore;
use super::quarantine::{LastValid, Quarantined};
pub use super::spend_entry::*;
use crate::agents::roles::{AgentRole, Confidence, EntryMethod, ModelTier, VerdictKind, View};
pub use crate::agents::strategy_profiles::StrategyChoice;
use crate::agents::strategy_profiles::StrategyProfile;
use crate::approval::request::RequestId;
use crate::domain::state::InstanceState;
use crate::gateway::usage::{ModelUsage, UsageOutcome};
use crate::ids::InstanceId;
use crate::policy::PolicyEvaluation;
use crate::policy::input::{decimal, decimal_opt};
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
    /// The candle closed while the Instance was not running (format 10, feature 014). Shares its
    /// name with [`NoActionReason::InstanceNotRunning`]: read back, the outcome reason is that
    /// one, and [`Reason::as_skip_reason`] sees through it.
    InstanceNotRunning,
    /// The candle closed while the machine was asleep or suspended (format 10).
    AsleepOrSuspended,
    /// The candle closed while the connection to the venue was down (format 10).
    NoConnectivity,
    /// The candle closed while a recovery was still running (format 10).
    RecoveryInProgress,
}

impl SkipReason {
    /// Written only from format 10 (feature 014, data-model.md §7 `Skipped Cycle.skip_reason`).
    pub fn is_offline_skip(self) -> bool {
        matches!(
            self,
            Self::InstanceNotRunning
                | Self::AsleepOrSuspended
                | Self::NoConnectivity
                | Self::RecoveryInProgress
        )
    }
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
    /// The cycle has a start but no closing record: the process ended in the middle of it
    /// (format 10, feature 014, data-model.md §7).
    Interrupted,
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

impl Reason {
    /// The skip reason this reason stands for. `instance_not_running` is both a
    /// [`NoActionReason`] and a [`SkipReason`]; the untagged text reads back as the former, so a
    /// skipped record's reason is matched through here rather than by variant.
    pub fn as_skip_reason(self) -> Option<SkipReason> {
        match self {
            Self::Skipped(why) => Some(why),
            Self::NoAction(NoActionReason::InstanceNotRunning) => {
                Some(SkipReason::InstanceNotRunning)
            }
            _ => None,
        }
    }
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
/// Format 9 plus restart and recovery (feature 014): the `recovery` entry kind, the `order_intent`
/// and `intent_resolved` execution events, the `operator_action` body v4, the offline skip
/// reasons, the abandon reason `interrupted` and the approval cancel reason `instance_restarted`.
/// Same in-memory type.
pub const RECORD_FORMAT_V10: u32 = 10;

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

    /// A record about to be written: format 10.
    pub fn new(
        mut base: DecisionRecordV3,
        event_reference_bid: Option<Decimal>,
        allowed_outcomes: AllowedOutcomes,
        discard: Option<Discard>,
    ) -> Self {
        base.base.versions.record_format = RECORD_FORMAT_V10;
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
                | RECORD_FORMAT_V10
        ) {
            return Err(RecordError::new(
                "versions.record_format",
                "must be 4, 5, 6, 7, 8, 9 or 10",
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

// ---------------------------------------------------------------------------------------------
// Recovery entries (feature 014, contracts/record-formats.md, data-model.md §6-§12)
// ---------------------------------------------------------------------------------------------

/// `RecoveryEntry.v`: the record format that introduced the entry.
pub const RECOVERY_ENTRY_VERSION: u32 = 10;

/// Envelope `v` of a `recovery` entry. Like the other non-decision kinds it does not hold the
/// decision format back: a decision written after it may be of any format from 10 on, and the
/// verifier does not order it against the decisions (see `verify::run`).
pub const RECOVERY_ENVELOPE_VERSION: u32 = 10;

/// The body `kind` of a `recovery` entry.
pub const RECOVERY_KIND: &str = "recovery";

/// Why an Instance was offline (data-model.md §6 `Offline Period.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineReason {
    InstanceNotRunning,
    AsleepOrSuspended,
    NoConnectivity,
    StoppedNormally,
}

/// How the offline period was noticed (data-model.md §6 `Offline Period.detected_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedBy {
    Start,
    LivenessGap,
    Freshness,
}

/// `recovery/offline_period`: written closed when reconciliation succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfflinePeriod {
    pub period_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    pub duration_s: u64,
    pub reason: OfflineReason,
    pub missed_cycles: u64,
    pub detected_by: DetectedBy,
}

/// How a reconciliation attempt ended (data-model.md §8 `Reconciliation Result.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationStatus {
    Consistent,
    Corrected,
    Unexplained,
    PendingNoConnectivity,
}

/// An intent recovery resolved from the venue log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedIntent {
    pub intent_id: InstanceId,
    pub client_id: String,
    pub outcome: IntentOutcome,
}

/// A fill found in the candles of the offline period, keyed by the resting order's client id and
/// the candle's close time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineFill {
    pub client_id: String,
    #[serde(with = "time::serde::rfc3339")]
    pub close_time: OffsetDateTime,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub price: Decimal,
}

/// What recovery did about the position's protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionAction {
    Confirmed,
    Placed,
    Amended,
    Sold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionOutcome {
    pub action: ProtectionAction,
    pub client_id: String,
}

/// A figure the records and the venue disagree on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconciliationDifference {
    pub field: String,
    pub records: String,
    pub venue: String,
}

/// `recovery/reconciliation`: one attempt (data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconciliation {
    /// Attributes the attempt only; it changes per process start.
    pub run_id: InstanceId,
    pub attempt: u32,
    pub status: ReconciliationStatus,
    pub resolved_intents: Vec<ResolvedIntent>,
    pub offline_fills: Vec<OfflineFill>,
    pub protection: Option<ProtectionOutcome>,
    pub cancelled_orphans: Vec<String>,
    /// Ids of the correction entries appended.
    pub corrections: Vec<InstanceId>,
    pub differences: Vec<ReconciliationDifference>,
}

/// A setting the Operator asked for that is not yet in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingNotApplied {
    pub field: String,
    pub requested: String,
    pub in_force: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryApprovals {
    pub expired: Vec<String>,
    pub cancelled: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummarySkipped {
    pub total: u64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub first: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last: Option<OffsetDateTime>,
    pub individually_recorded: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummarySettings {
    pub resumed: bool,
    pub not_applied: Vec<SettingNotApplied>,
}

/// `recovery/summary` (data-model.md §9). Part 2 is appended when a pending reconciliation later
/// succeeds. It holds no credentials and no balance beyond the Instance's allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoverySummary {
    pub summary_id: InstanceId,
    pub run_id: InstanceId,
    pub how_stopped: String,
    pub offline_period_ref: Option<InstanceId>,
    pub state_reached: InstanceState,
    pub state_reason: String,
    pub position_change: String,
    pub fills_found: Vec<OfflineFill>,
    pub protection: Option<ProtectionOutcome>,
    pub orders: Vec<String>,
    pub approvals: SummaryApprovals,
    pub skipped: SummarySkipped,
    pub settings: SummarySettings,
    pub reset_while_down: bool,
    pub partial_records: Vec<String>,
    pub unreconciled: Vec<String>,
    pub pending: Vec<String>,
    /// The `action needed:` line; `None` when nothing is needed.
    pub action_needed: Option<String>,
    /// `1`, or `2` when a pending reconciliation later succeeded.
    pub part: u8,
}

/// `recovery/skipped_aggregate`: the skipped cycles past the 288th, as one entry (data-model.md §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedAggregate {
    pub count: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub first_close: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_close: OffsetDateTime,
    pub reason: SkipReason,
}

/// `recovery/partial_record_discarded` (data-model.md §10): a torn final record was set aside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialRecordDiscarded {
    pub store: QuarantineStore,
    /// The quarantine file's path as written.
    pub quarantine_file: String,
    pub byte_len: u64,
    pub last_valid_record_id: Option<String>,
    pub last_valid_seq: Option<u64>,
}

impl PartialRecordDiscarded {
    /// The entry for what [`quarantine_torn_tail`](super::quarantine::quarantine_torn_tail) set
    /// aside.
    pub fn from_quarantined(quarantined: &Quarantined) -> Self {
        let (last_valid_record_id, last_valid_seq) = match &quarantined.last_valid {
            Some(LastValid::RecordId(id)) => (Some(id.clone()), None),
            Some(LastValid::Seq(seq)) => (None, Some(*seq)),
            None => (None, None),
        };
        Self {
            store: quarantined.store,
            quarantine_file: quarantined.quarantine_file.display().to_string(),
            byte_len: quarantined.byte_len,
            last_valid_record_id,
            last_valid_seq,
        }
    }
}

/// `recovery/superseded` (data-model.md §12): a fresh start replaced this Instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Superseded {
    pub by: InstanceId,
}

/// `recovery/abandoned_by_fresh_start` (data-model.md §12): the position left open when the
/// Instance was superseded. It realises no P&L and is never closed later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbandonedByFreshStart {
    pub position_id: Uuid,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub avg_entry: Decimal,
    pub last_price_display: String,
}

/// The `event` of a `recovery` entry and its own fields. An unknown `event` does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
// One entry is built and written at a time, so the size gap costs nothing.
#[allow(clippy::large_enum_variant)]
pub enum RecoveryEvent {
    OfflinePeriod(OfflinePeriod),
    Reconciliation(Reconciliation),
    Summary(RecoverySummary),
    SkippedAggregate(SkippedAggregate),
    PartialRecordDiscarded(PartialRecordDiscarded),
    Superseded(Superseded),
    AbandonedByFreshStart(AbandonedByFreshStart),
}

impl RecoveryEvent {
    /// The `event` name as stored.
    pub fn name(&self) -> &'static str {
        match self {
            Self::OfflinePeriod(_) => "offline_period",
            Self::Reconciliation(_) => "reconciliation",
            Self::Summary(_) => "summary",
            Self::SkippedAggregate(_) => "skipped_aggregate",
            Self::PartialRecordDiscarded(_) => "partial_record_discarded",
            Self::Superseded(_) => "superseded",
            Self::AbandonedByFreshStart(_) => "abandoned_by_fresh_start",
        }
    }
}

/// One `recovery` entry (`kind = "recovery"`, envelope `v = 10`, body `v = 10`), stored as one
/// flat JSON object: the common fields and the `event` tag with that event's fields. An unknown
/// `event` or an unknown field is a format error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryEntry {
    pub kind: String,
    pub v: u32,
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    #[serde(flatten)]
    pub event: RecoveryEvent,
}

impl RecoveryEntry {
    pub fn new(
        record_id: InstanceId,
        instance_id: InstanceId,
        at: OffsetDateTime,
        event: RecoveryEvent,
    ) -> Self {
        Self {
            kind: RECOVERY_KIND.to_owned(),
            v: RECOVERY_ENTRY_VERSION,
            record_id,
            instance_id,
            at,
            event,
        }
    }

    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        if self.kind != RECOVERY_KIND {
            return Err(RecordError::new("kind", "must be recovery"));
        }
        if self.v != RECOVERY_ENTRY_VERSION {
            return Err(RecordError::new("v", "must be 10"));
        }
        require_utc("at", self.at)?;
        match &self.event {
            RecoveryEvent::OfflinePeriod(period) => {
                require_utc("since", period.since)?;
                require_utc("until", period.until)?;
                if period.until < period.since {
                    return Err(RecordError::new("until", "must not be before since"));
                }
            }
            RecoveryEvent::Reconciliation(run) if run.attempt < 1 => {
                return Err(RecordError::new("attempt", "starts at 1"));
            }
            RecoveryEvent::Summary(summary) if !matches!(summary.part, 1 | 2) => {
                return Err(RecordError::new("part", "must be 1 or 2"));
            }
            RecoveryEvent::SkippedAggregate(aggregate) => {
                if aggregate.last_close < aggregate.first_close {
                    return Err(RecordError::new(
                        "last_close",
                        "must not be before first_close",
                    ));
                }
                if !aggregate.reason.is_offline_skip() {
                    return Err(RecordError::new("reason", "must be an offline skip reason"));
                }
            }
            RecoveryEvent::PartialRecordDiscarded(discarded) => {
                if discarded.byte_len == 0 {
                    return Err(RecordError::new("byte_len", "must be at least 1"));
                }
                if discarded.last_valid_record_id.is_some() && discarded.last_valid_seq.is_some() {
                    return Err(RecordError::new(
                        "last_valid_seq",
                        "names the last valid record by id or by seq, not both",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("recovery", format!("cannot be serialised: {e}")))
    }

    /// Read a stored entry. An unknown `event`, an unknown field or a missing field is an error.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let entry: Self =
            serde_json::from_str(text).map_err(|e| RecordError::new("recovery", e.to_string()))?;
        entry.validate()?;
        Ok(entry)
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
                | RECORD_FORMAT_V10
        ) {
            return Err(RecordError::new(
                "versions.record_format",
                "must be 2, 3, 4, 5, 6, 7, 8, 9 or 10",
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
            (Outcome::Skipped, Some(reason)) => reason.as_skip_reason() == self.skip_reason,
            _ => false,
        };
        if !fits {
            return Err(RecordError::new(
                "outcome_reason",
                "must be a reason of the set that belongs to the outcome (none for entry_proposed)",
            ));
        }
        self.validate_format_10()
    }

    /// What exists from format 10 only: the offline skip reasons and the `interrupted` abandon.
    fn validate_format_10(&self) -> Result<(), RecordError> {
        if self.versions.record_format >= RECORD_FORMAT_V10 {
            return Ok(());
        }
        if self.skip_reason.is_some_and(SkipReason::is_offline_skip) {
            return Err(RecordError::new(
                "skip_reason",
                "is written only in a format 10 or later record",
            ));
        }
        if matches!(
            self.outcome_reason.as_ref().map(|r| r.reason),
            Some(Reason::Abandoned(AbandonReason::Interrupted))
        ) {
            return Err(RecordError::new(
                "outcome_reason",
                "interrupted is written only in a format 10 or later record",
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

/// Format 10 additions (feature 014): the `recovery` entry and the offline skip reasons.
#[cfg(test)]
mod recovery_tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    const AT: OffsetDateTime = datetime!(2026-12-30 12:00:00 UTC);

    fn events(ids: &SequenceIdGenerator) -> Vec<RecoveryEvent> {
        let summary_state = InstanceState::Running;
        vec![
            RecoveryEvent::OfflinePeriod(OfflinePeriod {
                period_id: ids.next_id(),
                since: AT - time::Duration::hours(1),
                until: AT,
                duration_s: 3600,
                reason: OfflineReason::AsleepOrSuspended,
                missed_cycles: 12,
                detected_by: DetectedBy::LivenessGap,
            }),
            RecoveryEvent::Reconciliation(Reconciliation {
                run_id: ids.next_id(),
                attempt: 1,
                status: ReconciliationStatus::Corrected,
                resolved_intents: vec![ResolvedIntent {
                    intent_id: ids.next_id(),
                    client_id: "act-1".into(),
                    outcome: IntentOutcome::NotPlaced,
                }],
                offline_fills: vec![OfflineFill {
                    client_id: "act-2".into(),
                    close_time: AT,
                    quantity: Decimal::new(5, 1),
                    price: Decimal::from(100),
                }],
                protection: Some(ProtectionOutcome {
                    action: ProtectionAction::Placed,
                    client_id: "act-3".into(),
                }),
                cancelled_orphans: vec!["act-4".into()],
                corrections: vec![ids.next_id()],
                differences: vec![ReconciliationDifference {
                    field: "quantity".into(),
                    records: "1".into(),
                    venue: "0.5".into(),
                }],
            }),
            RecoveryEvent::Summary(RecoverySummary {
                summary_id: ids.next_id(),
                run_id: ids.next_id(),
                how_stopped: "unexpectedly".into(),
                offline_period_ref: Some(ids.next_id()),
                state_reached: summary_state,
                state_reason: "recovered".into(),
                position_change: "none".into(),
                fills_found: vec![],
                protection: None,
                orders: vec![],
                approvals: SummaryApprovals {
                    expired: vec![],
                    cancelled: vec![],
                },
                skipped: SummarySkipped {
                    total: 12,
                    first: Some(AT - time::Duration::hours(1)),
                    last: Some(AT),
                    individually_recorded: 12,
                },
                settings: SummarySettings {
                    resumed: true,
                    not_applied: vec![SettingNotApplied {
                        field: "allocation".into(),
                        requested: "500".into(),
                        in_force: "1000".into(),
                    }],
                },
                reset_while_down: false,
                partial_records: vec![],
                unreconciled: vec![],
                pending: vec![],
                action_needed: None,
                part: 1,
            }),
            RecoveryEvent::SkippedAggregate(SkippedAggregate {
                count: 400,
                first_close: AT - time::Duration::hours(30),
                last_close: AT,
                reason: SkipReason::InstanceNotRunning,
            }),
            RecoveryEvent::PartialRecordDiscarded(PartialRecordDiscarded {
                store: QuarantineStore::Venue,
                quarantine_file: "/state/records/x/venue.jsonl.quarantine-20261230T120000Z".into(),
                byte_len: 31,
                last_valid_record_id: None,
                last_valid_seq: Some(7),
            }),
            RecoveryEvent::Superseded(Superseded { by: ids.next_id() }),
            RecoveryEvent::AbandonedByFreshStart(AbandonedByFreshStart {
                position_id: Uuid::from_u128(5),
                quantity: Decimal::ONE,
                avg_entry: Decimal::from(100),
                last_price_display: "101.5 USDT".into(),
            }),
        ]
    }

    #[test]
    fn every_recovery_event_round_trips_flat_with_its_event_tag() {
        let ids = SequenceIdGenerator::new();
        for event in events(&ids) {
            let name = event.name();
            let entry = RecoveryEntry::new(ids.next_id(), ids.next_id(), AT, event);
            let json = entry.to_json().unwrap();
            assert!(json.contains(&format!("\"event\":\"{name}\"")), "{json}");
            assert!(json.contains("\"kind\":\"recovery\""), "{json}");
            assert!(json.contains("\"v\":10"), "{json}");
            assert_eq!(RecoveryEntry::from_json(&json).unwrap(), entry, "{name}");
        }
    }

    #[test]
    fn an_unknown_event_or_field_is_an_error() {
        let ids = SequenceIdGenerator::new();
        let entry = RecoveryEntry::new(
            ids.next_id(),
            ids.next_id(),
            AT,
            RecoveryEvent::Superseded(Superseded { by: ids.next_id() }),
        );
        let json = entry.to_json().unwrap();
        assert!(RecoveryEntry::from_json(&json.replace("superseded", "unmade")).is_err());
        assert!(RecoveryEntry::from_json(&json.replacen('{', "{\"future\":1,", 1)).is_err());
        assert!(RecoveryEntry::from_json(&json.replace("\"v\":10", "\"v\":9")).is_err());
    }

    #[test]
    fn the_rules_that_need_only_the_entry_are_checked() {
        let ids = SequenceIdGenerator::new();
        let make = |event| RecoveryEntry::new(ids.next_id(), ids.next_id(), AT, event);
        let mut all = events(&ids);
        let mut period = match all.remove(0) {
            RecoveryEvent::OfflinePeriod(p) => p,
            other => panic!("{other:?}"),
        };
        period.until = period.since - time::Duration::seconds(1);
        assert_eq!(
            make(RecoveryEvent::OfflinePeriod(period))
                .validate()
                .unwrap_err()
                .field,
            "until"
        );
        let both = RecoveryEvent::PartialRecordDiscarded(PartialRecordDiscarded {
            store: QuarantineStore::Trail,
            quarantine_file: "q".into(),
            byte_len: 1,
            last_valid_record_id: Some("r".into()),
            last_valid_seq: Some(1),
        });
        assert_eq!(make(both).validate().unwrap_err().field, "last_valid_seq");
        let mut entry = make(RecoveryEvent::Superseded(Superseded { by: ids.next_id() }));
        entry.at = datetime!(2026-12-30 12:00:00 -03:00);
        assert_eq!(entry.validate().unwrap_err().field, "at");
    }

    #[test]
    fn a_discard_entry_names_the_last_valid_record_by_id_or_by_seq() {
        use super::super::quarantine::{LastValid, Quarantined};
        let made = |last_valid| {
            PartialRecordDiscarded::from_quarantined(&Quarantined {
                store: QuarantineStore::Trail,
                quarantine_file: "/x/trail.jsonl.quarantine-20261230T120000Z".into(),
                byte_len: 9,
                last_valid,
            })
        };
        let by_id = made(Some(LastValid::RecordId("r".into())));
        assert_eq!(
            (by_id.last_valid_record_id.as_deref(), by_id.last_valid_seq),
            (Some("r"), None)
        );
        let by_seq = made(Some(LastValid::Seq(4)));
        assert_eq!(
            (by_seq.last_valid_record_id, by_seq.last_valid_seq),
            (None, Some(4))
        );
        let none = made(None);
        assert_eq!(
            (none.last_valid_record_id, none.last_valid_seq),
            (None, None)
        );
    }

    /// A skipped format 2 body for `reason`, at record format `format`.
    fn skipped_at(format: u32, reason: SkipReason) -> DecisionRecordV2 {
        let mut record = DecisionRecordV2::upgrade_v1(&skipped_v1());
        record.versions.record_format = format;
        record.skip_reason = Some(reason);
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::Skipped(reason),
            detail: format!("{reason:?}"),
        });
        record
    }

    fn skipped_v1() -> DecisionRecord {
        let ids = SequenceIdGenerator::new();
        let json = serde_json::json!({
            "record_id": ids.next_id(), "instance_id": ids.next_id(),
            "cycle_time": "2026-12-20T16:05:00.2Z", "trigger": "scheduled",
            "candle_close_time": "2026-12-20T16:05:00Z", "written_at": "2026-12-20T16:05:00.3Z",
            "written_late": true, "outcome": "skipped", "skip_reason": SKIP_CANDLE_CLOSE_LEARNED_LATE,
            "cycle_duration_ms": 1,
            "snapshot": {"pair": "BTC/USDT", "series": [], "indicators": {}, "best_bid": null,
                "best_ask": null, "spread": null, "recent_volume": null,
                "freshness": {"stale": false, "reasons": []},
                "warm_up": {"complete": true, "remaining": {}},
                "trading_rules": {}, "clock_offset_ms": null, "clock_flagged": false,
                "feed": "live"},
            "config": {}, "limits": {},
            "versions": serde_json::to_value(Versions::current("0.1.0")).unwrap(),
        });
        serde_json::from_value(json).expect("a format 1 skipped record")
    }

    #[test]
    fn the_offline_skip_reasons_are_written_from_format_10_only() {
        for reason in [
            SkipReason::InstanceNotRunning,
            SkipReason::AsleepOrSuspended,
            SkipReason::NoConnectivity,
            SkipReason::RecoveryInProgress,
        ] {
            let error = skipped_at(RECORD_FORMAT_V9, reason).validate().unwrap_err();
            assert_eq!(error.field, "skip_reason", "{reason:?}");
            let record = skipped_at(RECORD_FORMAT_V10, reason);
            record.validate().expect("valid from format 10");
            // Stored and read back, `instance_not_running` is the NoActionReason of that name;
            // the record still validates.
            let text = serde_json::to_string(&record).unwrap();
            let back: DecisionRecordV2 = serde_json::from_str(&text).unwrap();
            back.validate()
                .unwrap_or_else(|e| panic!("{reason:?}: {e}"));
            assert_eq!(back.skip_reason, Some(reason));
        }
    }

    #[test]
    fn a_skipped_record_whose_reason_names_another_skip_is_refused() {
        let mut record = skipped_at(RECORD_FORMAT_V10, SkipReason::NoConnectivity);
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::Skipped(SkipReason::AsleepOrSuspended),
            detail: String::new(),
        });
        assert_eq!(record.validate().unwrap_err().field, "outcome_reason");
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::NoAction(NoActionReason::InstanceNotRunning),
            detail: String::new(),
        });
        assert_eq!(record.validate().unwrap_err().field, "outcome_reason");
    }

    #[test]
    fn an_interrupted_abandon_is_written_from_format_10_only() {
        let abandoned = |format| {
            let mut record = skipped_at(format, SkipReason::NoConnectivity);
            record.outcome = Outcome::Abandoned;
            record.skip_reason = None;
            record.written_late = false;
            record.outcome_reason = Some(OutcomeReason {
                reason: Reason::Abandoned(AbandonReason::Interrupted),
                detail: "the process ended".into(),
            });
            record
        };
        assert_eq!(
            abandoned(RECORD_FORMAT_V9).validate().unwrap_err().field,
            "outcome_reason"
        );
        abandoned(RECORD_FORMAT_V10).validate().unwrap();
    }
}
