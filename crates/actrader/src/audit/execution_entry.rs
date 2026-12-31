//! The `execution` trail entry (`kind = "execution"`, envelope `v = 1`, body `v = 1`): one entry
//! per paper-execution event (feature 006, contracts/trail-entries-v4.md, data-model.md §2-§4).
//!
//! These are plain, self-contained types: the audit layer does not depend on `crate::execution`,
//! which builds them from its own `Order`, `Fill` and `Position`. Money, prices and quantities are
//! `Decimal` serialised as strings; times are UTC RFC 3339. Re-exported from
//! [`super::record`].
//!
//! Stored as one flat JSON object: the common fields (`v`, `record_id`, `instance_id`,
//! `written_at`, `position_id`, `cycle_id`, `origin`), the `event` tag, and the fields of that
//! event. An unknown `event` or an unknown field is a format error.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use super::record::RecordError;
use crate::agents::strategy_profiles::StrategyChoice;
use crate::ids::InstanceId;
use crate::policy::input::{decimal, decimal_opt};

/// `ExecutionEntry.v`.
pub const EXECUTION_ENTRY_VERSION: u32 = 1;

/// Envelope `v` of an `execution` entry (like a `risk_event`, it is not tied to the decision
/// format the trail has reached).
pub const EXECUTION_ENVELOPE_VERSION: u32 = 1;

/// Why an `action_refused` entry was written (contracts/trail-entries-v4.md).
pub const REFUSAL_REASONS: [&str; 4] = ["not_bound", "unknown_action", "halted", "killed"];

// ---------------------------------------------------------------------------------------------
// Enumerations (data-model.md §2-§4)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderPurpose {
    Entry,
    ProtectiveStop,
    ProfitTarget,
    Exit,
    ForcedExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderKind {
    Limit,
    StopMarket,
    Market,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    PendingSubmission,
    Open,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
    Unknown,
}

impl OrderStatus {
    /// `filled`, `cancelled`, `rejected`.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled | Self::Rejected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderOperation {
    Place,
    Cancel,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryMethodRecord {
    Limit,
    Market,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Liquidity {
    Maker,
    Taker,
}

/// `Fill.trigger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillTrigger {
    Book,
    FormingCandle,
    ClosedCandle,
    Immediate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitType {
    Stop,
    Target,
    AgentExit,
    Time,
    Forced,
}

/// Why `position_changed` was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionChangeWhy {
    EntryFill,
    PartialExit,
    StopTightened,
    EntryWindowClosed,
    EntryNotFilled,
}

/// What `protection_corrected` found wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionFound {
    Missing,
    SizeMismatch,
    Nonconforming,
}

// ---------------------------------------------------------------------------------------------
// Origin, order, fill, position
// ---------------------------------------------------------------------------------------------

/// The Decision Record an action came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionOrigin {
    pub cycle_id: Uuid,
    pub record_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation_id: Option<Uuid>,
}

/// Where an order or entry came from: `{"decision": {...}}` or `{"system_rule": "<rule>"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecOrigin {
    Decision(DecisionOrigin),
    SystemRule(String),
}

/// One status change of an order (`Order.status_history`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusChange {
    pub status: OrderStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// `Order.last_seen_volume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastSeenVolume {
    #[serde(with = "time::serde::rfc3339")]
    pub open_time: OffsetDateTime,
    #[serde(with = "decimal")]
    pub volume: Decimal,
}

/// A full Order (data-model.md §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderRecord {
    pub order_id: Uuid,
    pub client_id: String,
    pub purpose: OrderPurpose,
    pub side: OrderSide,
    pub kind: OrderKind,
    pub entry_method: Option<EntryMethodRecord>,
    #[serde(with = "decimal_opt")]
    pub limit_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub bound_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub stop_price: Option<Decimal>,
    #[serde(with = "decimal")]
    pub reference_price: Decimal,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub filled_quantity: Decimal,
    pub status: OrderStatus,
    pub status_history: Vec<StatusChange>,
    pub origin: ExecOrigin,
    pub oco_group: Option<Uuid>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub window_ends_at: Option<OffsetDateTime>,
    pub last_seen_volume: Option<LastSeenVolume>,
    #[serde(with = "decimal")]
    pub reservation: Decimal,
    pub simulated: bool,
}

