//! Scripted model provider for hermetic tests (contracts/model-provider.md §4).
//!
//! Each role has a FIFO of [`Step`]s. Every request is captured so tests can inspect exactly what
//! the gateway sent. An exhausted queue panics: a test whose script is too short is a bug in the
//! test, not a silent pass.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::provider::{
    ModelProvider, ProviderError, ProviderFuture, ProviderReply, ProviderRequest, ProviderResponse,
};
use crate::agents::roles::AgentRole;

/// What the fake does with the next request of a role.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// A tool call with this raw input and these token counts.
    Respond {
        value: Value,
        input_units: u64,
        output_units: u64,
    },
    /// A response without the required tool call.
    NoToolCall,
    /// No usable response (timeout, connect, 5xx).
    Transport,
    /// A 4xx refusal.
    Rejected(u16),
    /// Never answers; only the gateway's timeout ends it.
    Never,
    /// Wait this long (tokio time), then do the inner step.
    Delay(Duration, Box<Step>),
}

impl Step {
    pub fn respond(value: Value) -> Self {
        Self::Respond {
            value,
            input_units: 1_000,
            output_units: 200,
        }
    }

    pub fn respond_with_units(value: Value, input_units: u64, output_units: u64) -> Self {
        Self::Respond {
            value,
            input_units,
            output_units,
        }
    }

    pub fn delayed(self, by: Duration) -> Self {
        Self::Delay(by, Box::new(self))
    }
}

/// A request as the fake saw it, with the timeout the gateway chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub role: AgentRole,
    pub request: ProviderRequest,
    pub timeout: Duration,
}

#[derive(Default)]
struct State {
    queues: BTreeMap<AgentRole, VecDeque<Step>>,
    captured: Vec<Captured>,
}

#[derive(Default)]
pub struct ScriptedProvider {
    state: Mutex<State>,
    /// Stands in for a credential: a request carrying it is refused by the gateway.
    secret: Mutex<Option<String>>,
}

impl ScriptedProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pretend `secret` is this provider's credential, so tests can prove the gateway refuses
    /// a request that carries it.
    #[must_use]
    pub fn with_secret(self, secret: impl Into<String>) -> Self {
        *self.secret.lock().unwrap_or_else(|e| e.into_inner()) = Some(secret.into());
        self
    }

    /// Queue `step` for `role`.
    pub fn push(&self, role: AgentRole, step: Step) -> &Self {
        self.lock().queues.entry(role).or_default().push_back(step);
        self
    }

    /// Every request received, in order.
    pub fn captured(&self) -> Vec<Captured> {
        self.lock().captured.clone()
    }

    /// Requests received for one role.
    pub fn requests_for(&self, role: AgentRole) -> Vec<Captured> {
        self.captured()
            .into_iter()
            .filter(|c| c.role == role)
            .collect()
    }

    /// Steps not yet used, over all roles.
    pub fn remaining(&self) -> usize {
        self.lock().queues.values().map(VecDeque::len).sum()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn role_of(tool_name: &str) -> AgentRole {
        AgentRole::ALL
            .into_iter()
            .find(|r| r.tool_name() == tool_name)
            .unwrap_or_else(|| panic!("ScriptedProvider: unknown tool `{tool_name}`"))
    }
}

fn run(step: Step) -> Pin2<'static> {
    Box::pin(async move {
        match step {
            Step::Respond {
                value,
                input_units,
                output_units,
            } => Ok(ProviderResponse {
                reply: ProviderReply::ToolInput(value),
                input_units,
                output_units,
            }),
            Step::NoToolCall => Ok(ProviderResponse {
                reply: ProviderReply::NoToolCall,
                input_units: 100,
                output_units: 10,
            }),
            Step::Transport => Err(ProviderError::Transport(
                "scripted transport failure".into(),
            )),
            Step::Rejected(status) => Err(ProviderError::Rejected {
                status,
                message: "scripted refusal".into(),
            }),
            Step::Never => std::future::pending().await,
            Step::Delay(by, inner) => {
                tokio::time::sleep(by).await;
                run(*inner).await
            }
        }
    })
}

type Pin2<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<ProviderResponse, ProviderError>> + Send + 'a>,
>;

impl ModelProvider for ScriptedProvider {
    fn name(&self) -> &'static str {
        "scripted"
    }

    fn holds_secret_in(&self, text: &str) -> bool {
        let secret = self.secret.lock().unwrap_or_else(|e| e.into_inner());
        secret
            .as_deref()
            .is_some_and(|s| !s.is_empty() && text.contains(s))
    }

    fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_> {
        let role = Self::role_of(&req.tool_name);
        let step = {
            let mut state = self.lock();
            state.captured.push(Captured {
                role,
                request: req,
                timeout,
            });
            state.queues.get_mut(&role).and_then(VecDeque::pop_front)
        };
        let step = step.unwrap_or_else(|| panic!("ScriptedProvider: no step left for {role}"));
        let work = run(step);
        Box::pin(async move {
            match tokio::time::timeout(timeout, work).await {
                Ok(result) => result,
                Err(_) => Err(ProviderError::Transport("request timed out".into())),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(role: AgentRole) -> ProviderRequest {
        ProviderRequest {
            model: "m".into(),
            system: "s".into(),
            content: "{}".into(),
            tool_name: role.tool_name().into(),
            tool_schema: "{}",
        }
    }

    #[tokio::test]
    async fn steps_are_served_in_order_per_role_and_requests_are_captured() {
        let fake = ScriptedProvider::new();
        fake.push(
            AgentRole::Strategist,
            Step::respond(serde_json::json!({"a": 1})),
        )
        .push(AgentRole::Strategist, Step::NoToolCall)
        .push(AgentRole::RiskManager, Step::Transport);
        let t = Duration::from_secs(5);
        let first = fake
            .complete(request(AgentRole::Strategist), t)
            .await
            .unwrap();
        assert_eq!(
            first.reply,
            ProviderReply::ToolInput(serde_json::json!({"a": 1}))
        );
        assert!(matches!(
            fake.complete(request(AgentRole::RiskManager), t).await,
            Err(ProviderError::Transport(_))
        ));
        let second = fake
            .complete(request(AgentRole::Strategist), t)
            .await
            .unwrap();
        assert_eq!(second.reply, ProviderReply::NoToolCall);
        assert_eq!(fake.requests_for(AgentRole::Strategist).len(), 2);
        assert_eq!(fake.captured().len(), 3);
        assert_eq!(fake.remaining(), 0);
    }

    #[tokio::test]
    #[should_panic(expected = "no step left")]
    async fn an_exhausted_queue_panics() {
        let fake = ScriptedProvider::new();
        let _ = fake
            .complete(request(AgentRole::MarketAnalyst), Duration::from_secs(1))
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn never_ends_only_by_timeout_and_delay_waits() {
        let fake = ScriptedProvider::new();
        fake.push(AgentRole::NewsAnalyst, Step::Never).push(
            AgentRole::NewsAnalyst,
            Step::NoToolCall.delayed(Duration::from_secs(30)),
        );
        let t = Duration::from_secs(10);
        assert!(matches!(
            fake.complete(request(AgentRole::NewsAnalyst), t).await,
            Err(ProviderError::Transport(_))
        ));
        assert!(matches!(
            fake.complete(request(AgentRole::NewsAnalyst), t).await,
            Err(ProviderError::Transport(_))
        ));
        fake.push(
            AgentRole::NewsAnalyst,
            Step::NoToolCall.delayed(Duration::from_secs(3)),
        );
        assert!(
            fake.complete(request(AgentRole::NewsAnalyst), t)
                .await
                .is_ok()
        );
    }
}
