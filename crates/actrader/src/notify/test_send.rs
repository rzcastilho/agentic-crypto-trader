//! The Operator's "Send test notification" (FR-022, US3): up to three quick attempts, each with a
//! 4 s deadline and 1 s apart, the whole test within 15 s. It bypasses the queue and the minimum
//! severity but not the content guard, carries no Instance data, creates no alert and is never
//! retried in the background: the Operator presses again.

use std::time::Duration;

use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::time::Instant;

use super::channel::{ChannelStatus, ChannelView, OutboundMessage};
use super::compose::Composer;
use super::guard;
use crate::alerts::OperatorError;

/// How a test is paced (contracts/notification-channel.md "Wire", spec FR-022).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub attempts: u32,
    /// One attempt's deadline.
    pub attempt_timeout: Duration,
    /// Pause between a failed attempt and the next.
    pub gap: Duration,
    /// The whole test; an attempt that cannot finish inside it is not started.
    pub total: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            attempts: 3,
            attempt_timeout: Duration::from_secs(4),
            gap: Duration::from_secs(1),
            total: Duration::from_secs(15),
        }
    }
}

/// What the Operator is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestResult {
    /// The destination accepted the test message.
    Delivered,
    /// Every attempt failed (or none could be made).
    Failed {
        reason: String,
        system_did: String,
        what_to_do: String,
    },
    /// The time ran out before the attempts did; nothing keeps trying afterwards.
    StillTrying {
        reason: String,
        system_did: String,
        what_to_do: String,
    },
}

impl TestResult {
    /// `delivered`, `failed` or `still_trying`: the value recorded and returned.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Failed { .. } => "failed",
            Self::StillTrying { .. } => "still_trying",
        }
    }

    /// The three parts of a result that is not a delivery.
    pub fn parts(&self) -> Option<(&str, &str, &str)> {
        match self {
            Self::Delivered => None,
            Self::Failed {
                reason,
                system_did,
                what_to_do,
            }
            | Self::StillTrying {
                reason,
                system_did,
                what_to_do,
            } => Some((reason, system_did, what_to_do)),
        }
    }

    /// The result that is not a delivery as the shared three-part error (FR-033).
    pub fn error(&self) -> Option<OperatorError> {
        self.parts()
            .map(|(what, did, todo)| OperatorError::new(what, did, todo))
    }

    /// `{result, reason?, system_did?, what_to_do?}` (the body of `POST /api/notifications/test`
    /// without the time).
    pub fn json(&self) -> Value {
        let mut out = json!({ "result": self.name() });
        if let (Some((reason, system_did, what_to_do)), Some(object)) =
            (self.parts(), out.as_object_mut())
        {
            object.insert("reason".into(), reason.into());
            object.insert("system_did".into(), system_did.into());
            object.insert("what_to_do".into(), what_to_do.into());
        }
        out
    }
}

/// A finished test: the result, how many attempts were made and the reason of each failed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestOutcome {
    pub result: TestResult,
    pub attempts: u32,
    pub reasons: Vec<String>,
}

fn failed(reason: &str, did: &str, todo: &str, attempts: u32, reasons: Vec<String>) -> TestOutcome {
    TestOutcome {
        result: TestResult::Failed {
            reason: reason.to_owned(),
            system_did: did.to_owned(),
            what_to_do: todo.to_owned(),
        },
        attempts,
        reasons,
    }
}

const NO_CHANNEL_TODO: &str = "Add notification_destination (an https:// address) to the secret store, or set ACTRADER_NOTIFICATION_DESTINATION, then send the test again.";

/// The guidance after a failed attempt, by what the destination did.
fn todo_for(reason: &str) -> &'static str {
    if reason.starts_with("refused") {
        "The destination answered but did not accept the message: check the destination address and the service's settings, then send the test again."
    } else if reason.starts_with("rate-limited") {
        "The destination asked to slow down: wait a minute, then send the test again."
    } else {
        "Check the destination address and that the service is reachable, then send the test again."
    }
}

/// Run the test with the production pacing. `at` is the time shown in the message.
pub async fn send_test(view: &ChannelView, at: OffsetDateTime) -> TestOutcome {
    send_test_with(view, at, Timing::default()).await
}

/// [`send_test`] with explicit pacing (tests).
pub async fn send_test_with(view: &ChannelView, at: OffsetDateTime, timing: Timing) -> TestOutcome {
    let channel = match (&view.status, &view.channel) {
        (ChannelStatus::NotConfigured, _) => {
            return failed(
                "no channel is configured",
                "Nothing was sent.",
                NO_CHANNEL_TODO,
                0,
                Vec::new(),
            );
        }
        (ChannelStatus::Invalid(problem), _) => {
            return failed(
                problem,
                "Nothing was sent.",
                "Correct the address as described, then send the test again.",
                0,
                Vec::new(),
            );
        }
        (ChannelStatus::Configured { .. }, None) => {
            return failed(
                "the destination could not be used",
                "Nothing was sent.",
                "Check the destination address, then send the test again.",
                0,
                Vec::new(),
            );
        }
        (ChannelStatus::Configured { .. }, Some(channel)) => channel,
    };

    // The guard applies to a test as to every message.
    let text = Composer::new("").test(at);
    let secret = view
        .secret
        .as_deref()
        .map(secrecy::ExposeSecret::expose_secret);
    if let Err(class) = guard::check(&text, secret) {
        return failed(
            &format!(
                "the message was blocked by the content guard ({})",
                class.name()
            ),
            "Nothing was sent.",
            "Report this: the test message must never hold a forbidden field.",
            0,
            Vec::new(),
        );
    }
    let message = OutboundMessage { text };

    let started = Instant::now();
    let mut reasons: Vec<String> = Vec::new();
    for attempt in 1..=timing.attempts {
        if attempt > 1 {
            tokio::time::sleep(timing.gap).await;
        }
        let left = timing.total.saturating_sub(started.elapsed());
        if left < timing.attempt_timeout {
            let reason = reasons
                .last()
                .cloned()
                .unwrap_or_else(|| "no answer yet".to_owned());
            return TestOutcome {
                result: TestResult::StillTrying {
                    reason,
                    system_did: format!(
                        "Tried {} time(s) and stopped at the {} s limit; nothing keeps trying in the background.",
                        reasons.len(),
                        timing.total.as_secs()
                    ),
                    what_to_do: "Press \"Send test notification\" again to try again.".to_owned(),
                },
                attempts: attempt - 1,
                reasons,
            };
        }
        let sent = tokio::time::timeout(
            timing.attempt_timeout,
            channel.send(&message, timing.attempt_timeout),
        )
        .await;
        match sent {
            Ok(Ok(_)) => {
                return TestOutcome {
                    result: TestResult::Delivered,
                    attempts: attempt,
                    reasons,
                };
            }
            Ok(Err(failure)) => reasons.push(failure.text()),
            Err(_) => reasons.push(super::channel::SendFailure::TimedOut.text()),
        }
    }
    let reason = reasons.last().cloned().unwrap_or_default();
    TestOutcome {
        result: TestResult::Failed {
            system_did: format!(
                "Tried {} times ({} s each) and stopped; the test is not retried in the background.",
                reasons.len(),
                timing.attempt_timeout.as_secs()
            ),
            what_to_do: todo_for(&reason).to_owned(),
            reason,
        },
        attempts: timing.attempts,
        reasons,
    }
}