/// A full Fill (data-model.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FillRecord {
    pub fill_id: Uuid,
    pub order_id: Uuid,
    pub client_id: String,
    #[serde(with = "decimal")]
    pub price: Decimal,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub fee: Decimal,
    pub fee_asset: String,
    #[serde(with = "decimal")]
    pub fee_quote: Decimal,
    pub liquidity: Liquidity,
    #[serde(with = "decimal")]
    pub reference_price: Decimal,
    #[serde(with = "decimal")]
    pub slippage_quote: Decimal,
    #[serde(with = "decimal")]
    pub slippage_fraction: Decimal,
    #[serde(with = "decimal_opt")]
    pub gap_risk_quote: Option<Decimal>,
    #[serde(with = "time::serde::rfc3339")]
    pub observed_at: OffsetDateTime,
    pub trigger: FillTrigger,
}

/// A reference to a Decision Record that acted on a position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRef {
    pub cycle_id: Uuid,
    pub record_seq: u64,
}

/// A Position snapshot (data-model.md §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionRecord {
    pub position_id: Uuid,
    pub status: PositionStatus,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub average_entry: Decimal,
    #[serde(with = "decimal")]
    pub cost_basis: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
    #[serde(with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    pub stop_order_id: Option<Uuid>,
    pub target_order_id: Option<Uuid>,
    pub protection_generation: u32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub time_exit_at: Option<OffsetDateTime>,
    pub entry_order_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub opened_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    pub exit_type: Option<ExitType>,
    #[serde(with = "decimal")]
    pub gross_result: Decimal,
    #[serde(with = "decimal")]
    pub fees_quote: Decimal,
    #[serde(with = "decimal")]
    pub net_result: Decimal,
    #[serde(with = "decimal")]
    pub gap_risk_quote: Decimal,
    pub decision_refs: Vec<DecisionRef>,
    #[serde(with = "decimal")]
    pub dust_quantity: Decimal,
}

// ---------------------------------------------------------------------------------------------
// Event payloads
// ---------------------------------------------------------------------------------------------

/// `account_opened`: once, at start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountOpened {
    pub quote_asset: String,
    pub base_asset: String,
    #[serde(with = "decimal")]
    pub allocation: Decimal,
    #[serde(with = "decimal")]
    pub slippage: Decimal,
    #[serde(with = "decimal")]
    pub event_move: Decimal,
}

/// `order_request`: before the venue call (FR-014); the order is `pending_submission`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderRequest {
    pub order: OrderRecord,
    pub operation: OrderOperation,
}

/// `order_update`: after the venue call, for every status change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderUpdate {
    pub client_id: String,
    pub status: OrderStatus,
    pub reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// `fill`: appended before the resulting account and position state is published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FillEvent {
    pub fill: FillRecord,
}

/// `position_opened`: first entry fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionOpened {
    pub position: PositionRecord,
}

/// `position_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionChanged {
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
    #[serde(with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    pub why: PositionChangeWhy,
}

/// `position_closed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionClosed {
    pub exit_type: ExitType,
    #[serde(with = "decimal")]
    pub gross_result: Decimal,
    #[serde(with = "decimal")]
    pub fees_quote: Decimal,
    #[serde(with = "decimal")]
    pub net_result: Decimal,
    #[serde(with = "decimal")]
    pub gap_risk_quote: Decimal,
    #[serde(with = "decimal")]
    pub dust_quantity: Decimal,
    #[serde(with = "time::serde::rfc3339")]
    pub closed_at: OffsetDateTime,
}

