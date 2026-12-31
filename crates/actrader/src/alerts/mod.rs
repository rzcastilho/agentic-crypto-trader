//! Account-wide alerts (feature 013): the closed alert-type table, the account store and its fold.
//!
//! Derived by deterministic code only; nothing here is read by `policy`, `approval`, `execution`
//! or `gateway` (FR-004, FR-005).

pub mod describe;
pub mod episode;
pub mod evaluator;
pub mod fold;
pub mod sources;
pub mod store;

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ValueError;
use crate::ids::{IdGenerator, InstanceId};

/// How loud an alert is (data-model.md §1). Ordered `Info < Warning < ActionRequired`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    ActionRequired,
}

impl Severity {
    /// The symbol that accompanies the text; severity is never shown by colour alone.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Info => "ⓘ",
            Self::Warning => "⚠",
            Self::ActionRequired => "‼",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Warning => "Warning",
            Self::ActionRequired => "Action required",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.symbol(), self.text())
    }
}

/// Which kind of scope a type may be raised in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Instance,
    Account,
    /// `limit_above_80`: the daily loss and drawdown shares belong to an Instance, the exchange
    /// request limit to the account.
    InstanceOrAccount,
}

/// Where an alert lives: one Instance, or the whole account.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Instance(InstanceId),
    Account,
}

/// The closed list of alert types (data-model.md §2). Severity is fixed by the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertType {
    ApprovalPending,
    UnprotectedPosition,
    UnreconciledState,
    KillNotConfirmed,
    EntryHaltedInsufficientBalance,
    PairSuspendedWithPosition,
    AlertStoreUnwritable,
    Halt,
    #[serde(rename = "limit_above_80")]
    LimitAbove80,
    StaleData,
    ExchangeDegraded,
    ClockOffset,
    SpendCap,
    #[serde(rename = "spend_30_day_warning")]
    Spend30DayWarning,
    AgentLimitChangeAttempt,
    ChannelFailure,
    ContentGuardBlocked,
    Entry,
    Exit,
    BacktestFinished,
    DailySummary,
    /// An Instance came back after an offline period (feature 014): a point event from its
    /// recovery summary.
    InstanceRecovered,
    /// An Instance stopped without a normal stop (feature 014), found by a sibling or at the
    /// next start.
    InstanceStoppedUnexpectedly,
}

impl AlertType {
    /// Every type, in table order.
    pub const ALL: [AlertType; 23] = [
        Self::ApprovalPending,
        Self::UnprotectedPosition,
        Self::UnreconciledState,
        Self::KillNotConfirmed,
        Self::EntryHaltedInsufficientBalance,
        Self::PairSuspendedWithPosition,
        Self::AlertStoreUnwritable,
        Self::Halt,
        Self::LimitAbove80,
        Self::StaleData,
        Self::ExchangeDegraded,
        Self::ClockOffset,
        Self::SpendCap,
        Self::Spend30DayWarning,
        Self::AgentLimitChangeAttempt,
        Self::ChannelFailure,
        Self::ContentGuardBlocked,
        Self::Entry,
        Self::Exit,
        Self::BacktestFinished,
        Self::DailySummary,
        Self::InstanceRecovered,
        Self::InstanceStoppedUnexpectedly,
    ];

