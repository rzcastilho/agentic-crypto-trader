//! Control request and answer types: `ControlRequest`, `ControlAction`, `ControlAnswer`, `Origin`,
//! `KillChoice` (data-model.md §2-§4).
//!
//! Every serialized struct is `deny_unknown_fields`, so a request with a field this version does
//! not know is rejected whole, never half-read.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::config::limits::{ChangeKind, LimitKey};
use crate::config::settings::{AgentRole, SettingKey, SettingValue};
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
    /// Resume after the 30-day AI spend halt (feature 012); sent by the dashboard only.
    ResumeAiSpend {
        acknowledged: bool,
    },
    /// Delete the Configuration Profile `name` (feature 011); sent by the command line only.
    ConfigProfileDelete {
        name: String,
    },
    /// Re-run reconciliation on the running Instance (feature 014, FR-022); the command line and
    /// the dashboard both send it.
    Reconcile,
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
            Self::ResumeAiSpend { .. } => ActionType::ResumeAiSpend,
            Self::ConfigProfileDelete { .. } => ActionType::ConfigProfileDeleted,
            Self::Reconcile => ActionType::RerunReconciliation,
        }
    }

    /// Whether the command line may issue this action (data-model.md §3 `origins`).
    pub fn allowed_from(&self, origin: &Origin) -> bool {
        match self {
            Self::Kill { .. }
            | Self::ResumeKilled { .. }
            | Self::ResumeDrawdown { .. }
            | Self::ConfigProfileDelete { .. }
            | Self::Reconcile => true,
            Self::ClosePosition
            | Self::CancelEntry { .. }
            | Self::TightenStop { .. }
            | Self::RequestCycle
            | Self::ResumeAiSpend { .. } => origin.is_dashboard(),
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
    /// Body v2 (feature 011): a limit changed on the settings page.
    LimitChange,
    StrategyProfileChange,
    ModelTierChange,
    ConfigProfileSaved,
    ConfigProfileOverwritten,
    ConfigProfileDeleted,
    /// The system's own entry when pending changes come into force.
    SettingsPromoted,
    /// Body v3 (feature 012): a tier's AI price changed.
    AiPriceChange,
    /// Body v3: the daily AI spend cap changed.
    AiDailyCapChange,
    /// Body v3: the Operator resumed after an AI spend halt.
    ResumeAiSpend,
    /// Feature 014: the Operator re-ran reconciliation (`rerun_reconciliation`).
    RerunReconciliation,
}

/// A request about the settings, handed to the desk in process (feature 011). Not a
/// [`ControlRequest`]: it has no confirmation text of its own; the page confirms before it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsRequest {
    /// Make `value` the wish for `key`; `request_id` makes a repeat answer, not act, twice.
    Change {
        request_id: Uuid,
        key: SettingKey,
        value: SettingValue,
    },
    /// Put pending changes in force if the candle close they wait for has come.
    PromoteDue,
    /// The Operator's change from the settings page or the command line: judged against the
    /// bounds and the value in force, recorded on the trail before it is acted on.
    Apply(Box<SettingChange>),
    /// The settings and their history, for the settings page.
    View,
    /// What a limit change would cost, worked out from the Instance's figures now; nothing is
    /// recorded (feature 011, user story 2).
    Preview { key: LimitKey, value: Decimal },
    /// The Operator named a tier that does not exist for `role`: refused and recorded, nothing
    /// changes (feature 011, user story 5). `text` is what was named.
    UnknownTier {
        request_id: Uuid,
        role: AgentRole,
        text: String,
        origin: Origin,
    },
    /// Save the settings in force with the pending ones as a Configuration Profile, or, with
    /// `preview`, say what saving would do (feature 011, user story 6). File I/O happens in the
    /// desk task only.
    SaveProfile {
        request_id: Uuid,
        name: String,
        overwrite_confirmed: bool,
        preview: bool,
        origin: Origin,
        confirmation_text: String,
    },
}

/// What saving a profile would do, for the confirmation on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePreview {
    /// The name the file has: the existing profile's own spelling when one matches ignoring case.
    pub name: String,
    /// The fifteen values to be saved, by form key.
    pub values: std::collections::BTreeMap<String, String>,
    pub exists: bool,
    /// What the existing file holds, by file key; empty when it does not exist.
    pub old_values: std::collections::BTreeMap<String, String>,
    /// File keys the old file held that the new one does not.
    pub dropped_keys: Vec<String>,
}

