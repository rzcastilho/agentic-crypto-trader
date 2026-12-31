//! Whether the model provider answered the latest request (feature 008,
//! contracts/ai-availability.md). State and transitions only: the gateway decides, and
//! `audit::ai_availability_file` stores. It never changes the lifecycle state.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::provider::ProviderError;
use crate::clock::format_rfc3339;

/// The version of the stored form.
pub const FORMAT: u32 = 1;
/// The most characters of an error that are kept.
const DETAIL_LIMIT: usize = 300;

/// Why AI is unavailable (§2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    LimitReached,
    NotAuthorised,
    Refused,
    TimedOut,
    Unreachable,
}

impl UnavailableReason {
    pub fn of(error: &ProviderError) -> Self {
        match error {
            ProviderError::Rejected { status: 429, .. } => Self::LimitReached,
            ProviderError::Rejected {
                status: 401 | 403, ..
            } => Self::NotAuthorised,
            ProviderError::Rejected { .. } => Self::Refused,
            // The words both adapters use for a request past its limit.
            ProviderError::Transport(why) if why == "the request timed out" => Self::TimedOut,
            ProviderError::Transport(_) => Self::Unreachable,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LimitReached => "limit_reached",
            Self::NotAuthorised => "not_authorised",
            Self::Refused => "refused",
            Self::TimedOut => "timed_out",
            Self::Unreachable => "unreachable",
        }
    }
}

/// `reason`, `detail` and `since` are all set when unavailable and all `None` when available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiAvailability {
    pub format: u32,
    /// The provider in use.
    pub provider: String,
    pub available: bool,
    pub reason: Option<UnavailableReason>,
    pub detail: Option<String>,
    /// When the first failed attempt since the last success ended.
    pub since: Option<String>,
}

/// A request failed: unavailable, `since` kept when it already was. `at` is when the first
/// failed attempt of this request ended.
pub(super) fn failed(
    state: &mut Option<AiAvailability>,
    provider: &str,
    error: &ProviderError,
    at: OffsetDateTime,
) -> bool {
    let since = state
        .as_ref()
        .and_then(|s| s.since.clone())
        .unwrap_or_else(|| format_rfc3339(at));
    let next = Some(AiAvailability {
        format: FORMAT,
        provider: provider.to_owned(),
        available: false,
        reason: Some(UnavailableReason::of(error)),
        detail: Some(error.to_string().chars().take(DETAIL_LIMIT).collect()),
        since: Some(since),
    });
    let changed = *state != next;
    *state = next;
    changed
}

/// A usable answer arrived. Nothing is recorded while there has been no failure.
pub(super) fn succeeded(state: &mut Option<AiAvailability>) -> bool {
    match state {
        Some(s) if !s.available => {
            s.available = true;
            (s.reason, s.detail, s.since) = (None, None, None);
            true
        }
        _ => false,
    }
}

/// Read-only view of the provider's recent request outcomes, for the health panel (feature 013).
/// The gateway records into it; nothing reads it back to decide anything (FR-004).
pub type RequestOutcomes = std::sync::Arc<crate::outcomes::OutcomeRecorder>;
