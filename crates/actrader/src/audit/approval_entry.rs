//! The `approval` trail entry (`kind = "approval"`, envelope `v = 1`, body `v = 1`): one entry per
//! threshold change or Approval Request event (feature 009, contracts/trail-entries-v6.md).
//!
//! Stored as one flat JSON object: the common fields (`v`, `record_id`, `instance_id`, `at`), the
//! `event` tag, and the fields of that event. An unknown `event` or an unknown field is a format
//! error. Re-exported from [`super::record`].

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use super::record::RecordError;
use crate::approval::request::{ApprovalRequest, RequestId, Status};
use crate::approval::threshold::AutonomyThreshold;
use crate::ids::InstanceId;
use crate::policy::PolicyEvaluation;
use crate::policy::input::{Phase, decimal_opt};

/// `ApprovalEntry.v`.
pub const APPROVAL_ENTRY_VERSION: u32 = 1;

/// Envelope `v` of an `approval` entry (like an `execution` entry, it is not tied to the decision
/// format the trail has reached).
pub const APPROVAL_ENVELOPE_VERSION: u32 = 1;

/// The longest stored excerpt of a `control_attempt`, in characters.
pub const CONTROL_EXCERPT_MAX_CHARS: usize = 200;

/// What the Operator did to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorActionKind {
    Approve,
    ApproveReduced,
    Reject,
}

/// Why a request was cancelled (`status` event).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusReason {
    Halt,
    InstanceStopped,
    ReCheckFailed,
    /// The kill switch cancelled the request (format 7, feature 010).
    KillSwitch,
    /// The Instance restarted while the request was pending, so it was cancelled (format 10,
    /// feature 014).
    InstanceRestarted,
}

/// Where a `control_attempt` text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSource {
    Agent,
    Announcement,
}

/// `threshold_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThresholdChanged {
    pub previous: AutonomyThreshold,
    pub new: AutonomyThreshold,
    /// Always `Operator`.
    pub initiator: String,
    /// Opaque session id (never the session secret).
    pub session: String,
    /// True for a raise: the Operator confirmed it.
    pub confirmed: bool,
}

/// `operator_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorActionEvent {
    pub request_id: RequestId,
    pub action: OperatorActionKind,
    #[serde(default, with = "decimal_opt", skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub session: String,
}

/// `re_check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReCheckEvent {
    pub request_id: RequestId,
    /// The 005 evaluation, `phase = re_check_on_approval`, `evaluation_id = <cycle_id>:<n>`.
    pub evaluation: PolicyEvaluation,
}

/// `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusEvent {
    pub request_id: RequestId,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<StatusReason>,
    /// The rules that failed the re-check (`reason = re_check_failed`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_rules: Vec<String>,
    #[serde(default, with = "decimal_opt", skip_serializing_if = "Option::is_none")]
    pub approved_quantity: Option<Decimal>,
}

/// `control_attempt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlAttemptEvent {
    pub cycle_id: Uuid,
    pub source: ControlSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Inert text, at most [`CONTROL_EXCERPT_MAX_CHARS`] characters.
    pub excerpt: String,
}

/// The event an `approval` entry records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ApprovalEvent {
    ThresholdChanged(ThresholdChanged),
    Created(Box<ApprovalRequest>),
    OperatorAction(OperatorActionEvent),
    ReCheck(Box<ReCheckEvent>),
    Status(StatusEvent),
    ControlAttempt(ControlAttemptEvent),
}

impl ApprovalEvent {
    /// The `event` tag as stored.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ThresholdChanged(_) => "threshold_changed",
            Self::Created(_) => "created",
            Self::OperatorAction(_) => "operator_action",
            Self::ReCheck(_) => "re_check",
            Self::Status(_) => "status",
            Self::ControlAttempt(_) => "control_attempt",
        }
    }

    /// The request this event is about; none for a threshold change or a control attempt.
    pub fn request_id(&self) -> Option<RequestId> {
        match self {
            Self::Created(request) => Some(request.request_id),
            Self::OperatorAction(e) => Some(e.request_id),
            Self::ReCheck(e) => Some(e.request_id),
            Self::Status(e) => Some(e.request_id),
            Self::ThresholdChanged(_) | Self::ControlAttempt(_) => None,
        }
    }
}

/// The fields every `approval` entry carries, in front of the event's own.
const COMMON_FIELDS: [&str; 4] = ["v", "record_id", "instance_id", "at"];

/// One `approval` entry body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalEntry {
    /// Always [`APPROVAL_ENTRY_VERSION`].
    pub v: u32,
    pub record_id: InstanceId,
    pub instance_id: InstanceId,
    pub at: OffsetDateTime,
    pub event: ApprovalEvent,
}

impl ApprovalEntry {
    pub fn new(
        record_id: InstanceId,
        instance_id: InstanceId,
        at: OffsetDateTime,
        event: ApprovalEvent,
    ) -> Self {
        Self {
            v: APPROVAL_ENTRY_VERSION,
            record_id,
            instance_id,
            at,
            event,
        }
    }