    /// The stored name (`alert_type` in the account log).
    pub fn name(self) -> &'static str {
        match self {
            Self::ApprovalPending => "approval_pending",
            Self::UnprotectedPosition => "unprotected_position",
            Self::UnreconciledState => "unreconciled_state",
            Self::KillNotConfirmed => "kill_not_confirmed",
            Self::EntryHaltedInsufficientBalance => "entry_halted_insufficient_balance",
            Self::PairSuspendedWithPosition => "pair_suspended_with_position",
            Self::AlertStoreUnwritable => "alert_store_unwritable",
            Self::Halt => "halt",
            Self::LimitAbove80 => "limit_above_80",
            Self::StaleData => "stale_data",
            Self::ExchangeDegraded => "exchange_degraded",
            Self::ClockOffset => "clock_offset",
            Self::SpendCap => "spend_cap",
            Self::Spend30DayWarning => "spend_30_day_warning",
            Self::AgentLimitChangeAttempt => "agent_limit_change_attempt",
            Self::ChannelFailure => "channel_failure",
            Self::ContentGuardBlocked => "content_guard_blocked",
            Self::Entry => "entry",
            Self::Exit => "exit",
            Self::BacktestFinished => "backtest_finished",
            Self::DailySummary => "daily_summary",
            Self::InstanceRecovered => "instance_recovered",
            Self::InstanceStoppedUnexpectedly => "instance_stopped_unexpectedly",
        }
    }

    pub fn severity(self) -> Severity {
        match self {
            Self::ApprovalPending
            | Self::UnprotectedPosition
            | Self::UnreconciledState
            | Self::KillNotConfirmed
            | Self::EntryHaltedInsufficientBalance
            | Self::PairSuspendedWithPosition
            | Self::AlertStoreUnwritable => Severity::ActionRequired,
            Self::Halt
            | Self::LimitAbove80
            | Self::StaleData
            | Self::ExchangeDegraded
            | Self::ClockOffset
            | Self::SpendCap
            | Self::Spend30DayWarning
            | Self::AgentLimitChangeAttempt
            | Self::ChannelFailure
            | Self::ContentGuardBlocked
            | Self::InstanceStoppedUnexpectedly => Severity::Warning,
            Self::Entry
            | Self::Exit
            | Self::BacktestFinished
            | Self::DailySummary
            | Self::InstanceRecovered => Severity::Info,
        }
    }

    pub fn scope_kind(self) -> ScopeKind {
        match self {
            Self::AlertStoreUnwritable
            | Self::ClockOffset
            | Self::ChannelFailure
            | Self::ContentGuardBlocked
            | Self::DailySummary
            | Self::InstanceStoppedUnexpectedly => ScopeKind::Account,
            Self::LimitAbove80 => ScopeKind::InstanceOrAccount,
            _ => ScopeKind::Instance,
        }
    }

    /// What the subject of the condition key names.
    pub fn subject_kind(self) -> &'static str {
        match self {
            Self::ApprovalPending => "approval request id",
            Self::UnprotectedPosition => "position id",
            Self::UnreconciledState => "reconciliation run",
            Self::KillNotConfirmed => "kill request id",
            Self::EntryHaltedInsufficientBalance => "halt id",
            Self::PairSuspendedWithPosition => "pair",
            Self::AlertStoreUnwritable => "store",
            Self::Halt => "halt rule",
            Self::LimitAbove80 => "limit",
            Self::StaleData => "data kind set",
            Self::ExchangeDegraded => "exchange",
            Self::ClockOffset => "exchange account",
            Self::SpendCap => "daily_cap",
            Self::Spend30DayWarning => "30-day",
            Self::AgentLimitChangeAttempt => "attempt record id",
            Self::ChannelFailure => "channel",
            Self::ContentGuardBlocked => "notification id",
            Self::Entry | Self::Exit => "trade id",
            Self::BacktestFinished => "backtest id",
            Self::DailySummary => "UTC date",
            Self::InstanceRecovered => "recovery summary id",
            Self::InstanceStoppedUnexpectedly => "failed Instance id",
        }
    }

    /// When the condition clears (data-model.md §2 "Clears when").
    pub fn clear_rule(self) -> &'static str {
        match self {
            Self::ApprovalPending => "decided, expired or cancelled",
            Self::UnprotectedPosition => "stop rests the full quantity or the position is closed",
            Self::UnreconciledState => "reconciliation matches",
            Self::KillNotConfirmed => "confirmation (including dust) is recorded",
            Self::EntryHaltedInsufficientBalance => "halt lifted",
            Self::PairSuspendedWithPosition => "suspension ends or the position closes",
            Self::AlertStoreUnwritable => "the next append succeeds",
            Self::Halt => "halt lifted",
            Self::LimitAbove80 => "share below 80 %",
            Self::StaleData => "fresh data received or the Instance stopped",
            Self::ExchangeDegraded => "thresholds no longer exceeded or the Instance stopped",
            Self::ClockOffset => "offset within 1 s or no Instance running",
            Self::SpendCap => "daily reset or spend below 80 %",
            Self::Spend30DayWarning => "the 30-day warning ends",
            Self::ChannelFailure => "a send succeeds",
            Self::InstanceStoppedUnexpectedly => "that Instance is running again or superseded",
            Self::AgentLimitChangeAttempt
            | Self::ContentGuardBlocked
            | Self::Entry
            | Self::Exit
            | Self::BacktestFinished
            | Self::DailySummary
            | Self::InstanceRecovered => "point event, resolves immediately",
        }
    }

    /// Where the alert's link points (data-model.md §2 "Link target").
    pub fn link_target(self) -> &'static str {
        match self {
            Self::ApprovalPending => "/approval/<id>",
            Self::UnprotectedPosition => "position view",
            Self::UnreconciledState
            | Self::KillNotConfirmed
            | Self::AgentLimitChangeAttempt
            | Self::Entry
            | Self::Exit
            | Self::BacktestFinished
            | Self::InstanceRecovered => "record",
            Self::EntryHaltedInsufficientBalance | Self::Halt => "risk panel",
            Self::LimitAbove80 => "risk panel / health item",
            Self::PairSuspendedWithPosition | Self::InstanceStoppedUnexpectedly => "instance page",
            Self::AlertStoreUnwritable | Self::DailySummary => "alert centre",
            Self::StaleData | Self::ExchangeDegraded | Self::ClockOffset => "health item",
            Self::SpendCap | Self::Spend30DayWarning => "/costs",
            Self::ChannelFailure | Self::ContentGuardBlocked => "notification status",
        }
    }

    /// Point events are raised once per source record and are born resolved (no recovery notice).
    pub fn is_point_event(self) -> bool {
        matches!(
            self,
            Self::AgentLimitChangeAttempt
                | Self::ContentGuardBlocked
                | Self::Entry
                | Self::Exit
                | Self::BacktestFinished
                | Self::DailySummary
                | Self::InstanceRecovered
        )
    }
}