/// What the desk answers a [`SettingsRequest::SaveProfile`] with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileReply {
    Preview(ProfilePreview),
    Saved {
        name: String,
        path: std::path::PathBuf,
        overwritten: bool,
        action_id: Uuid,
    },
    Refused {
        /// `invalid_name`, `confirmation_required`, `trail_unwritable`, `io_error`, `unavailable`.
        reason: &'static str,
        message: String,
    },
}

/// What a limit change would do, as the preview shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPreview {
    /// The limit in force when the preview was worked out.
    pub in_force: Decimal,
    pub direction: ChangeKind,
    /// Whether a change of this key is waiting for the next candle close.
    pub pending: bool,
    /// What the change costs and the warnings; always worked out, shown as a confirmation only
    /// for a loosening.
    pub consequence: crate::control::consequence::Consequence,
}

/// One settings action in the history shown on the settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub at: time::OffsetDateTime,
    /// The form key (`risk_per_trade`).
    pub setting: String,
    pub previous: String,
    pub new: String,
    /// `loosen`, `tighten`, `unchanged` or `refused`.
    pub kind: &'static str,
    /// `pending`, `done`, `no_change`, `cancelled_pending` or `refused`.
    pub outcome: &'static str,
    /// When it came into force, once promoted.
    pub in_force_from: Option<time::OffsetDateTime>,
    pub refusal: Option<String>,
}

/// What the settings page shows: the settings with their sources and pending values, and the
/// history of the actions on them (newest first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsView {
    pub snapshot: crate::config::settings::SettingsSnapshot,
    pub history: Vec<HistoryRow>,
}

/// An Operator's wish for one setting, as the desk is asked for it (feature 011).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    /// One-time id of the form; a repeat gets the answer already given and records nothing.
    pub request_id: Uuid,
    pub key: SettingKey,
    pub value: SettingValue,
    pub origin: Origin,
    /// The Operator confirmed a loosening with a valid, unspent token the routes checked.
    pub confirmed: bool,
    /// What the Operator was shown and confirmed; empty when nothing needed confirming.
    pub confirmation_text: String,
    /// The limit in force when the confirmation was shown; a loosening confirmed against any
    /// other value is stale and refused.
    pub confirmed_against: Option<Decimal>,
    /// The figures the confirmation text was worked out from, recorded with the action.
    pub figures_used: Vec<(String, String)>,
}

/// Why a settings change was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsRefusal {
    /// A loosening arrived without a confirmation: not recorded.
    ConfirmationRequired,
    /// The value is beyond a bound; `bound` is the edge it crossed, in display notation.
    OutOfBounds { bound: String },
    /// The value contradicts another fact of the Instance (approval expiry vs the interval).
    Inconsistent,
    /// The limit changed after the confirmation was shown: recorded, nothing was changed.
    Stale,
    /// The trail could not be written after every attempt: nothing was changed.
    TrailUnwritable { attempts: u32 },
    /// The key is not one the page changes in this version.
    Unsupported,
    /// The tier named is not one of the available tiers.
    UnknownTier { role: AgentRole },
}

impl SettingsRefusal {
    /// The `reason` of the HTTP answer.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::ConfirmationRequired => "confirmation_required",
            Self::OutOfBounds { .. } => "out_of_bounds",
            Self::Inconsistent => "inconsistent",
            Self::Stale => "stale",
            Self::TrailUnwritable { .. } => "trail_unwritable",
            Self::Unsupported => "unsupported",
            Self::UnknownTier { .. } => "unknown_tier",
        }
    }
}

/// How an applied change moved the value relative to the one in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeDirection {
    Loosen,
    Tighten,
    /// Strategy and tier changes have no direction (FR-021).
    Neutral,
}

impl ChangeDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loosen => "loosen",
            Self::Tighten => "tighten",
            Self::Neutral => "change",
        }
    }
}

/// What the desk answers a [`SettingChange`] with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsOutcome {
    /// Recorded; takes effect at the candle close `promote_at`.
    Pending {
        action_id: Uuid,
        direction: ChangeDirection,
        promote_at: time::OffsetDateTime,
    },
    NoChange,
    CancelledPending,
    Refused {
        refusal: SettingsRefusal,
        /// The three-part message (what happened / what the system did / what to do).
        message: String,
        /// Whether the refusal is on the trail.
        recorded: bool,
        /// The value in force now, in display notation.
        in_force: String,
    },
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
            }
            | ControlAction::ResumeAiSpend {
                acknowledged: false,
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
    /// A settings change waiting for the next candle close (feature 011).
    Pending,
    /// A pending settings change was dropped by changing back to the value in force.
    CancelledPending,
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
