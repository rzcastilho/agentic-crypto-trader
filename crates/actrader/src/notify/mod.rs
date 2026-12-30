//! Outbound notifications (feature 013): one channel behind a trait, a pure scheduler over the
//! account fold, a content guard and the single sender process.
//!
//! Nothing here reads from the channel and nothing on the decision path depends on this module
//! (FR-004, FR-017).

pub mod channel;
pub mod compose;
pub mod destination;
pub mod guard;
pub mod queue;
pub mod sender;
pub mod summary;
pub mod test_send;
pub mod webhook;

use std::time::Duration;

use time::OffsetDateTime;

use crate::alerts::fold::{AccountState, Alert, NotificationKind, NotificationState};
use crate::alerts::{Severity, thresholds};

pub use crate::alerts::fold::NotificationSettings;

/// Delay before attempt 2, 3, 4, 5, and every later one (FR-018).
pub const BACKOFF: [Duration; 5] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(10 * 60),
];

/// How often a process that does not hold the sender lock tries to take it (plan assumption 5).
pub const SENDER_RETRY: Duration = Duration::from_secs(15);

/// How often the sender looks at the account log.
pub const SENDER_TICK: Duration = Duration::from_secs(2);

/// One attempt's deadline (contracts/notification-channel.md "Wire").
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

/// The sender's per-minute allowance and queue bound (FR-023).
pub const RATE_PER_MINUTE: u32 = thresholds::RATE_PER_MINUTE;
pub const QUEUE_CAP: usize = thresholds::QUEUE_CAP;

/// The setting key of the minimum severity (the route name and the Operator Action key).
pub const MIN_SEVERITY_KEY: &str = "notify.min_severity";

/// The setting key of the daily summary hour (the route name and the Operator Action key).
pub const SUMMARY_HOUR_KEY: &str = "notify.summary_hour";

/// Parse the minimum-severity setting as the Operator writes it.
pub fn parse_min_severity(text: &str) -> Option<Severity> {
    match text {
        "info" => Some(Severity::Info),
        "warning" => Some(Severity::Warning),
        "action_required" => Some(Severity::ActionRequired),
        _ => None,
    }
}

/// Where an alert's notification stands (data-model.md §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryStatus {
    /// Below the minimum severity, or no channel.
    NotApplicable,
    Pending {
        attempts: u32,
        next_at: Option<OffsetDateTime>,
    },
    Delivered {
        at: OffsetDateTime,
    },
    NotDelivered {
        reason: String,
    },
    Withdrawn,
    Blocked,
}

impl DeliveryStatus {
    /// Plain text for the alert centre.
    pub fn text(&self) -> String {
        match self {
            Self::NotApplicable => {
                "not sent (below the minimum severity, or no channel)".to_owned()
            }
            Self::Pending { attempts, .. } => format!("waiting to be sent ({attempts} attempts)"),
            Self::Delivered { .. } => "delivered".to_owned(),
            Self::NotDelivered { reason } => format!("not delivered: {reason}"),
            Self::Withdrawn => "withdrawn before it was sent".to_owned(),
            Self::Blocked => "blocked by the content guard".to_owned(),
        }
    }
}

/// The delivery status of `alert`'s own notification (kind `Alert`), derived from the fold.
pub fn delivery_status(state: &AccountState, alert: &Alert) -> DeliveryStatus {
    let own = state
        .notifications
        .values()
        .find(|n| n.alert_id == Some(alert.alert_id) && n.kind == NotificationKind::Alert);
    let Some(n) = own else {
        return DeliveryStatus::NotApplicable;
    };
    match &n.state {
        NotificationState::Queued | NotificationState::InFlight => DeliveryStatus::Pending {
            attempts: n.attempts.len() as u32,
            next_at: n.next_attempt_at,
        },
        NotificationState::Delivered { at } => DeliveryStatus::Delivered { at: *at },
        NotificationState::NotDelivered { reason } => DeliveryStatus::NotDelivered {
            reason: reason.clone(),
        },
        NotificationState::Withdrawn { .. } | NotificationState::Dropped => {
            DeliveryStatus::Withdrawn
        }
        NotificationState::Blocked => DeliveryStatus::Blocked,
    }
}