impl fmt::Display for AlertType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Fixed thresholds of the feature (spec, data-model.md §12). Not configurable.
pub mod thresholds {
    use std::time::Duration;

    /// Continuous staleness before `stale_data` is raised.
    pub const STALE_AFTER: Duration = Duration::from_secs(10 * 60);
    /// Channel unreachable this long before `channel_failure` is raised.
    pub const CHANNEL_FAILURE_AFTER: Duration = Duration::from_secs(15 * 60);
    /// Reminder period for an unacknowledged Action-required alert.
    pub const REMINDER_EVERY: Duration = Duration::from_secs(15 * 60);
    /// A limit share at or above this raises `limit_above_80`.
    pub const LIMIT_SHARE_PERCENT: u32 = 80;
    /// Exchange / AI failure share that counts as degraded.
    pub const FAILURE_SHARE_PERCENT: u32 = 20;
    /// Exchange median latency that counts as degraded.
    pub const EXCHANGE_MEDIAN_LATENCY: Duration = Duration::from_secs(5);
    /// AI provider median latency that counts as degraded.
    pub const AI_MEDIAN_LATENCY: Duration = Duration::from_secs(60);
    /// Clock offset tolerance.
    pub const CLOCK_TOLERANCE: Duration = Duration::from_secs(1);
    /// Largest queue of notifications.
    pub const QUEUE_CAP: usize = 500;
    /// Longest message body, in characters.
    pub const MESSAGE_MAX_CHARS: usize = 2_000;
    /// Notifications sent per minute before they are combined.
    pub const RATE_PER_MINUTE: u32 = 10;
    /// A notification still undelivered after this long is `NotDelivered`.
    pub const GIVE_UP_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
}

