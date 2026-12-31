//! Neutral exchange error model and adapter health (data-model.md `ExchangeError`,
//! `AdapterHealth`). No exchange symbol, URL, or numeric code appears in any message.

use std::fmt;

use thiserror::Error;
use time::OffsetDateTime;

/// Exactly one category per failure (FR-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCategory {
    RejectedByRule,
    InsufficientBalance,
    RateLimited,
    TemporarilyUnavailable,
    AuthenticationFailure,
    UnknownOutcome,
}

impl ErrorCategory {
    /// Every category, in declaration order.
    pub const ALL: [ErrorCategory; 6] = [
        Self::RejectedByRule,
        Self::InsufficientBalance,
        Self::RateLimited,
        Self::TemporarilyUnavailable,
        Self::AuthenticationFailure,
        Self::UnknownOutcome,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RejectedByRule => "rejected by rule",
            Self::InsufficientBalance => "insufficient balance",
            Self::RateLimited => "rate limited",
            Self::TemporarilyUnavailable => "temporarily unavailable",
            Self::AuthenticationFailure => "authentication failure",
            Self::UnknownOutcome => "unknown outcome",
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Optional refinement of a category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorReason {
    PairNotTrading,
    InvalidInterval,
    Unreachable,
    Malformed,
}

/// A failed exchange call, in neutral vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct ExchangeError {
    pub category: ErrorCategory,
    pub reason: Option<ErrorReason>,
    pub message: String,
}

impl ExchangeError {
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            reason: None,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn with_reason(mut self, reason: ErrorReason) -> Self {
        self.reason = Some(reason);
        self
    }

    /// A payload that broke a data rule; it is dropped and does not refresh freshness.
    pub fn malformed(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::TemporarilyUnavailable, message)
            .with_reason(ErrorReason::Malformed)
    }

    /// The exchange could not be reached at all.
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::TemporarilyUnavailable, message)
            .with_reason(ErrorReason::Unreachable)
    }

    /// The pair exists but the exchange reports it as not trading.
    pub fn pair_not_trading(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::RejectedByRule, message).with_reason(ErrorReason::PairNotTrading)
    }

    pub fn is_rate_limited(&self) -> bool {
        self.category == ErrorCategory::RateLimited
    }

    /// Whether this failure says the exchange could not serve the request (down, slow, limiting
    /// us), as opposed to an answer that refused it on its merits. Only the former counts against
    /// exchange health (feature 013).
    pub fn is_outage(&self) -> bool {
        matches!(
            self.category,
            ErrorCategory::RateLimited
                | ErrorCategory::TemporarilyUnavailable
                | ErrorCategory::UnknownOutcome
        )
    }
}

/// Adapter state for display and request pacing. The weight fields are a neutral "request budget".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterHealth {
    pub reachable: bool,
    /// `Some` while the adapter is deliberately pausing its own requests.
    pub rate_limited_until: Option<OffsetDateTime>,
    pub weight_used: u32,
    pub weight_limit: u32,
}

impl AdapterHealth {
    /// Reachable, nothing consumed, no pause.
    pub fn idle(weight_limit: u32) -> Self {
        Self {
            reachable: true,
            rate_limited_until: None,
            weight_used: 0,
            weight_limit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_exactly_six_distinct_categories() {
        let set: std::collections::BTreeSet<_> = ErrorCategory::ALL.into_iter().collect();
        assert_eq!(set.len(), 6);
    }

    #[test]
    fn display_is_the_message_only() {
        let e = ExchangeError::new(ErrorCategory::RateLimited, "too many requests");
        assert_eq!(e.to_string(), "too many requests");
        assert!(e.is_rate_limited());
    }

    #[test]
    fn helper_constructors_set_category_and_reason() {
        let m = ExchangeError::malformed("bad candle");
        assert_eq!(m.category, ErrorCategory::TemporarilyUnavailable);
        assert_eq!(m.reason, Some(ErrorReason::Malformed));
        let u = ExchangeError::unreachable("timed out");
        assert_eq!(u.category, ErrorCategory::TemporarilyUnavailable);
        assert_eq!(u.reason, Some(ErrorReason::Unreachable));
        let p = ExchangeError::pair_not_trading("halted");
        assert_eq!(p.category, ErrorCategory::RejectedByRule);
        assert_eq!(p.reason, Some(ErrorReason::PairNotTrading));
    }

    #[test]
    fn idle_health_is_reachable_and_unpaused() {
        let h = AdapterHealth::idle(1200);
        assert!(h.reachable);
        assert_eq!(h.rate_limited_until, None);
        assert_eq!((h.weight_used, h.weight_limit), (0, 1200));
    }
}
