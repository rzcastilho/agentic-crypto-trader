//! Health panel (feature 013): the deterministic per-Instance health items.
//!
//! [`assess`] is a pure function of [`HealthInputs`] and the time: the same inputs give the same
//! report (FR-030). Nothing here reads a handle to orders, stops, halts or approvals, and a
//! reading never causes a trading action (FR-004, FR-005).

pub mod assess;
pub mod collect;
pub mod window;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub use self::assess::{
    AiInput, ExchangeInput, FreshnessInput, HealthInputs, NotificationInput, ReconciliationInput,
    assess,
};
use crate::clock::format_rfc3339;

/// The seven things the panel shows, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthItem {
    Exchange,
    DataFreshness,
    Reconciliation,
    AiProvider,
    Notification,
    ClockOffset,
    RequestLimit,
}

impl HealthItem {
    pub const ALL: [HealthItem; 7] = [
        Self::Exchange,
        Self::DataFreshness,
        Self::Reconciliation,
        Self::AiProvider,
        Self::Notification,
        Self::ClockOffset,
        Self::RequestLimit,
    ];

    /// The stored and JSON name.
    pub fn key(self) -> &'static str {
        match self {
            Self::Exchange => "exchange",
            Self::DataFreshness => "data_freshness",
            Self::Reconciliation => "reconciliation",
            Self::AiProvider => "ai_provider",
            Self::Notification => "notification",
            Self::ClockOffset => "clock_offset",
            Self::RequestLimit => "request_limit",
        }
    }

    /// The name the Operator reads.
    pub fn label(self) -> &'static str {
        match self {
            Self::Exchange => "Exchange connectivity",
            Self::DataFreshness => "Data freshness",
            Self::Reconciliation => "Reconciliation",
            Self::AiProvider => "AI provider",
            Self::Notification => "Notifications",
            Self::ClockOffset => "Clock offset",
            Self::RequestLimit => "Request limit",
        }
    }
}

/// How one item is doing. Always shown with its symbol and text, never colour alone (NFR-7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Failed,
    NotApplicable,
    Unknown,
}

impl HealthStatus {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Healthy => "✓",
            Self::Degraded => "⚠",
            Self::Failed => "✗",
            Self::NotApplicable => "–",
            Self::Unknown => "?",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Degraded => "Degraded",
            Self::Failed => "Failed",
            Self::NotApplicable => "Not applicable",
            Self::Unknown => "Unknown",
        }
    }

    pub fn is_unhealthy(self) -> bool {
        matches!(self, Self::Degraded | Self::Failed | Self::Unknown)
    }
}

/// What is happening, what the system is doing about it, what the Operator should do (FR-033).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guidance {
    pub happening: String,
    pub system_doing: String,
    pub operator_should: String,
}

impl From<&Guidance> for crate::alerts::OperatorError {
    fn from(g: &Guidance) -> Self {
        Self::new(&g.happening, &g.system_doing, &g.operator_should)
    }
}

impl Guidance {
    pub fn new(happening: &str, system_doing: &str, operator_should: &str) -> Self {
        Self {
            happening: happening.to_owned(),
            system_doing: system_doing.to_owned(),
            operator_should: operator_should.to_owned(),
        }
    }
}

/// One measured item (data-model.md §12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReading {
    pub item: HealthItem,
    pub status: HealthStatus,
    pub figure: String,
    /// When the underlying measurement was made; `None` when it never was.
    pub measured_at: Option<OffsetDateTime>,
    pub guidance: Option<Guidance>,
}

impl HealthReading {
    /// The JSON form of `status --json` and `GET /api/health`.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "item": self.item.key(),
            "label": self.item.label(),
            "status": self.status,
            "symbol": self.status.symbol(),
            "status_text": self.status.text(),
            "figure": self.figure,
            "measured_at": self.measured_at.map(format_rfc3339),
            "guidance": self.guidance,
        })
    }
}

/// All seven readings at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    pub computed_at: OffsetDateTime,
    pub items: Vec<HealthReading>,
    /// The exchange failure share (whole percent) behind the exchange reading, for the alert text.
    #[serde(default)]
    pub exchange_fail_share_percent: Option<u32>,
}

impl HealthReport {
    /// The reading of `item`. Every report carries all seven.
    pub fn item(&self, item: HealthItem) -> &HealthReading {
        self.items
            .iter()
            .find(|r| r.item == item)
            .expect("a report holds every item")
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "computed_at": format_rfc3339(self.computed_at),
            "items": self.items.iter().map(HealthReading::to_json).collect::<Vec<_>>(),
        })
    }

    /// How many items are degraded, failed or unknown.
    pub fn unhealthy_count(&self) -> usize {
        self.items
            .iter()
            .filter(|r| r.status.is_unhealthy())
            .count()
    }
}

/// What the sender measures for the account-wide items and publishes as `health_measured`
/// (at most once a minute), so every Instance shows the same figures (research R16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMeasure {
    pub at: OffsetDateTime,
    /// Exchange time minus the machine's, in milliseconds; `None` when it could not be read.
    pub clock_offset_ms: Option<i64>,
    /// The exchange request budget used in the current window, and its limit.
    pub request_used: Option<u32>,
    pub request_limit: Option<u32>,
}

impl AccountMeasure {
    /// The clock is further from the exchange's than the fixed tolerance.
    pub fn clock_beyond_tolerance(&self) -> Option<u64> {
        let tolerance = crate::alerts::thresholds::CLOCK_TOLERANCE.as_millis() as u64;
        self.clock_offset_ms
            .map(i64::unsigned_abs)
            .filter(|ms| *ms > tolerance)
    }

    /// The request budget share in whole percent, when both figures are known.
    pub fn request_share_percent(&self) -> Option<u32> {
        let (used, limit) = (self.request_used?, self.request_limit.filter(|l| *l > 0)?);
        Some(u32::try_from(u64::from(used) * 100 / u64::from(limit)).unwrap_or(u32::MAX))
    }

    /// At or above the 80 % line (exact, no rounding).
    pub fn request_limit_high(&self) -> bool {
        match (self.request_used, self.request_limit) {
            (Some(used), Some(limit)) if limit > 0 => {
                u64::from(used) * 100
                    >= u64::from(limit) * u64::from(crate::alerts::thresholds::LIMIT_SHARE_PERCENT)
            }
            _ => false,
        }
    }
}
