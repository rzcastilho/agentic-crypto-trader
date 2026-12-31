//! Typed alert descriptions (FR-003): one variant per alert type, no free-text variant, and every
//! text field escaped on output so external text (pair names, rule names) can never carry markup.

use serde::{Deserialize, Serialize};

use super::{AlertType, OperatorError, Severity};

/// Which phase of the daily spend cap an alert describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendPhase {
    Near,
    Reached,
}

/// The structured facts behind one alert's description. Stored in the account log; rendered by
/// [`describe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DescriptionFields {
    ApprovalPending {
        pair: String,
    },
    UnprotectedPosition {
        pair: String,
    },
    UnreconciledState,
    KillNotConfirmed,
    EntryHaltedInsufficientBalance {
        pair: String,
    },
    PairSuspendedWithPosition {
        pair: String,
    },
    AlertStoreUnwritable,
    Halt {
        rule: String,
    },
    #[serde(rename = "limit_above_80")]
    LimitAbove80 {
        limit: String,
        share_percent: u32,
    },
    StaleData {
        kinds: Vec<String>,
        minutes: u32,
    },
    ExchangeDegraded {
        fail_share_percent: u32,
    },
    ClockOffset {
        offset_ms: u64,
    },
    SpendCap {
        phase: SpendPhase,
    },
    #[serde(rename = "spend_30_day_warning")]
    Spend30DayWarning,
    AgentLimitChangeAttempt {
        limit: String,
    },
    ChannelFailure {
        minutes: u32,
    },
    ContentGuardBlocked {
        field_class: String,
    },
    Entry {
        pair: String,
    },
    Exit {
        pair: String,
    },
    BacktestFinished,
    DailySummary {
        date: String,
    },
    /// The recovery summary's facts (feature 014); the summary record holds the rest.
    InstanceRecovered {
        pair: String,
        /// Whole seconds the Instance was offline.
        offline_seconds: u64,
    },
    /// A sibling Instance found stopped without a normal stop (feature 014, FR-020).
    InstanceStoppedUnexpectedly {
        pair: String,
        /// The failed Instance's id.
        instance: String,
        /// The last time the Instance is known to have been alive, RFC 3339 UTC.
        offline_since: String,
    },
}

impl DescriptionFields {
    /// The alert type these fields describe.
    pub fn alert_type(&self) -> AlertType {
        match self {
            Self::ApprovalPending { .. } => AlertType::ApprovalPending,
            Self::UnprotectedPosition { .. } => AlertType::UnprotectedPosition,
            Self::UnreconciledState => AlertType::UnreconciledState,
            Self::KillNotConfirmed => AlertType::KillNotConfirmed,
            Self::EntryHaltedInsufficientBalance { .. } => {
                AlertType::EntryHaltedInsufficientBalance
            }
            Self::PairSuspendedWithPosition { .. } => AlertType::PairSuspendedWithPosition,
            Self::AlertStoreUnwritable => AlertType::AlertStoreUnwritable,
            Self::Halt { .. } => AlertType::Halt,
            Self::LimitAbove80 { .. } => AlertType::LimitAbove80,
            Self::StaleData { .. } => AlertType::StaleData,
            Self::ExchangeDegraded { .. } => AlertType::ExchangeDegraded,
            Self::ClockOffset { .. } => AlertType::ClockOffset,
            Self::SpendCap { .. } => AlertType::SpendCap,
            Self::Spend30DayWarning => AlertType::Spend30DayWarning,
            Self::AgentLimitChangeAttempt { .. } => AlertType::AgentLimitChangeAttempt,
            Self::ChannelFailure { .. } => AlertType::ChannelFailure,
            Self::ContentGuardBlocked { .. } => AlertType::ContentGuardBlocked,
            Self::Entry { .. } => AlertType::Entry,
            Self::Exit { .. } => AlertType::Exit,
            Self::BacktestFinished => AlertType::BacktestFinished,
            Self::DailySummary { .. } => AlertType::DailySummary,
            Self::InstanceRecovered { .. } => AlertType::InstanceRecovered,
            Self::InstanceStoppedUnexpectedly { .. } => AlertType::InstanceStoppedUnexpectedly,
        }
    }
}

