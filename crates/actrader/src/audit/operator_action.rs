//! The `operator_action` trail entry (`kind = "operator_action"`; envelope `v = 1` with body
//! `v = 1`, from feature 011 envelope `v = 8` with body `v = 2`, from feature 012 envelope `v = 9`
//! with body `v = 3`, from feature 014 envelope `v = 10` with body `v = 4`): one entry per Operator control, appended before any order command (feature
//! 010, contracts/trail-entries-v7.md, data-model.md §5; feature 011, contracts/trail-entries-v8.md;
//! feature 012, contracts/trail-entries-v9.md, data-model.md §12).
//!
//! Stored as one flat JSON object. The dashboard session is stored only as the opaque id inside
//! `origin`, never the session secret. Refused and no-change actions are recorded too.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use super::record::{ReconciliationStatus, RecordError};
use crate::control::request::{ActionType, KillChoice, Origin, Outcome};
use crate::domain::state::InstanceState;
use crate::ids::InstanceId;
use crate::policy::PolicyEvaluation;
use crate::policy::input::decimal_opt;

/// Newest `OperatorActionEntry.v`: body v3 adds the AI spend action types and the `ai_spend`
/// field. Bodies v1 and v2 stay valid and are read unchanged.
pub const OPERATOR_ACTION_ENTRY_VERSION: u32 = 3;

/// `OperatorActionEntry.v` of the feature 011 settings actions: the settings action types,
/// outcomes and the `settings` field.
pub const OPERATOR_ACTION_ENTRY_V2: u32 = 2;

/// `OperatorActionEntry.v` of the feature 010 controls.
pub const OPERATOR_ACTION_ENTRY_V1: u32 = 1;

/// Envelope `v` of a body v1 `operator_action` entry (like an `approval` entry, it is not tied
/// to the decision format the trail has reached).
pub const OPERATOR_ACTION_ENVELOPE_VERSION: u32 = 1;

/// Envelope `v` of a body v2 entry: the record format that introduced it (feature 011).
pub const OPERATOR_ACTION_ENVELOPE_VERSION_V2: u32 = 8;

/// Envelope `v` of a body v3 entry: the record format that introduced it (feature 012).
pub const OPERATOR_ACTION_ENVELOPE_VERSION_V3: u32 = 9;