/// `protection_corrected` (FR-018, FR-025).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionCorrected {
    pub found: ProtectionFound,
    #[serde(with = "decimal_opt")]
    pub old_quantity: Option<Decimal>,
    #[serde(with = "decimal")]
    pub new_quantity: Decimal,
}

/// `action_refused` (FR-002); `reason` is one of [`REFUSAL_REASONS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRefused {
    /// The canonical action.
    pub action: Value,
    pub reason: String,
}

/// `action_discarded` (FR-021); `reason` is one of
/// [`super::record::PRE_POLICY_DISCARD_REASONS`] or [`super::record::EXECUTION_DISCARD_REASONS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionDiscarded {
    pub action: Value,
    pub reason: String,
    #[serde(with = "decimal_opt")]
    pub requested: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub held: Option<Decimal>,
}

/// `monitoring_stopped`: `actrader stop` with a position open. The position is the entry's
/// `position_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitoringStopped {
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
}

/// `residual` (feature 010): the dust left after a flatten or a manual close, below the minimum
/// order size. The position is the entry's `position_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Residual {
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub min_quantity: Decimal,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// What a flatten attempt that issued an order request came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlattenAttemptOutcome {
    Placed,
    NoPrice,
    Failed,
}

/// `flatten_attempt` (feature 010): one sell attempt of a flatten or a manual close. Only attempts
/// that issue an order request are recorded; skipped attempts go to the operational log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlattenAttempt {
    /// 1-based attempt number.
    pub attempt: u32,
    pub outcome: FlattenAttemptOutcome,
    /// When the next attempt is due, if this one did not finish the flatten.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub next_at: Option<OffsetDateTime>,
}

/// `protection_restored` (feature 010): the stop and target re-placed for the remaining quantity
/// after a flatten attempt that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionRestored {
    pub stop_order: Uuid,
    pub target_order: Option<Uuid>,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
}

/// What an order intent is for (data-model.md §4 `Order Intent and Outcome.purpose`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentPurpose {
    Entry,
    StopPlace,
    StopAmend,
    Cancel,
    Exit,
    ManualClose,
    KillFlatten,
}

impl IntentPurpose {
    /// Every purpose, in the order of data-model.md §4.
    pub const ALL: [IntentPurpose; 7] = [
        Self::Entry,
        Self::StopPlace,
        Self::StopAmend,
        Self::Cancel,
        Self::Exit,
        Self::ManualClose,
        Self::KillFlatten,
    ];
}

/// How an intent came out (data-model.md §4 `Order Intent and Outcome.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentOutcome {
    Placed,
    Rejected,
    /// The venue log holds no order for the intent's client id: nothing reached the venue and
    /// the intent is never retried.
    NotPlaced,
    Filled,
    Cancelled,
}

/// Who settled an intent (data-model.md §4 `Order Intent and Outcome.resolved_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedBy {
    Executor,
    Recovery,
}

/// `order_intent` (feature 014, data-model.md §4): written and fsynced before any venue call. The
/// position and the cycle are the entry's own `position_id` and `cycle_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderIntent {
    /// From the `IdGenerator` (UUID v7).
    pub intent_id: InstanceId,
    pub client_id: String,
    pub purpose: IntentPurpose,
    pub side: OrderSide,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal_opt")]
    pub price: Option<Decimal>,
    /// The Decision Record (or Operator Action, or order) the intent follows from.
    pub cause_record_id: InstanceId,
    /// Distinguishes several intents of one cause.
    pub cause_seq: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// `intent_resolved` (feature 014, data-model.md §4): how the intent came out. An intent without