/// An error shown to the Operator by this feature (FR-033, NFR-7.4): what happened, what the
/// system did about it and what the Operator should do. One type for the alert centre, the health
/// panel, the channel result and a failed action, so no text can leave a part out.
///
/// The texts name no credential, destination address or balance: they are built from fixed words
/// and from values that are not secret (paths, counts, alert types).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorError {
    pub what_happened: String,
    pub what_system_did: String,
    pub what_to_do: String,
}

impl OperatorError {
    pub fn new(
        what_happened: impl Into<String>,
        what_system_did: impl Into<String>,
        what_to_do: impl Into<String>,
    ) -> Self {
        Self {
            what_happened: what_happened.into(),
            what_system_did: what_system_did.into(),
            what_to_do: what_to_do.into(),
        }
    }

    /// Every part says something.
    pub fn is_complete(&self) -> bool {
        [&self.what_happened, &self.what_system_did, &self.what_to_do]
            .iter()
            .all(|part| !part.trim().is_empty())
    }

    /// The error as one block of text, the three parts in order.
    pub fn text(&self) -> String {
        format!(
            "{} {} {}",
            self.what_happened, self.what_system_did, self.what_to_do
        )
    }

    /// `{error, what_happened, what_system_did, what_to_do}` (the body of a failed API call).
    pub fn json(&self, code: &str) -> serde_json::Value {
        serde_json::json!({
            "error": code,
            "what_happened": self.what_happened,
            "what_system_did": self.what_system_did,
            "what_to_do": self.what_to_do,
        })
    }
}

impl From<&store::StoreError> for OperatorError {
    fn from(error: &store::StoreError) -> Self {
        Self::new(
            format!("The account alert log could not be used: {error}."),
            "Nothing was changed. Alerts raised meanwhile are kept in memory, shown as not yet stored, and written when the log can be written again.",
            "Check that the account log file exists, that you own it and that the disk is not full, then try again.",
        )
    }
}

/// Time the evaluator waits between ticks (plan: 5 s).
pub const EVALUATOR_TICK: Duration = Duration::from_secs(5);

fn bad_id(kind: &str, s: &str) -> ValueError {
    ValueError::new(
        format!("\"{s}\" is not an {kind} identifier"),
        "copy the identifier from the alert centre",
    )
}

macro_rules! uuid_newtype {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(Uuid);

        impl $name {
            /// The next id of `ids` (production: v7 from the clock; tests: a deterministic
            /// sequence). Never a bare `Uuid::now_v7`.
            pub fn generate(ids: &dyn IdGenerator) -> Self {
                Self(*ids.next_id().as_uuid())
            }

            pub fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.hyphenated())
            }
        }

        impl FromStr for $name {
            type Err = ValueError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let uuid = Uuid::try_parse(s).map_err(|_| bad_id($kind, s))?;
                let id = Self(uuid);
                if uuid.get_version_num() != 7 || id.to_string() != s {
                    return Err(bad_id($kind, s));
                }
                Ok(id)
            }
        }

        impl TryFrom<String> for $name {
            type Error = ValueError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.to_string()
            }
        }
    };
}

uuid_newtype!(
    /// One alert episode (data-model.md `Alert.alert_id`).
    AlertId,
    "alert"
);
uuid_newtype!(
    /// One queued notification (data-model.md `Notification.notification_id`).
    NotificationId,
    "notification"
);

/// The key that suppresses duplicates: at most one active alert per key, account-wide (FR-006).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConditionKey {
    pub alert_type: AlertType,
    pub scope: Scope,
    pub subject: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_names_match_the_stored_names() {
        for t in AlertType::ALL {
            assert_eq!(
                serde_json::to_string(&t).unwrap(),
                format!("\"{}\"", t.name())
            );
        }
    }
}