/// The envelope `v` an entry of body version `body_v` is sealed with.
pub fn envelope_version_for(body_v: u32) -> u32 {
    if body_v >= OPERATOR_ACTION_ENTRY_VERSION {
        OPERATOR_ACTION_ENVELOPE_VERSION_V3
    } else if body_v >= OPERATOR_ACTION_ENTRY_V2 {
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

/// The AI spend part of a body v3 entry (data-model.md §12). The `origin` and
/// `confirmation_text` of the data model are the entry's own fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiSpendChange {
    /// `ai_price_change`: a tier's price changed (`kind` and the values as display text).
    AiPrice {
        tier: String,
        kind: SettingsChangeKind,
        previous: String,
        new: String,
    },
    /// `ai_daily_cap_change`: the daily cap changed.
    AiDailyCap {
        previous: String,
        new: String,
        kind: SettingsChangeKind,
    },
    /// `resume_ai_spend`: the Operator resumed after a spend halt; every figure is a decimal
    /// string, `above` is whether the rolling spend was still above the threshold.
    Resume {
        acknowledged: bool,
        shown_text: String,
        rolling_30d: String,
        pct: String,
        threshold: String,
        allocation: String,
        above: bool,
    },
}

impl ActionType {
    /// Whether the action exists only from body v3.
    pub fn is_ai_spend_action(self) -> bool {
        matches!(
            self,
            ActionType::AiPriceChange | ActionType::AiDailyCapChange | ActionType::ResumeAiSpend
        )
    }
}

impl AiSpendChange {
    /// The action type this body belongs to.
    pub fn action_type(&self) -> ActionType {
        match self {
            Self::AiPrice { .. } => ActionType::AiPriceChange,
            Self::AiDailyCap { .. } => ActionType::AiDailyCapChange,
            Self::Resume { .. } => ActionType::ResumeAiSpend,
        }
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
    /// Body v3 only: what an AI spend action changed. Absent on v1 and v2 bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_spend: Option<AiSpendChange>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

impl OperatorActionEntry {
    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if !(OPERATOR_ACTION_ENTRY_V1..=OPERATOR_ACTION_ENTRY_VERSION).contains(&self.v) {
            return fail("v", "must be 1, 2 or 3");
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
        self.validate_ai_spend()?;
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
        if self.v < OPERATOR_ACTION_ENTRY_V2 {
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

    /// What exists from body v3 only: the AI spend action types and `ai_spend`.
    fn validate_ai_spend(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if self.v < OPERATOR_ACTION_ENTRY_VERSION {
            if self.action_type.is_ai_spend_action() {
                return fail("v", "is 3 for an AI spend action type");
            }
            if self.ai_spend.is_some() {
                return fail("ai_spend", "is written only in a body v3 entry");
            }
            return Ok(());
        }
        match &self.ai_spend {
            Some(body) if body.action_type() == self.action_type => Ok(()),
            _ if self.action_type.is_ai_spend_action() => fail(
                "ai_spend",
                "is present, and of the action's type, for an AI spend action",
            ),
            Some(_) => fail("ai_spend", "is present only for an AI spend action"),
            None => Ok(()),
        }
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

// ---------------------------------------------------------------------------------------------
// Body v4: the restart and recovery actions (feature 014, data-model.md §11)
// ---------------------------------------------------------------------------------------------

/// `OperatorActionEntry.v` of the feature 014 recovery actions: `start_choice`, `start_fresh`,
/// `rerun_reconciliation`, `dismiss_recovery_summary`.
pub const OPERATOR_ACTION_ENTRY_V4: u32 = 4;

/// Envelope `v` of a body v4 entry: the record format that introduced it (feature 014).
pub const OPERATOR_ACTION_ENVELOPE_VERSION_V4: u32 = 10;

/// What the Operator chose at start (data-model.md §11 `Start Choice.choice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartChoice {
    ResumePrevious,
    StartFresh,
}

/// How the choice was given (data-model.md §11 `Start Choice.how_given`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HowGiven {
    /// Answered at the terminal prompt.
    Prompt,
    /// Given as `--on-difference`.
    Option,
}

/// A setting that differs between the previous Instance and what the Operator asked for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartDifference {
    /// `allocation`, `config_profile` or `strategy_profile`.
    pub field: String,
    pub previous: String,
    pub requested: String,
}

/// What a recovery action did (data-model.md §11). It is the entry's `action`, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecoveryAction {
    /// `start_choice`: how a start that found differing settings was settled.
    StartChoice {
        choice: StartChoice,
        how_given: HowGiven,
        differences: Vec<StartDifference>,
        /// The settings the previous Instance ran under, by key, as display text.
        previous_settings: BTreeMap<String, String>,
        requested_settings: BTreeMap<String, String>,
    },
    /// `start_fresh`: a new Instance that supersedes the prior one, if there was one.
    StartFresh { prior_instance: Option<InstanceId> },
    /// `rerun_reconciliation`: the Operator re-ran the reconciliation steps.
    RerunReconciliation { result: ReconciliationStatus },
    /// `dismiss_recovery_summary`: the Operator dismissed a summary.
    DismissRecoverySummary { summary_id: InstanceId },
}

impl RecoveryAction {
    /// The action as named in the data model.
    pub fn name(&self) -> &'static str {
        match self {
            Self::StartChoice { .. } => "start_choice",
            Self::StartFresh { .. } => "start_fresh",
            Self::RerunReconciliation { .. } => "rerun_reconciliation",
            Self::DismissRecoverySummary { .. } => "dismiss_recovery_summary",
        }
    }
}

/// One `operator_action` entry of body version 4 (envelope `v = 10`): the recovery actions.
///
/// A separate type from [`OperatorActionEntry`] on purpose: those entries describe a control that
/// acts on a running Instance (state before and after, refusal, confirmation), which none of
/// these has. Read with [`super::formats::decode_recovery_action`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryActionEntry {
    /// Always [`OPERATOR_ACTION_ENTRY_V4`].
    pub v: u32,
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    pub action_id: Uuid,
    pub origin: Origin,
    pub action: RecoveryAction,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

impl RecoveryActionEntry {
    pub fn new(
        record_id: InstanceId,
        instance_id: InstanceId,
        action_id: Uuid,
        origin: Origin,
        action: RecoveryAction,
        at: OffsetDateTime,
    ) -> Self {
        Self {
            v: OPERATOR_ACTION_ENTRY_V4,
            record_id,
            instance_id,
            action_id,
            origin,
            action,
            at,
        }
    }

    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        if self.v != OPERATOR_ACTION_ENTRY_V4 {
            return Err(RecordError::new("v", "must be 4"));
        }
        if self.at.offset() != UtcOffset::UTC {
            return Err(RecordError::new("at", "must be a UTC time"));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::envelope::{EntryKind, Envelope, GENESIS_PREV};
    use crate::audit::formats::decode_operator_action;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    fn entry(v: u32, action_type: ActionType, ai: Option<AiSpendChange>) -> OperatorActionEntry {
        let ids = SequenceIdGenerator::new();
        let values = ActionValues {
            state: InstanceState::Running,
            position_qty: None,
            stop: None,
            peak: None,
            threshold: "unlimited".to_owned(),
        };
        OperatorActionEntry {
            v,
            record_id: ids.next_id(),
            instance_id: ids.next_id(),
            action_id: Uuid::nil(),
            action_type,
            origin: Origin::CommandLine,
            confirmation_text: "confirm".to_owned(),
            confirmation_given: true,
            outcome: Outcome::Done,
            refusal: None,
            before: values.clone(),
            after: values,
            kill: None,
            decision_ref: None,
            evaluation: None,
            settings: None,
            ai_spend: ai,
            at: datetime!(2026-12-30 09:00:00 UTC),
        }
    }

    fn bodies() -> [(ActionType, AiSpendChange); 3] {
        [
            (
                ActionType::AiPriceChange,
                AiSpendChange::AiPrice {
                    tier: "standard".into(),
                    kind: SettingsChangeKind::Loosen,
                    previous: "1".into(),
                    new: "2".into(),
                },
            ),
            (
                ActionType::AiDailyCapChange,
                AiSpendChange::AiDailyCap {
                    previous: "3.00".into(),
                    new: "2.00".into(),
                    kind: SettingsChangeKind::Tighten,
                },
            ),
            (
                ActionType::ResumeAiSpend,
                AiSpendChange::Resume {
                    acknowledged: true,
                    shown_text: "rolling spend is above 5%".into(),
                    rolling_30d: "52.5".into(),
                    pct: "5.25".into(),
                    threshold: "5".into(),
                    allocation: "1000".into(),
                    above: true,
                },
            ),
        ]
    }

    #[test]
    fn each_ai_spend_body_round_trips_in_a_v3_entry_sealed_at_envelope_9() {
        for (action, body) in bodies() {
            let entry = entry(3, action, Some(body));
            let json = entry.to_json().unwrap();
            assert_eq!(OperatorActionEntry::from_json(&json).unwrap(), entry);
            let envelope = Envelope::seal(
                envelope_version_for(entry.v),
                1,
                EntryKind::OperatorAction,
                GENESIS_PREV,
                json,
            )
            .unwrap();
            assert_eq!(envelope.v, 9);
            assert_eq!(decode_operator_action(&envelope).unwrap(), entry);
        }
    }

    #[test]
    fn an_ai_spend_action_needs_body_v3_and_its_own_body() {
        for (action, body) in bodies() {
            assert!(entry(2, action, Some(body.clone())).to_json().is_err());
            assert!(entry(3, action, None).to_json().is_err());
        }
        let (_, price) = bodies().into_iter().next().unwrap();
        assert!(
            entry(3, ActionType::AiDailyCapChange, Some(price.clone()))
                .to_json()
                .is_err()
        );
        assert!(
            entry(3, ActionType::RequestCycle, Some(price))
                .to_json()
                .is_err()
        );
        assert!(entry(3, ActionType::RequestCycle, None).to_json().is_ok());
    }

    #[test]
    fn older_actions_read_unchanged_with_no_ai_spend_body() {
        for (v, envelope_v, action) in [
            (1, 1, ActionType::RequestCycle),
            (2, 8, ActionType::RequestCycle),
        ] {
            let entry = entry(v, action, None);
            let json = entry.to_json().unwrap();
            assert!(!json.contains("ai_spend"), "{json}");
            let envelope =
                Envelope::seal(envelope_v, 1, EntryKind::OperatorAction, GENESIS_PREV, json)
                    .unwrap();
            let read = decode_operator_action(&envelope).unwrap();
            assert_eq!(read, entry);
            assert!(read.ai_spend.is_none());
        }
        assert_eq!(envelope_version_for(1), 1);
        assert_eq!(envelope_version_for(2), 8);
        assert_eq!(envelope_version_for(3), 9);
    }

    #[test]
    fn each_recovery_action_round_trips_in_a_v4_entry_sealed_at_envelope_10() {
        let ids = SequenceIdGenerator::new();
        let actions = [
            RecoveryAction::StartChoice {
                choice: StartChoice::StartFresh,
                how_given: HowGiven::Option,
                differences: vec![StartDifference {
                    field: "allocation".into(),
                    previous: "1000".into(),
                    requested: "500".into(),
                }],
                previous_settings: BTreeMap::from([("allocation".into(), "1000".into())]),
                requested_settings: BTreeMap::from([("allocation".into(), "500".into())]),
            },
            RecoveryAction::StartFresh {
                prior_instance: Some(ids.next_id()),
            },
            RecoveryAction::RerunReconciliation {
                result: ReconciliationStatus::Corrected,
            },
            RecoveryAction::DismissRecoverySummary {
                summary_id: ids.next_id(),
            },
        ];
        for action in actions {
            let name = action.name();
            let entry = RecoveryActionEntry::new(
                ids.next_id(),
                ids.next_id(),
                Uuid::nil(),
                Origin::CommandLine,
                action,
                datetime!(2026-12-30 09:00:00 UTC),
            );
            let json = entry.to_json().unwrap();
            assert!(json.contains(&format!("\"type\":\"{name}\"")), "{json}");
            assert_eq!(RecoveryActionEntry::from_json(&json).unwrap(), entry);
            let envelope = Envelope::seal(
                OPERATOR_ACTION_ENVELOPE_VERSION_V4,
                1,
                EntryKind::OperatorAction,
                GENESIS_PREV,
                json,
            )
            .unwrap();
            assert_eq!(
                crate::audit::formats::decode_recovery_action(&envelope).unwrap(),
                entry
            );
            // A reader of bodies 1-3 does not mistake it for one of its own.
            assert!(decode_operator_action(&envelope).is_err());
        }
    }

    #[test]
    fn a_recovery_action_entry_refuses_a_wrong_version_or_a_local_time() {
        let ids = SequenceIdGenerator::new();
        let mut entry = RecoveryActionEntry::new(
            ids.next_id(),
            ids.next_id(),
            Uuid::nil(),
            Origin::CommandLine,
            RecoveryAction::StartFresh {
                prior_instance: None,
            },
            datetime!(2026-12-30 09:00:00 UTC),
        );
        assert!(entry.to_json().is_ok());
        entry.v = 3;
        assert_eq!(entry.validate().unwrap_err().field, "v");
        entry.v = 4;
        entry.at = datetime!(2026-12-30 09:00:00 -03:00);
        assert_eq!(entry.validate().unwrap_err().field, "at");
    }
}