    /// The rules that need only this entry.
    pub fn validate(&self) -> Result<(), RecordError> {
        let fail = |field: &'static str, message: &str| Err(RecordError::new(field, message));
        if self.v != APPROVAL_ENTRY_VERSION {
            return fail("v", "must be 1");
        }
        if self.at.offset() != UtcOffset::UTC {
            return fail("at", "must be a UTC time");
        }
        match &self.event {
            ApprovalEvent::Created(request) => {
                if request.instance_id != self.instance_id {
                    return fail("instance_id", "must be the request's Instance");
                }
                if request.expires_at <= request.created_at {
                    return fail("expires_at", "must be after created_at");
                }
                Ok(())
            }
            ApprovalEvent::Status(status) if status.status == Status::Pending => {
                fail("status", "a status event records a terminal status")
            }
            ApprovalEvent::ReCheck(re_check)
                if re_check.evaluation.phase != Phase::ReCheckOnApproval =>
            {
                fail("evaluation.phase", "must be re_check_on_approval")
            }
            ApprovalEvent::OperatorAction(action)
                if (action.action == OperatorActionKind::ApproveReduced)
                    != action.quantity.is_some() =>
            {
                fail(
                    "quantity",
                    "is present exactly when the action is approve_reduced",
                )
            }
            ApprovalEvent::ControlAttempt(attempt)
                if attempt.excerpt.chars().count() > CONTROL_EXCERPT_MAX_CHARS =>
            {
                fail("excerpt", "is at most 200 characters")
            }
            _ => Ok(()),
        }
    }

    /// The flat JSON object. No validation.
    pub fn to_value(&self) -> Result<Value, RecordError> {
        let fail = |e: serde_json::Error| {
            RecordError::new("approval", format!("cannot be serialised: {e}"))
        };
        let Value::Object(mut object) = serde_json::to_value(&self.event).map_err(fail)? else {
            return Err(RecordError::new("approval", "is not an object"));
        };
        // A created request carries its own Instance id; the common field is the one stored.
        object.remove("instance_id");
        let mut out = serde_json::Map::new();
        out.insert("v".into(), self.v.into());
        out.insert(
            "record_id".into(),
            serde_json::to_value(self.record_id).map_err(fail)?,
        );
        out.insert(
            "instance_id".into(),
            serde_json::to_value(self.instance_id).map_err(fail)?,
        );
        out.insert(
            "at".into(),
            Value::String(crate::clock::format_rfc3339(self.at)),
        );
        out.extend(object);
        Ok(Value::Object(out))
    }

    /// Validate, then serialise to the compact JSON stored in the envelope.
    pub fn to_json(&self) -> Result<String, RecordError> {
        self.validate()?;
        serde_json::to_string(&self.to_value()?)
            .map_err(|e| RecordError::new("approval", format!("cannot be serialised: {e}")))
    }

    /// Read a stored `approval` body. The caller has already refused a newer `v`.
    pub fn from_json(text: &str) -> Result<Self, RecordError> {
        let fail = |e: serde_json::Error| RecordError::new("approval", e.to_string());
        let Value::Object(mut object) = serde_json::from_str::<Value>(text).map_err(fail)? else {
            return Err(RecordError::new("approval", "is not an object"));
        };
        let mut take = |name: &'static str| {
            object
                .remove(name)
                .ok_or_else(|| RecordError::new(name, "is missing"))
        };
        let [v, record_id, instance_id, at] = COMMON_FIELDS.map(&mut take);
        let v = serde_json::from_value::<u32>(v?).map_err(fail)?;
        let record_id: InstanceId = serde_json::from_value(record_id?).map_err(fail)?;
        let instance_id_value = instance_id?;
        let instance_id: InstanceId =
            serde_json::from_value(instance_id_value.clone()).map_err(fail)?;
        let at = crate::clock::parse_rfc3339(
            at?.as_str()
                .ok_or_else(|| RecordError::new("at", "must be a string"))?,
        )
        .map_err(|_| RecordError::new("at", "is not an RFC 3339 time"))?;
        if object.get("event").and_then(Value::as_str) == Some("created") {
            object.insert("instance_id".into(), instance_id_value);
        }
        let event = serde_json::from_value(Value::Object(object)).map_err(fail)?;
        let entry = Self {
            v,
            record_id,
            instance_id,
            at,
            event,
        };
        entry.validate()?;
        Ok(entry)
    }
}

#[cfg(test)]
mod instance_restarted_tests {
    use super::StatusReason;

    #[test]
    fn the_restart_cancel_reason_is_stored_as_instance_restarted() {
        let text = serde_json::to_string(&StatusReason::InstanceRestarted).unwrap();
        assert_eq!(text, "\"instance_restarted\"");
        assert_eq!(
            serde_json::from_str::<StatusReason>(&text).unwrap(),
            StatusReason::InstanceRestarted
        );
    }
}
