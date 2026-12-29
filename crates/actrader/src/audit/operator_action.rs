//! The `operator_action` trail entry (`kind = "operator_action"`, envelope `v = 1`, body `v = 1`):
//! one entry per Operator control, appended before any order command (feature 010,
//! contracts/trail-entries-v7.md, data-model.md §5).
//!
//! Stored as one flat JSON object. The dashboard session is stored only as the opaque id inside
//! `origin`, never the session secret. Refused and no-change actions are recorded too.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use super::record::RecordError;
use crate::control::request::{ActionType, KillChoice, Origin, Outcome};
use crate::domain::state::InstanceState;
use crate::ids::InstanceId;
use crate::policy::PolicyEvaluation;
use crate::policy::input::decimal_opt;

/// `OperatorActionEntry.v`.
pub const OPERATOR_ACTION_ENTRY_VERSION: u32 = 1;

/// Envelope `v` of an `operator_action` entry (like an `approval` entry, it is not tied to the
/// decision format the trail has reached).
pub const OPERATOR_ACTION_ENVELOPE_VERSION: u32 = 1;

/// Why a control was refused, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub rule_id: String,
    pub measured: Option<String>,
    pub limit: Option<String>,
    pub message: String,
}

/// The figures an action looked at, before and after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionValues {
    pub state: InstanceState,
    #[serde(with = "decimal_opt")]
    pub position_qty: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub stop: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub peak: Option<Decimal>,
    /// The autonomy threshold as text (`unlimited`, or the figure).
    pub threshold: String,
}

/// The kill-specific part of a `kill` action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KillDetail {
    pub choice: KillChoice,
}

/// A reference to a Decision Record written for the action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorDecisionRef {
    pub record_id: InstanceId,
}

/// One `operator_action` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorActionEntry {
    pub v: u32,
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    /// The request id of the control (UUID v7).
    pub action_id: Uuid,
    pub action_type: ActionType,
    pub origin: Origin,
    pub confirmation_text: String,
    pub confirmation_given: bool,
    pub outcome: Outcome,
    pub refusal: Option<Refusal>,
    pub before: ActionValues,
    pub after: ActionValues,
    pub kill: Option<KillDetail>,
    pub decision_ref: Option<OperatorDecisionRef>,
    /// The Policy Engine evaluation (phase `operator_action` or `kill_switch`) that approved the
    /// order command this action issued; absent when the action issues none. It is stored here,
    /// before the command, so the approval binds to a durably recorded evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<PolicyEvaluation>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

impl OperatorActionEntry {
    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if self.v != OPERATOR_ACTION_ENTRY_VERSION {
            return fail("v", "must be 1");
        }
        if self.at.offset() != UtcOffset::UTC {
            return fail("at", "must be a UTC time");
        }
        if !self.confirmation_given {
            return fail("confirmation_given", "is always true for a recorded action");
        }
        if (self.outcome == Outcome::Refused) != self.refusal.is_some() {
            return fail("refusal", "is present exactly when the outcome is refused");
        }
        if self.outcome != Outcome::Done && self.after != self.before {
            return fail("after", "equals before on a refused or no_change action");
        }
        if (self.action_type == ActionType::Kill) != self.kill.is_some() {
            return fail("kill", "is present exactly for a kill action");
        }
        Ok(())
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(self)
            .map_err(|e| RecordError::new("operator_action", format!("cannot be serialised: {e}")))
    }

    /// Read a stored entry. An unknown field or a missing field is an error.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let entry: Self = serde_json::from_str(text)
            .map_err(|e| RecordError::new("operator_action", e.to_string()))?;
        entry.validate()?;
        Ok(entry)
    }
}