/// one is open; recovery resolves it by `client_id` lookup in the venue log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentResolved {
    pub intent_id: InstanceId,
    pub client_id: String,
    pub outcome: IntentOutcome,
    pub venue_order: Option<String>,
    pub resolved_by: ResolvedBy,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// The `event` of an `execution` entry and its own fields. An unknown `event` does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ExecutionEvent {
    AccountOpened(AccountOpened),
    OrderRequest(OrderRequest),
    OrderUpdate(OrderUpdate),
    Fill(FillEvent),
    PositionOpened(PositionOpened),
    PositionChanged(PositionChanged),
    PositionClosed(PositionClosed),
    ProtectionCorrected(ProtectionCorrected),
    ActionRefused(ActionRefused),
    ActionDiscarded(ActionDiscarded),
    MonitoringStopped(MonitoringStopped),
    Residual(Residual),
    FlattenAttempt(FlattenAttempt),
    ProtectionRestored(ProtectionRestored),
    /// Format 10 (feature 014).
    OrderIntent(OrderIntent),
    /// Format 10 (feature 014).
    IntentResolved(IntentResolved),
}

impl ExecutionEvent {
    /// The `event` name as stored.
    pub fn name(&self) -> &'static str {
        match self {
            Self::AccountOpened(_) => "account_opened",
            Self::OrderRequest(_) => "order_request",
            Self::OrderUpdate(_) => "order_update",
            Self::Fill(_) => "fill",
            Self::PositionOpened(_) => "position_opened",
            Self::PositionChanged(_) => "position_changed",
            Self::PositionClosed(_) => "position_closed",
            Self::ProtectionCorrected(_) => "protection_corrected",
            Self::ActionRefused(_) => "action_refused",
            Self::ActionDiscarded(_) => "action_discarded",
            Self::MonitoringStopped(_) => "monitoring_stopped",
            Self::Residual(_) => "residual",
            Self::FlattenAttempt(_) => "flatten_attempt",
            Self::ProtectionRestored(_) => "protection_restored",
            Self::OrderIntent(_) => "order_intent",
            Self::IntentResolved(_) => "intent_resolved",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The entry
// ---------------------------------------------------------------------------------------------

/// The common fields of an `execution` entry, split from the event on read.
const COMMON_FIELDS: [&str; 7] = [
    "v",
    "record_id",
    "instance_id",
    "written_at",
    "position_id",
    "cycle_id",
    "origin",
];

/// One `execution` entry body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionEntry {
    /// Always [`EXECUTION_ENTRY_VERSION`].
    pub v: u32,
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    pub written_at: OffsetDateTime,
    pub position_id: Option<Uuid>,
    pub cycle_id: Option<Uuid>,
    pub origin: Option<ExecOrigin>,
    /// The profile the order or trade ran under (feature 011): on an `order_request` that
    /// places an order and on `position_closed`. Absent in an entry written before format 8.
    pub strategy: Option<StrategyChoice>,
    pub event: ExecutionEvent,
}

/// Stored only when present, so an entry written before format 8 is byte-for-byte what it was.
const STRATEGY_FIELD: &str = "strategy";

impl ExecutionEntry {
    pub fn new(
        record_id: InstanceId,
        instance_id: InstanceId,
        written_at: OffsetDateTime,
        event: ExecutionEvent,
    ) -> Self {
        Self {
            v: EXECUTION_ENTRY_VERSION,
            record_id,
            instance_id,
            written_at,
            position_id: None,
            cycle_id: None,
            origin: None,
            strategy: None,
            event,
        }
    }

    /// The profile of the order or trade; `trend_following@1` when the entry names none.
    pub fn strategy_choice(&self) -> StrategyChoice {
        self.strategy.unwrap_or_default()
    }

    #[must_use]
    pub fn with_strategy(mut self, strategy: StrategyChoice) -> Self {
        self.strategy = Some(strategy);
        self
    }

    #[must_use]
    pub fn with_position(mut self, position_id: Uuid) -> Self {
        self.position_id = Some(position_id);
        self
    }

    #[must_use]
    pub fn with_cycle(mut self, cycle_id: Uuid) -> Self {
        self.cycle_id = Some(cycle_id);
        self
    }

