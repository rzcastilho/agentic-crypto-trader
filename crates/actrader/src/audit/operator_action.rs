//! The `operator_action` trail entry (`kind = "operator_action"`; envelope `v = 1` with body
//! `v = 1`, or from feature 011 envelope `v = 8` with body `v = 2`): one entry per Operator
//! control, appended before any order command (feature 010, contracts/trail-entries-v7.md,
//! data-model.md §5; feature 011, contracts/trail-entries-v8.md).
//!
//! Stored as one flat JSON object. The dashboard session is stored only as the opaque id inside
//! `origin`, never the session secret. Refused and no-change actions are recorded too.

use std::collections::BTreeMap;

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

/// Newest `OperatorActionEntry.v`: body v2 adds the settings action types, outcomes and the
/// `settings` field. A body v1 stays valid and is written for the feature 010 controls.
pub const OPERATOR_ACTION_ENTRY_VERSION: u32 = 2;

/// `OperatorActionEntry.v` of the feature 010 controls.
pub const OPERATOR_ACTION_ENTRY_V1: u32 = 1;

/// Envelope `v` of a body v1 `operator_action` entry (like an `approval` entry, it is not tied
/// to the decision format the trail has reached).
pub const OPERATOR_ACTION_ENVELOPE_VERSION: u32 = 1;

/// Envelope `v` of a body v2 entry: the record format that introduced it (feature 011).
pub const OPERATOR_ACTION_ENVELOPE_VERSION_V2: u32 = 8;

/// The envelope `v` an entry of body version `body_v` is sealed with.
pub fn envelope_version_for(body_v: u32) -> u32 {
    if body_v >= OPERATOR_ACTION_ENTRY_VERSION {
        OPERATOR_ACTION_ENVELOPE_VERSION_V2
    } else {
        OPERATOR_ACTION_ENVELOPE_VERSION
    }
}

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

/// How a settings change moved the value relative to the one in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsChangeKind {
    Loosen,
    Tighten,
    Unchanged,
    Refused,
}

/// What a `settings_promoted` entry put in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPromoted {
    pub action_ids: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub in_force_from: OffsetDateTime,
}

/// The settings part of a body v2 entry (data-model.md `OperatorActionEntry.settings`). It never
/// holds the session secret or a confirm token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsChange {
    /// The form key.
    pub setting: String,
    /// Display notation (`1%`, `breakout@1`, `advanced`).
    pub previous: String,
    pub new: String,
    /// The value in force when the change was judged; differs from `previous` when a pending
    /// change was replaced.
    pub in_force_before: String,
    pub kind: SettingsChangeKind,
    /// The violated bound, for a refusal.
    pub bound: Option<String>,
    pub figures_used: Vec<(String, String)>,
    /// The profile name, for `config_profile_*` actions.
    pub profile: Option<String>,
    /// Values saved, or the old values on an overwrite.
    pub profile_values: Option<BTreeMap<String, String>>,
    pub promoted: Option<SettingsPromoted>,
}

impl ActionType {
    /// Whether the action exists only from body v2.
    pub fn is_settings_action(self) -> bool {
        matches!(
            self,
            ActionType::LimitChange
                | ActionType::StrategyProfileChange
                | ActionType::ModelTierChange
                | ActionType::ConfigProfileSaved
                | ActionType::ConfigProfileOverwritten
                | ActionType::ConfigProfileDeleted
                | ActionType::SettingsPromoted
        )
    }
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
    /// Body v2 only: what a settings or profile action changed. Absent on v1 bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<SettingsChange>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

impl OperatorActionEntry {
    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if !(OPERATOR_ACTION_ENTRY_V1..=OPERATOR_ACTION_ENTRY_VERSION).contains(&self.v) {
            return fail("v", "must be 1 or 2");
        }
        if self.at.offset() != UtcOffset::UTC {
            return fail("at", "must be a UTC time");
        }
        // A promotion is the system's own entry; every other action was confirmed.
        if (self.action_type == ActionType::SettingsPromoted) == self.confirmation_given {
            return fail(
                "confirmation_given",
                "is true for a recorded action, false for settings_promoted",
            );
        }
        self.validate_settings()?;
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

    /// What exists from body v2 only: the settings action types, outcomes and `settings`.
    fn validate_settings(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        let v2_only = self.action_type.is_settings_action()
            || matches!(self.outcome, Outcome::Pending | Outcome::CancelledPending);
        if self.v < OPERATOR_ACTION_ENTRY_VERSION {
            if v2_only {
                return fail("v", "is 2 for a settings action type or outcome");
            }
            if self.settings.is_some() {
                return fail("settings", "is written only in a body v2 entry");
            }
            return Ok(());
        }
        if self.action_type.is_settings_action() != self.settings.is_some() {
            return fail(
                "settings",
                "is present exactly for a settings or profile action",
            );
        }
        if self.action_type == ActionType::SettingsPromoted {
            let promoted = self.settings.as_ref().and_then(|s| s.promoted.as_ref());
            if promoted.is_none_or(|p| p.action_ids.is_empty()) {
                return fail("settings.promoted", "names the actions it put in force");
            }
            if self.outcome != Outcome::Done || !self.confirmation_text.is_empty() {
                return fail(
                    "outcome",
                    "is done, with no confirmation text, when promoted",
                );
            }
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