/// Make `text` safe to show: control characters become spaces and markup characters are escaped.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Render the Operator-facing description. Every interpolated value is escaped.
pub fn describe(fields: &DescriptionFields) -> String {
    use DescriptionFields as D;
    match fields {
        D::ApprovalPending { pair } => {
            format!(
                "A proposed {} entry is waiting for your approval.",
                escape(pair)
            )
        }
        D::UnprotectedPosition { pair } => {
            format!(
                "The {} position has no full stop resting on the exchange.",
                escape(pair)
            )
        }
        D::UnreconciledState => {
            "The local record and the exchange disagree and could not be reconciled.".to_owned()
        }
        D::KillNotConfirmed => {
            "The kill was requested but its confirmation is not recorded.".to_owned()
        }
        D::EntryHaltedInsufficientBalance { pair } => format!(
            "New {} entries are halted: the balance is below the minimum order.",
            escape(pair)
        ),
        D::PairSuspendedWithPosition { pair } => {
            format!(
                "Trading of {} is suspended while a position is open.",
                escape(pair)
            )
        }
        D::AlertStoreUnwritable => {
            "The alert store cannot be written; alerts are kept in memory only.".to_owned()
        }
        D::Halt { rule } => format!("Trading is halted by the {} rule.", escape(rule)),
        D::LimitAbove80 {
            limit,
            share_percent,
        } => format!(
            "The {} limit is {share_percent} % used (80 % or more).",
            escape(limit)
        ),
        D::StaleData { kinds, minutes } => format!(
            "No fresh {} data for {minutes} minutes.",
            kinds
                .iter()
                .map(|k| escape(k))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        D::ExchangeDegraded { fail_share_percent } => format!(
            "The exchange is degraded: {fail_share_percent} % of recent requests failed or were slow."
        ),
        D::ClockOffset { offset_ms } => {
            format!("The local clock differs from the exchange clock by {offset_ms} ms.")
        }
        D::SpendCap {
            phase: SpendPhase::Near,
        } => "AI spend is near the daily cap.".to_owned(),
        D::SpendCap {
            phase: SpendPhase::Reached,
        } => "AI spend reached the daily cap; AI cycles are skipped until the daily reset."
            .to_owned(),
        D::Spend30DayWarning => {
            "AI spend over the last 30 days passed its warning level.".to_owned()
        }
        D::AgentLimitChangeAttempt { limit } => {
            format!(
                "The agent tried to change the {} limit; it was ignored.",
                escape(limit)
            )
        }
        D::ChannelFailure { minutes } => {
            format!("The notification channel has been unreachable for {minutes} minutes.")
        }
        D::ContentGuardBlocked { field_class } => format!(
            "A notification was withheld because it contained a {} value.",
            escape(field_class)
        ),
        D::Entry { pair } => format!("Entered a {} position.", escape(pair)),
        D::Exit { pair } => format!("Exited the {} position.", escape(pair)),
        D::BacktestFinished => "A backtest finished.".to_owned(),
        D::DailySummary { date } => format!("Daily summary for {}.", escape(date)),
        D::InstanceRecovered {
            pair,
            offline_seconds,
        } => format!(
            "The {} Instance recovered after being offline for {offline_seconds} seconds.",
            escape(pair)
        ),
        D::InstanceStoppedUnexpectedly {
            pair,
            instance,
            offline_since,
        } => format!(
            "The {} Instance {} stopped without being asked to and is not running; it was last alive at {}.",
            escape(pair),
            escape(instance),
            escape(offline_since)
        ),
    }
}

/// What the Operator should do about an alert of this type (FR-033).
fn what_to_do(alert_type: AlertType) -> &'static str {
    match alert_type {
        AlertType::ApprovalPending => "Open the approval request and approve or reject it.",
        AlertType::UnprotectedPosition => {
            "Open the position and place the stop, or close the position."
        }
        AlertType::UnreconciledState => {
            "Open the record, compare it with the exchange and run the reconciliation again."
        }
        AlertType::KillNotConfirmed => {
            "Open the record and check on the exchange that the position is closed."
        }
        AlertType::EntryHaltedInsufficientBalance => {
            "Add funds to the account or lift the halt from the risk panel."
        }
        AlertType::PairSuspendedWithPosition => {
            "Open the Instance page and decide whether to close the position."
        }
        AlertType::AlertStoreUnwritable => {
            "Check that the account log file exists, that you own it and that the disk is not full."
        }
        AlertType::Halt => "Open the risk panel, read the rule and resume when you are ready.",
        AlertType::LimitAbove80 => {
            "Open the risk panel and watch the limit; no action is needed yet."
        }
        AlertType::StaleData => "Open the health panel and check the data source and the network.",
        AlertType::ExchangeDegraded => {
            "Open the health panel and check the exchange status page; no action is needed if it recovers."
        }
        AlertType::ClockOffset => "Synchronise the local clock with a time server.",
        AlertType::SpendCap | AlertType::Spend30DayWarning => {
            "Open the costs page and raise the cap or wait for the daily reset."
        }
        AlertType::AgentLimitChangeAttempt => {
            "Open the record; no action is needed, limits are changed only by you."
        }
        AlertType::ChannelFailure => {
            "Check the notification destination and the network, then send a test notification."
        }
        AlertType::ContentGuardBlocked => {
            "Open the notification status; no action is needed unless it repeats."
        }
        AlertType::InstanceStoppedUnexpectedly => {
            "Open the Instance page, read why it stopped and start it again; it resumes where it left off."
        }
        AlertType::Entry
        | AlertType::Exit
        | AlertType::BacktestFinished
        | AlertType::DailySummary
        | AlertType::InstanceRecovered => "No action is needed.",
    }
}

/// The alert as an error text: what happened, what the system did, what to do (FR-033). `None`
/// for the types that report ordinary events (entry, exit, backtest finished, daily summary).
pub fn error_parts(fields: &DescriptionFields) -> Option<OperatorError> {
    let alert_type = fields.alert_type();
    let system_did = match alert_type.severity() {
        Severity::Info => return None,
        Severity::Warning => {
            "The system raised this alert in the alert centre and sends it when it reaches your minimum severity; it resolves itself when the condition ends."
        }
        Severity::ActionRequired => {
            "The system raised this alert in the alert centre, sends it and reminds you every 15 minutes until you acknowledge it or the condition ends."
        }
    };
    Some(OperatorError::new(
        describe(fields),
        system_did,
        what_to_do(alert_type),
    ))
}