    #[must_use]
    pub fn with_origin(mut self, origin: ExecOrigin) -> Self {
        self.origin = Some(origin);
        self
    }

    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if self.v != EXECUTION_ENTRY_VERSION {
            return fail("v", "must be 1");
        }
        if self.written_at.offset() != UtcOffset::UTC {
            return fail("written_at", "must be a UTC time");
        }
        let carries_strategy = matches!(
            &self.event,
            ExecutionEvent::OrderRequest(_) | ExecutionEvent::PositionClosed(_)
        );
        if self.strategy.is_some() && !carries_strategy {
            return fail(
                STRATEGY_FIELD,
                "is carried by order_request and position_closed entries only",
            );
        }
        match &self.event {
            ExecutionEvent::PositionOpened(_)
            | ExecutionEvent::PositionChanged(_)
            | ExecutionEvent::PositionClosed(_)
            | ExecutionEvent::MonitoringStopped(_)
            | ExecutionEvent::Residual(_)
                if self.position_id.is_none() =>
            {
                fail("position_id", "is required for a position event")
            }
            ExecutionEvent::ActionRefused(refused)
                if !REFUSAL_REASONS.contains(&refused.reason.as_str()) =>
            {
                fail("reason", "is not a refusal reason")
            }
            ExecutionEvent::ActionDiscarded(discarded)
                if !super::record::PRE_POLICY_DISCARD_REASONS
                    .iter()
                    .chain(&super::record::EXECUTION_DISCARD_REASONS)
                    .any(|r| *r == discarded.reason) =>
            {
                fail("reason", "is not a discard reason")
            }
            ExecutionEvent::OrderRequest(request)
                if request.order.status != OrderStatus::PendingSubmission =>
            {
                fail("order.status", "must be pending_submission")
            }
            ExecutionEvent::OrderIntent(intent) if intent.at.offset() != UtcOffset::UTC => {
                fail("at", "must be a UTC time")
            }
            ExecutionEvent::OrderIntent(intent) if intent.quantity <= Decimal::ZERO => {
                fail("quantity", "must be positive")
            }
            ExecutionEvent::OrderIntent(intent) if intent.client_id.is_empty() => {
                fail("client_id", "is required")
            }
            ExecutionEvent::IntentResolved(resolved) if resolved.at.offset() != UtcOffset::UTC => {
                fail("at", "must be a UTC time")
            }
            ExecutionEvent::IntentResolved(resolved)
                if resolved.outcome == IntentOutcome::NotPlaced
                    && resolved.venue_order.is_some() =>
            {
                fail("venue_order", "is absent when the intent was not placed")
            }
            _ => Ok(()),
        }
    }

    /// The flat JSON object. No validation.
    pub fn to_value(&self) -> Result<Value, RecordError> {
        let fail = |e: serde_json::Error| {
            RecordError::new("execution", format!("cannot be serialised: {e}"))
        };
        let Value::Object(mut object) = serde_json::to_value(&self.event).map_err(fail)? else {
            return Err(RecordError::new("execution", "is not an object"));
        };
        object.insert("v".into(), self.v.into());
        for (name, value) in [
            ("record_id", serde_json::to_value(self.record_id)),
            ("instance_id", serde_json::to_value(self.instance_id)),
            (
                "written_at",
                time::serde::rfc3339::serialize(&self.written_at, serde_json::value::Serializer),
            ),
            ("position_id", serde_json::to_value(self.position_id)),
            ("cycle_id", serde_json::to_value(self.cycle_id)),
            ("origin", serde_json::to_value(&self.origin)),
        ] {
            object.insert(name.into(), value.map_err(fail)?);
        }
        if let Some(strategy) = &self.strategy {
            object.insert(
                STRATEGY_FIELD.into(),
                serde_json::to_value(strategy).map_err(fail)?,
            );
        }
        Ok(Value::Object(object))
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(&self.to_value()?)
            .map_err(|e| RecordError::new("execution", format!("cannot be serialised: {e}")))
    }

