//! Control request and answer types: `ControlRequest`, `ControlAction`, `ControlAnswer`, `Origin`,
//! `KillChoice` (data-model.md §2-§4).
//!
//! Every serialized struct is `deny_unknown_fields`, so a request with a field this version does
//! not know is rejected whole, never half-read.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::domain::state::InstanceState;
use crate::policy::input::{decimal, decimal_opt};

/// `ControlRequest.format`: the only request format this version reads.
pub const CONTROL_REQUEST_FORMAT: u32 = 1;

/// What the Operator chose for the position when killing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KillChoice {
    KeepPositions,
    Flatten,
}

/// Where a control came from. A dashboard session is stored only as the opaque id (first 16 hex
/// of SHA-256 of the session secret, never the secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Origin {
    Dashboard { session: String },
    CommandLine,
}

impl Origin {
    /// A dashboard origin for `session`, which must already be the opaque id.
    pub fn dashboard(session: impl Into<String>) -> Self {
        Self::Dashboard {
            session: session.into(),
        }
    }

    pub fn is_dashboard(&self) -> bool {
        matches!(self, Self::Dashboard { .. })
    }
}

/// What the Operator chose for the drawdown peak when resuming from a drawdown halt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeakFlag {
    ResetPeak,
    KeepPeak,
}

/// The action of a request (tagged by `kind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlAction {
    Kill {
        choice: KillChoice,
    },
    ResumeKilled {
        acknowledged: bool,
    },
    ResumeDrawdown {
        peak: PeakFlag,
        acknowledged: bool,
    },
    ClosePosition,
    CancelEntry {
        order_id: Uuid,
    },
    TightenStop {
        #[serde(with = "decimal")]
        new_stop: Decimal,
    },
    RequestCycle,
}

impl ControlAction {
    /// The `action_type` stored in the Operator Action entry.
    pub fn action_type(&self) -> ActionType {
        match self {
            Self::Kill { .. } => ActionType::Kill,
            Self::ResumeKilled { .. } => ActionType::ResumeKilled,
            Self::ResumeDrawdown { .. } => ActionType::ResumeDrawdown,
            Self::ClosePosition => ActionType::ClosePosition,
            Self::CancelEntry { .. } => ActionType::CancelEntry,
            Self::TightenStop { .. } => ActionType::TightenStop,
            Self::RequestCycle => ActionType::RequestCycle,
        }
    }

    /// Whether the command line may issue this action (data-model.md §3 `origins`).
    pub fn allowed_from(&self, origin: &Origin) -> bool {
        match self {
            Self::Kill { .. } | Self::ResumeKilled { .. } | Self::ResumeDrawdown { .. } => true,
            Self::ClosePosition
            | Self::CancelEntry { .. }
            | Self::TightenStop { .. }
            | Self::RequestCycle => origin.is_dashboard(),
        }
    }
}

/// `OperatorAction.action_type` (data-model.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionType {
    Kill,
    ResumeKilled,
    ResumeDrawdown,
    ClosePosition,
    CancelEntry,
    TightenStop,
    RequestCycle,
}

/// Why a request is not acceptable before any state is looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestError {
    pub field: &'static str,
    pub message: String,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.field, self.message)
    }
}

impl std::error::Error for RequestError {}

/// A request from the dashboard (in process) or the CLI (inbox file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    pub format: u32,
    /// UUID v7; a repeated id returns the recorded outcome and acts once (research R12).
    pub request_id: Uuid,
    pub origin: Origin,
    /// From the sender's clock; informational. The Instance decides with its own clock.
    #[serde(with = "time::serde::rfc3339")]
    pub requested_at: OffsetDateTime,
    pub action: ControlAction,
    /// The exact text the Operator saw.
    pub confirmation_text: String,
    /// Must be `true`; a request with `false` is rejected unread.
    pub confirmed: bool,
}

impl ControlRequest {
    /// The rules that need only the request itself.
    pub fn validate(&self) -> Result<(), RequestError> {
        let fail = |field: &'static str, message: &str| {
            Err(RequestError {
                field,
                message: message.to_owned(),
            })
        };
        if self.format != CONTROL_REQUEST_FORMAT {
            return fail("format", "must be 1");
        }
        if self.request_id.get_version_num() != 7 {
            return fail("request_id", "must be a UUID v7");
        }
        if !self.confirmed {
            return fail("confirmed", "must be true");
        }
        if self.requested_at.offset() != UtcOffset::UTC {
            return fail("requested_at", "must be a UTC time");
        }
        if !self.action.allowed_from(&self.origin) {
            return fail("origin", "may not issue this action");
        }
        match &self.action {
            ControlAction::ResumeKilled {
                acknowledged: false,
            }
            | ControlAction::ResumeDrawdown {
                acknowledged: false,
                ..
            } => fail("acknowledged", "must be true"),
            ControlAction::TightenStop { new_stop } if *new_stop <= Decimal::ZERO => {
                fail("new_stop", "must be a positive price")
            }
            _ => Ok(()),
        }
    }

    /// Read a request and check it. Unknown fields and any rule above are refused.
    pub fn from_json(text: &str) -> Result<Self, RequestError> {
        let request: Self = serde_json::from_str(text).map_err(|e| RequestError {
            field: "request",
            message: e.to_string(),
        })?;
        request.validate()?;
        Ok(request)
    }
}

/// What came of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    NoChange,
    Refused,
}

/// Why a request was refused: the rule, what was measured against what limit, and the
/// what / did / next text of NFR-7.4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusalReason {
    pub rule: String,
    pub measured: Option<String>,
    pub limit: Option<String>,
    pub what: String,
    pub did: String,
    pub next: String,
}

/// One active halt, as shown in a status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HaltStatus {
    pub rule: String,
    pub measured: Option<String>,
    pub limit: Option<String>,
}

/// What a Killed Instance did: the choice, who asked, when, and how far a flatten got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KillStatus {
    pub choice: KillChoice,
    pub origin: Origin,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// `none` (positions kept), `confirmed`, or what is still unconfirmed.
    pub flatten: String,
    #[serde(with = "decimal_opt")]
    pub residual: Option<Decimal>,
}

/// The Instance as seen right after a control (data-model.md §4 `status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlStatus {
    pub state: InstanceState,
    pub kill: Option<KillStatus>,
    #[serde(with = "decimal_opt")]
    pub position_qty: Option<Decimal>,
    pub open_orders: Vec<Uuid>,
    pub halts: Vec<HaltStatus>,
}

/// The answer to a request (CLI inbox `<request_id>.answer.json`, or the dashboard response).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlAnswer {
    pub request_id: Uuid,
    pub outcome: Outcome,
    pub reason: Option<RefusalReason>,
    pub status: ControlStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub answered_at: OffsetDateTime,
}

impl ControlAnswer {
    /// A refusal carries a reason and nothing else does.
    pub fn validate(&self) -> Result<(), RequestError> {
        if (self.outcome == Outcome::Refused) != self.reason.is_some() {
            return Err(RequestError {
                field: "reason",
                message: "is present exactly when the outcome is refused".to_owned(),
            });
        }
        Ok(())
    }
}