    /// Read a stored entry. An unknown `event`, an unknown field or a missing field is an error.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let fail = |e: serde_json::Error| RecordError::new("execution", e.to_string());
        let Value::Object(mut object) = serde_json::from_str::<Value>(text).map_err(fail)? else {
            return Err(RecordError::new("execution", "is not an object"));
        };
        let strategy = object
            .remove(STRATEGY_FIELD)
            .map(|v| serde_json::from_value::<StrategyChoice>(v).map_err(fail))
            .transpose()?;
        let mut take = |name: &'static str| {
            object
                .remove(name)
                .ok_or_else(|| RecordError::new(name, "is missing"))
        };
        let [
            v,
            record_id,
            instance_id,
            written_at,
            position_id,
            cycle_id,
            origin,
        ] = COMMON_FIELDS.map(&mut take);
        let written_at: String = serde_json::from_value(written_at?).map_err(fail)?;
        let entry = Self {
            v: serde_json::from_value(v?).map_err(fail)?,
            record_id: serde_json::from_value(record_id?).map_err(fail)?,
            instance_id: serde_json::from_value(instance_id?).map_err(fail)?,
            written_at: crate::clock::parse_rfc3339(&written_at)
                .map_err(|e| RecordError::new("written_at", e.to_string()))?,
            position_id: serde_json::from_value(position_id?).map_err(fail)?,
            cycle_id: serde_json::from_value(cycle_id?).map_err(fail)?,
            origin: serde_json::from_value(origin?).map_err(fail)?,
            strategy,
            event: serde_json::from_value(Value::Object(object)).map_err(fail)?,
        };
        entry.validate()?;
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn id(n: u64) -> InstanceId {
        let ids = crate::ids::SequenceIdGenerator::new();
        for _ in 1..n {
            crate::ids::IdGenerator::next_id(&ids);
        }
        crate::ids::IdGenerator::next_id(&ids)
    }

    fn entry(event: ExecutionEvent) -> ExecutionEntry {
        ExecutionEntry::new(id(1), id(2), datetime!(2026-12-20 17:00:00 UTC), event)
    }

    fn opened() -> ExecutionEvent {
        ExecutionEvent::AccountOpened(AccountOpened {
            quote_asset: "USDT".into(),
            base_asset: "BTC".into(),
            allocation: Decimal::from(1000),
            slippage: Decimal::new(1, 3),
            event_move: Decimal::new(3, 2),
        })
    }

    #[test]
    fn an_entry_round_trips_through_its_stored_json() {
        let original = entry(opened());
        let json = original.to_json().unwrap();
        assert!(json.contains("\"event\":\"account_opened\""), "{json}");
        assert!(json.contains("\"allocation\":\"1000\""), "{json}");
        assert_eq!(ExecutionEntry::from_json(&json).unwrap(), original);
    }

    #[test]
    fn an_unknown_event_or_field_is_an_error() {
        let json = entry(opened()).to_json().unwrap();
        let unknown_event = json.replace("account_opened", "account_closed");
        assert!(ExecutionEntry::from_json(&unknown_event).is_err());
        let extra = json.replacen('{', "{\"future\":true,", 1);
        assert!(ExecutionEntry::from_json(&extra).is_err());
        let extra_event_field = json.replacen('{', "{\"unexpected\":1,", 1);
        assert!(ExecutionEntry::from_json(&extra_event_field).is_err());
    }

    #[test]
    fn a_position_event_needs_its_position() {
        let moved = entry(ExecutionEvent::MonitoringStopped(MonitoringStopped {
            quantity: Decimal::ONE,
            stop_price: Decimal::from(99),
        }));
        assert_eq!(moved.to_json().unwrap_err().field, "position_id");
        assert!(moved.with_position(Uuid::from_u128(7)).to_json().is_ok());
    }

    #[test]
    fn refusal_and_discard_reasons_are_closed_sets() {
        let refused = |reason: &str| {
            entry(ExecutionEvent::ActionRefused(ActionRefused {
                action: serde_json::json!({"type": "entry"}),
                reason: reason.into(),
            }))
        };
        assert!(refused("not_bound").to_json().is_ok());
        assert!(refused("because").to_json().is_err());
        let discarded = |reason: &str| {
            entry(ExecutionEvent::ActionDiscarded(ActionDiscarded {
                action: serde_json::json!({}),
                reason: reason.into(),
                requested: None,
                held: Some(Decimal::ONE),
            }))
        };
        assert!(discarded("insufficient_cash").to_json().is_ok());
        assert!(discarded("position_exists").to_json().is_ok());
        assert!(discarded("whatever").to_json().is_err());
    }

    fn intent() -> OrderIntent {
        OrderIntent {
            intent_id: id(3),
            client_id: "act-0123456789abcdef0123456789abcdef".into(),
            purpose: IntentPurpose::StopPlace,
            side: OrderSide::Sell,
            quantity: Decimal::new(5, 1),
            price: Some(Decimal::from(95)),
            cause_record_id: id(4),
            cause_seq: 2,
            at: datetime!(2026-12-20 17:00:00 UTC),
        }
    }

    #[test]
    fn an_order_intent_and_its_resolution_round_trip_with_the_names_of_the_data_model() {
        let original = entry(ExecutionEvent::OrderIntent(intent()));
        let json = original.to_json().unwrap();
        assert!(json.contains("\"event\":\"order_intent\""), "{json}");
        assert!(json.contains("\"purpose\":\"stop_place\""), "{json}");
        assert!(json.contains("\"cause_seq\":2"), "{json}");
        assert_eq!(ExecutionEntry::from_json(&json).unwrap(), original);

        let resolved = entry(ExecutionEvent::IntentResolved(IntentResolved {
            intent_id: id(3),
            client_id: "act-0123456789abcdef0123456789abcdef".into(),
            outcome: IntentOutcome::NotPlaced,
            venue_order: None,
            resolved_by: ResolvedBy::Recovery,
            at: datetime!(2026-12-20 17:00:05 UTC),
        }));
        let json = resolved.to_json().unwrap();
        assert!(json.contains("\"event\":\"intent_resolved\""), "{json}");
        assert!(json.contains("\"outcome\":\"not_placed\""), "{json}");
        assert!(json.contains("\"resolved_by\":\"recovery\""), "{json}");
        assert_eq!(ExecutionEntry::from_json(&json).unwrap(), resolved);
    }

    #[test]
    fn an_intent_needs_a_quantity_and_a_client_id_and_a_not_placed_outcome_has_no_order() {
        let mut bad = intent();
        bad.quantity = Decimal::ZERO;
        assert_eq!(
            entry(ExecutionEvent::OrderIntent(bad))
                .to_json()
                .unwrap_err()
                .field,
            "quantity"
        );
        let mut bad = intent();
        bad.client_id.clear();
        assert_eq!(
            entry(ExecutionEvent::OrderIntent(bad))
                .to_json()
                .unwrap_err()
                .field,
            "client_id"
        );
        let resolved = |outcome, venue_order: Option<&str>| {
            entry(ExecutionEvent::IntentResolved(IntentResolved {
                intent_id: id(3),
                client_id: "act-1".into(),
                outcome,
                venue_order: venue_order.map(str::to_owned),
                resolved_by: ResolvedBy::Executor,
                at: datetime!(2026-12-20 17:00:05 UTC),
            }))
        };
        assert!(
            resolved(IntentOutcome::Placed, Some("o-1"))
                .to_json()
                .is_ok()
        );
        assert_eq!(
            resolved(IntentOutcome::NotPlaced, Some("o-1"))
                .to_json()
                .unwrap_err()
                .field,
            "venue_order"
        );
    }
}
