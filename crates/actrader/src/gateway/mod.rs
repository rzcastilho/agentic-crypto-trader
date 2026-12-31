//! Model gateway: the only path to a model provider (feature 004, contracts/model-provider.md §2).
//!
//! The gateway builds each request from an allow-list, applies the per-request timeout and the
//! single transport retry, writes one [`usage::ModelUsage`] per request attempt (failures
//! included) and logs metadata only: never request content, at any level.

pub mod anthropic;
pub mod availability;
pub mod claude_code;
pub mod fake;
pub mod provider;
pub mod usage;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use time::OffsetDateTime;
use tokio::sync::watch;

use self::availability::AiAvailability;
use self::provider::{ModelProvider, ProviderError, ProviderReply, ProviderRequest};
use self::usage::{ModelUsage, PriceTable, UsageOutcome};
use crate::agents::roles::{AgentRole, ModelTier};
use crate::clock::Clock;

/// Longest a single request may take (contracts/model-provider.md §2.3).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

/// A piece of context an agent may be given. The allow-list per role is [`PriorKind::permitted_for`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PriorKind {
    /// The Agent Snapshot; `evidence_keys` is removed before it is sent.
    Snapshot,
    MarketReport,
    NewsReport,
    Disagreement,
    StrategyProfile,
    /// Strategist revision only: its own vetoed proposal.
    VetoedProposal,
    /// Strategist revision only: the veto reasons and concerns.
    VetoFeedback,
    SizedProposal,
    RiskState,
    RecentDecisions,
    ClosedTrades,
    Discrepancies,
    /// A retry only: why the previous output failed validation.
    ValidationError,
}

impl PriorKind {
    /// The key of the part in the content JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::MarketReport => "market_report",
            Self::NewsReport => "news_report",
            Self::Disagreement => "disagreement",
            Self::StrategyProfile => "strategy_profile",
            Self::VetoedProposal => "vetoed_proposal",
            Self::VetoFeedback => "veto_feedback",
            Self::SizedProposal => "sized_proposal",
            Self::RiskState => "risk_state",
            Self::RecentDecisions => "recent_decisions",
            Self::ClosedTrades => "closed_trades",
            Self::Discrepancies => "discrepancies",
            Self::ValidationError => "previous_validation_error",
        }
    }

    /// The permitted-prior-outputs table of contracts/model-provider.md §2.
    pub fn permitted_for(self, role: AgentRole) -> bool {
        use AgentRole::{MarketAnalyst, NewsAnalyst, RiskManager, Strategist};
        match self {
            Self::Snapshot => matches!(role, MarketAnalyst | NewsAnalyst | Strategist),
            Self::MarketReport | Self::NewsReport | Self::Disagreement => {
                matches!(role, Strategist | RiskManager)
            }
            Self::StrategyProfile | Self::VetoedProposal | Self::VetoFeedback => role == Strategist,
            Self::SizedProposal
            | Self::RiskState
            | Self::RecentDecisions
            | Self::ClosedTrades
            | Self::Discrepancies => role == RiskManager,
            Self::ValidationError => true,
        }
    }
}

/// What a caller hands the gateway for one invocation.
#[derive(Debug, Clone, Default)]
pub struct ContentParts {
    /// The role's versioned instructions (the system prompt).
    pub instructions: String,
    pub parts: Vec<(PriorKind, Value)>,
}

impl ContentParts {
    pub fn new(instructions: impl Into<String>) -> Self {
        Self {
            instructions: instructions.into(),
            parts: Vec::new(),
        }
    }

    pub fn with(mut self, kind: PriorKind, value: Value) -> Self {
        self.parts.push((kind, value));
        self
    }
}

/// Why an invocation produced no reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvocationError {
    /// The deadline had passed, or passed before a retry could start.
    DeadlineReached,
    /// The provider could not be reached, after one retry when time allowed.
    Provider(ProviderError),
    /// A part the role is not allowed to see.
    PartNotPermitted { role: AgentRole, kind: &'static str },
    /// The request carried a known secret; nothing was sent (FR-032).
    SecretInContent,
}

impl std::fmt::Display for InvocationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DeadlineReached => f.write_str("the cycle deadline was reached"),
            Self::Provider(e) => e.fmt(f),
            Self::PartNotPermitted { role, kind } => {
                write!(f, "{kind} is not permitted content for {role}")
            }
            Self::SecretInContent => f.write_str("the request contained a secret and was not sent"),
        }
    }
}

impl std::error::Error for InvocationError {}

/// The result of one invocation: a reply or an error, plus what was spent.
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub result: Result<Reply, InvocationError>,
    /// One entry per request attempt, in order; failures included.
    pub usage: Vec<ModelUsage>,
    /// A transport failure was retried.
    pub transport_retry: bool,
    pub started_at: OffsetDateTime,
    pub finished_at: OffsetDateTime,
}

/// The model's answer to a successful request.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub reply: ProviderReply,
    pub model: String,
    pub tier: ModelTier,
}

/// Which model each tier maps to, which tier each role uses, and what the tiers cost.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayConfig {
    pub models: BTreeMap<ModelTier, String>,
    pub tiers: BTreeMap<AgentRole, ModelTier>,
    pub prices: PriceTable,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            models: BTreeMap::from([
                (ModelTier::Standard, "claude-sonnet-5-5".to_owned()),
                (ModelTier::Advanced, "claude-opus-5-5".to_owned()),
            ]),
            tiers: AgentRole::ALL
                .into_iter()
                .map(|r| (r, r.default_tier()))
                .collect(),
            prices: PriceTable::default(),
        }
    }
}

impl GatewayConfig {
    /// The gateway's view of the resolved `ai.*` settings.
    pub fn from_ai(ai: &crate::config::ai::AiConfig) -> Self {
        use crate::config::ai::PriceKind;
        let price = |tier| usage::TierPrice {
            input_per_mtok: ai.price(tier, PriceKind::InputPerMtok),
            output_per_mtok: ai.price(tier, PriceKind::OutputPerMtok),
        };
        Self {
            models: ModelTier::ALL
                .into_iter()
                .map(|t| (t, ai.model_of(t).to_owned()))
                .collect(),
            tiers: AgentRole::ALL
                .into_iter()
                .map(|r| (r, ai.tier_of(r)))
                .collect(),
            prices: PriceTable {
                standard: price(ModelTier::Standard),
                advanced: price(ModelTier::Advanced),
            },
        }
    }

    pub fn tier_of(&self, role: AgentRole) -> ModelTier {
        self.tiers
            .get(&role)
            .copied()
            .unwrap_or_else(|| role.default_tier())
    }

    pub fn model_of(&self, tier: ModelTier) -> &str {
        self.models.get(&tier).map_or("", String::as_str)
    }
}

pub struct Gateway {
    provider: Arc<dyn ModelProvider>,
    clock: Arc<dyn Clock>,
    config: GatewayConfig,
    /// The unit prices of the cycle now running: replaced at each cycle start from the settings
    /// snapshot, so a price changed mid-run applies from the next cycle (feature 012, R2).
    prices: std::sync::Mutex<PriceTable>,
    availability: watch::Sender<Option<AiAvailability>>,
    outcomes: availability::RequestOutcomes,
}

/// Held while a request is in flight. Dropped with it still armed, after the cycle deadline, the
/// request timed out; dropped earlier, the Instance is stopping and nothing is learnt.
struct InFlight<'a> {
    gateway: &'a Gateway,
    deadline: OffsetDateTime,
    began: Duration,
    left: Duration,
    first_failure: Option<OffsetDateTime>,
    armed: bool,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let waited = self.gateway.clock.monotonic().saturating_sub(self.began);
        if self.armed && (waited >= self.left || self.gateway.deadline_passed(self.deadline)) {
            let error = ProviderError::Transport("the request timed out".to_owned());
            let at = self
                .first_failure
                .unwrap_or_else(|| self.gateway.clock.now());
            self.gateway.unavailable(&error, at);
        }
    }
}

impl Gateway {
    pub fn new(
        provider: Arc<dyn ModelProvider>,
        clock: Arc<dyn Clock>,
        config: GatewayConfig,
    ) -> Self {
        let prices = std::sync::Mutex::new(config.prices);
        Self {
            provider,
            outcomes: Arc::new(crate::outcomes::OutcomeRecorder::new(Arc::clone(&clock))),
            clock,
            config,
            prices,
            availability: watch::Sender::new(None),
        }
    }

    /// Use `prices` for every request from now on: the table of the cycle that is starting.
    pub fn set_prices(&self, prices: PriceTable) {
        *self.prices.lock().unwrap_or_else(|e| e.into_inner()) = prices;
    }

    /// The unit prices in force for the cycle now running.
    pub fn prices(&self) -> PriceTable {
        *self.prices.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The recent request outcomes, read-only, for the health panel (feature 013).
    pub fn request_outcomes(&self) -> availability::RequestOutcomes {
        Arc::clone(&self.outcomes)
    }

    /// Whether the provider answered the latest request; `None` until one fails.
    pub fn subscribe_availability(&self) -> watch::Receiver<Option<AiAvailability>> {
        self.availability.subscribe()
    }

    fn unavailable(&self, error: &ProviderError, first_failure: OffsetDateTime) {
        self.availability.send_if_modified(|state| {
            availability::failed(state, self.provider.name(), error, first_failure)
        });
    }

    pub fn config(&self) -> &GatewayConfig {
        &self.config
    }

    /// Time left until `deadline`, on the injected clock. `None` when none is left.
    fn remaining(&self, deadline: OffsetDateTime) -> Option<Duration> {
        let left = deadline - self.clock.now();
        Duration::try_from(left).ok().filter(|d| !d.is_zero())
    }

    /// Whether `deadline` has passed on the injected clock.
    pub fn deadline_passed(&self, deadline: OffsetDateTime) -> bool {
        self.remaining(deadline).is_none()
    }

    /// Build the request content from the allow-list: only permitted parts, `evidence_keys`
    /// removed from the snapshot.
    fn build_content(
        role: AgentRole,
        parts: &[(PriorKind, Value)],
    ) -> Result<String, InvocationError> {
        let mut object = Map::new();
        for (kind, value) in parts {
            if !kind.permitted_for(role) {
                return Err(InvocationError::PartNotPermitted {
                    role,
                    kind: kind.key(),
                });
            }
            let mut value = value.clone();
            if *kind == PriorKind::Snapshot
                && let Value::Object(map) = &mut value
            {
                map.remove("evidence_keys");
            }
            object.insert(kind.key().to_owned(), value);
        }
        Ok(Value::Object(object).to_string())
    }

    /// Ask the model of `role` for its structured output (contracts/model-provider.md §2).
    ///
    /// `attempt` is `1` or `2` (the validation retry) and only labels the log line. The request
    /// timeout is `min(90 s, deadline − now)`; one transport retry happens only if time remains.
    pub async fn invoke(
        &self,
        role: AgentRole,
        attempt: u8,
        deadline: OffsetDateTime,
        tool_schema: &'static str,
        content: ContentParts,
    ) -> Invocation {
        let tier = self.config.tier_of(role);
        self.invoke_as(role, tier, attempt, deadline, tool_schema, content)
            .await
    }

    /// [`Gateway::invoke`] on `tier`: the tier the cycle's settings snapshot gave `role`, not the
    /// one the gateway was built with (feature 011, FR-028). The model and the price follow it.
    pub async fn invoke_as(
        &self,
        role: AgentRole,
        tier: ModelTier,
        attempt: u8,
        deadline: OffsetDateTime,
        tool_schema: &'static str,
        content: ContentParts,
    ) -> Invocation {
        let started_at = self.clock.now();
        let model = self.config.model_of(tier).to_owned();
        let finish = |result, usage, transport_retry| Invocation {
            result,
            usage,
            transport_retry,
            started_at,
            finished_at: self.clock.now(),
        };
        let body = match Self::build_content(role, &content.parts) {
            Ok(body) => body,
            Err(e) => return finish(Err(e), Vec::new(), false),
        };
        let request = ProviderRequest {
            model: model.clone(),
            system: content.instructions,
            content: body,
            tool_name: role.tool_name().to_owned(),
            tool_schema,
        };

        let mut usage = Vec::new();
        let mut transport_retry = false;
        // The failure of an earlier attempt of this request, and when it ended.
        let mut failure: Option<(ProviderError, OffsetDateTime)> = None;
        // Scan the whole request, the instructions included, before anything leaves (FR-032).
        if self.provider.holds_secret_in(&request.system)
            || self.provider.holds_secret_in(&request.content)
        {
            let price = self.prices().for_tier(tier);
            let at = self.clock.now();
            let kind = UsageOutcome::RefusedSecret;
            usage.push(
                ModelUsage::new(role, tier, &model, None, price, at, kind)
                    .with_provider(self.provider.name()),
            );
            log_attempt(role, attempt, &model, kind, None, 0);
            return finish(Err(InvocationError::SecretInContent), usage, false);
        }
        loop {
            let Some(left) = self.remaining(deadline) else {
                if let Some((error, at)) = &failure {
                    self.unavailable(error, *at);
                }
                return finish(
                    Err(InvocationError::DeadlineReached),
                    usage,
                    transport_retry,
                );
            };
            let timeout = REQUEST_TIMEOUT.min(left);
            let began = self.clock.monotonic();
            let mut in_flight = InFlight {
                gateway: self,
                deadline,
                began,
                left,
                first_failure: failure.as_ref().map(|(_, at)| *at),
                armed: true,
            };
            let outcome = self.provider.complete(request.clone(), timeout).await;
            in_flight.armed = false;
            let elapsed_ms =
                u64::try_from(self.clock.monotonic().saturating_sub(began).as_millis())
                    .unwrap_or(u64::MAX);
            let at = self.clock.now();
            let price = self.prices().for_tier(tier);
            self.outcomes
                .record(outcome.is_ok(), Duration::from_millis(elapsed_ms));
            match outcome {
                Ok(response) => {
                    let kind = match response.reply {
                        ProviderReply::ToolInput(_) => UsageOutcome::Ok,
                        // Trail format 5 has no outcome of its own for a mismatch; the report's
                        // validation error tells the two apart.
                        ProviderReply::NoToolCall | ProviderReply::SchemaMismatch(_) => {
                            UsageOutcome::NoToolCall
                        }
                    };
                    if matches!(response.reply, ProviderReply::ToolInput(_)) {
                        self.availability.send_if_modified(availability::succeeded);
                    }
                    let units = Some((response.input_units, response.output_units));
                    usage.push(
                        ModelUsage::new(role, tier, &model, units, price, at, kind)
                            .with_provider(self.provider.name()),
                    );
                    log_attempt(role, attempt, &model, kind, units, elapsed_ms);
                    return finish(
                        Ok(Reply {
                            reply: response.reply,
                            model,
                            tier,
                        }),
                        usage,
                        transport_retry,
                    );
                }
                Err(error) => {
                    let kind = match error {
                        ProviderError::Transport(_) => UsageOutcome::TransportError,
                        ProviderError::Rejected { .. } => UsageOutcome::Rejected,
                    };
                    usage.push(
                        ModelUsage::new(role, tier, &model, None, price, at, kind)
                            .with_provider(self.provider.name()),
                    );
                    log_attempt(role, attempt, &model, kind, None, elapsed_ms);
                    let retryable =
                        matches!(error, ProviderError::Transport(_)) && !transport_retry;
                    let first_failure = failure.as_ref().map_or(at, |(_, at)| *at);
                    if retryable && self.remaining(deadline).is_some() {
                        transport_retry = true;
                        failure = Some((error, first_failure));
                        continue;
                    }
                    self.unavailable(&error, first_failure);
                    return finish(
                        Err(InvocationError::Provider(error)),
                        usage,
                        transport_retry,
                    );
                }
            }
        }
    }
}

/// Metadata only: role, model, outcome, units, elapsed. Never the request or the reply.
fn log_attempt(
    role: AgentRole,
    attempt: u8,
    model: &str,
    outcome: UsageOutcome,
    units: Option<(u64, u64)>,
    elapsed_ms: u64,
) {
    tracing::info!(
        role = role.as_str(),
        attempt,
        model,
        outcome = outcome.as_str(),
        input_units = units.map(|u| u.0),
        output_units = units.map(|u| u.1),
        elapsed_ms,
        "model invocation"
    );
}

#[cfg(test)]
mod tests {
    use super::fake::{ScriptedProvider, Step};
    use super::provider::{ProviderFuture, ProviderResponse};
    use super::*;
    use crate::clock::ManualClock;
    use rust_decimal::Decimal;
    use serde_json::json;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-20 16:05:00 UTC);

    /// Wraps the fake and lets "time pass" on the injected clock with every request.
    struct Ticking {
        inner: Arc<ScriptedProvider>,
        clock: Arc<ManualClock>,
        by: Duration,
    }

    impl ModelProvider for Ticking {
        fn name(&self) -> &'static str {
            self.inner.name()
        }

        fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_> {
            self.clock.advance(self.by);
            self.inner.complete(req, timeout)
        }
    }

    struct Rig {
        gateway: Gateway,
        fake: Arc<ScriptedProvider>,
        clock: Arc<ManualClock>,
    }

    fn rig(tick: Duration) -> Rig {
        rig_with(tick, GatewayConfig::default())
    }

    fn rig_with(tick: Duration, config: GatewayConfig) -> Rig {
        let fake = Arc::new(ScriptedProvider::new());
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = Arc::new(Ticking {
            inner: fake.clone(),
            clock: clock.clone(),
            by: tick,
        });
        Rig {
            gateway: Gateway::new(provider, clock.clone(), config),
            fake,
            clock,
        }
    }

    fn parts() -> ContentParts {
        ContentParts::new("be the analyst").with(
            PriorKind::Snapshot,
            json!({"pair": "BTC/USDT", "evidence_keys": {"k": "v"}}),
        )
    }

    fn price(input: &str, output: &str) -> usage::TierPrice {
        usage::TierPrice::new(input.parse::<Decimal>().unwrap(), output.parse().unwrap())
    }

    async fn call(rig: &Rig, deadline_in: Duration) -> Invocation {
        rig.gateway
            .invoke(
                AgentRole::MarketAnalyst,
                1,
                NOW + deadline_in,
                "{}",
                parts(),
            )
            .await
    }

    #[tokio::test]
    async fn timeout_is_the_ninety_second_cap_when_the_deadline_is_far() {
        let rig = rig(Duration::ZERO);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::respond(json!({})));
        let inv = call(&rig, Duration::from_secs(600)).await;
        assert!(inv.result.is_ok());
        assert_eq!(rig.fake.captured()[0].timeout, Duration::from_secs(90));
    }

    #[tokio::test]
    async fn timeout_is_the_time_left_when_the_deadline_is_near() {
        let rig = rig(Duration::ZERO);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::respond(json!({})));
        rig.clock.advance(Duration::from_secs(50));
        call(&rig, Duration::from_secs(75)).await;
        assert_eq!(rig.fake.captured()[0].timeout, Duration::from_secs(25));
    }

    #[tokio::test]
    async fn now_comes_from_the_injected_clock_not_the_runtime() {
        let rig = rig(Duration::ZERO);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::respond(json!({})));
        // The wall clock is moved; the tokio clock is not involved.
        rig.clock.set_wall(NOW + Duration::from_secs(70));
        call(&rig, Duration::from_secs(75)).await;
        assert_eq!(rig.fake.captured()[0].timeout, Duration::from_secs(5));
    }

    #[tokio::test]
    async fn no_request_is_made_once_the_deadline_has_passed() {
        let rig = rig(Duration::ZERO);
        rig.clock.advance(Duration::from_secs(10));
        let inv = call(&rig, Duration::from_secs(10)).await;
        assert_eq!(inv.result, Err(InvocationError::DeadlineReached));
        assert!(rig.fake.captured().is_empty() && inv.usage.is_empty());
    }

    #[tokio::test]
    async fn one_transport_retry_when_time_remains() {
        let rig = rig(Duration::from_secs(1));
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::Transport)
            .push(AgentRole::MarketAnalyst, Step::respond(json!({"ok": true})));
        let inv = call(&rig, Duration::from_secs(60)).await;
        assert!(inv.result.is_ok());
        assert!(inv.transport_retry);
        assert!(
            inv.usage
                .iter()
                .all(|u| u.provider.as_deref() == Some("scripted"))
        );
        assert_eq!(rig.fake.captured().len(), 2);
        let outcomes: Vec<_> = inv.usage.iter().map(|u| u.outcome).collect();
        assert_eq!(outcomes, [UsageOutcome::TransportError, UsageOutcome::Ok]);
    }

    #[tokio::test]
    async fn at_most_one_retry() {
        let rig = rig(Duration::from_secs(1));
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::Transport)
            .push(AgentRole::MarketAnalyst, Step::Transport);
        let inv = call(&rig, Duration::from_secs(60)).await;
        assert!(matches!(
            inv.result,
            Err(InvocationError::Provider(ProviderError::Transport(_)))
        ));
        assert_eq!(rig.fake.captured().len(), 2);
        assert_eq!(inv.usage.len(), 2);
    }

    #[tokio::test]
    async fn no_retry_when_the_deadline_passed_during_the_failed_request() {
        let rig = rig(Duration::from_secs(30));
        rig.fake.push(AgentRole::MarketAnalyst, Step::Transport);
        let inv = call(&rig, Duration::from_secs(30)).await;
        assert!(matches!(inv.result, Err(InvocationError::Provider(_))));
        assert_eq!(rig.fake.captured().len(), 1);
        assert!(!inv.transport_retry);
    }

    #[tokio::test]
    async fn a_refusal_is_not_retried() {
        let rig = rig(Duration::ZERO);
        rig.fake.push(AgentRole::MarketAnalyst, Step::Rejected(400));
        let inv = call(&rig, Duration::from_secs(60)).await;
        assert!(matches!(
            inv.result,
            Err(InvocationError::Provider(ProviderError::Rejected {
                status: 400,
                ..
            }))
        ));
        assert_eq!(inv.usage.len(), 1);
        assert_eq!(inv.usage[0].outcome, UsageOutcome::Rejected);
        assert_eq!(rig.fake.captured().len(), 1);
    }

    #[tokio::test]
    async fn one_usage_record_per_attempt_with_units_and_cost() {
        let mut config = GatewayConfig::default();
        config.prices.standard = price("3", "15");
        let rig = rig_with(Duration::ZERO, config);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::NoToolCall)
            .push(
                AgentRole::MarketAnalyst,
                Step::respond_with_units(json!({}), 10_000, 2_000),
            );
        let first = call(&rig, Duration::from_secs(60)).await;
        let second = call(&rig, Duration::from_secs(60)).await;
        assert_eq!(first.usage.len(), 1);
        assert_eq!(first.usage[0].outcome, UsageOutcome::NoToolCall);
        assert_eq!(
            first.result.unwrap().reply,
            ProviderReply::NoToolCall,
            "a missing tool call is a reply, not an error"
        );
        let u = &second.usage[0];
        assert_eq!((u.input_units, u.output_units), (Some(10_000), Some(2_000)));
        assert_eq!(u.cost, "0.06");
        assert_eq!(
            (u.role, u.tier, u.model.as_str()),
            (
                AgentRole::MarketAnalyst,
                ModelTier::Standard,
                "claude-sonnet-5-5"
            )
        );
    }

    #[tokio::test]
    async fn the_tier_mapping_picks_the_model() {
        let mut config = GatewayConfig::default();
        config
            .tiers
            .insert(AgentRole::MarketAnalyst, ModelTier::Advanced);
        config
            .models
            .insert(ModelTier::Advanced, "custom-model".into());
        let rig = rig_with(Duration::ZERO, config);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::respond(json!({})));
        call(&rig, Duration::from_secs(60)).await;
        let sent = &rig.fake.captured()[0].request;
        assert_eq!(sent.model, "custom-model");
        assert_eq!(sent.tool_name, "submit_market_analysis");
        assert_eq!(sent.system, "be the analyst");
    }

    #[tokio::test]
    async fn content_is_built_from_the_allow_list_without_evidence_keys() {
        let rig = rig(Duration::ZERO);
        rig.fake
            .push(AgentRole::MarketAnalyst, Step::respond(json!({})));
        call(&rig, Duration::from_secs(60)).await;
        let content: Value = serde_json::from_str(&rig.fake.captured()[0].request.content).unwrap();
        assert_eq!(content, json!({"snapshot": {"pair": "BTC/USDT"}}));
    }

    #[tokio::test]
    async fn a_part_the_role_may_not_see_is_refused_before_any_request() {
        let rig = rig(Duration::ZERO);
        let inv = rig
            .gateway
            .invoke(
                AgentRole::NewsAnalyst,
                1,
                NOW + Duration::from_secs(60),
                "{}",
                parts().with(PriorKind::MarketReport, json!({"view": "bullish"})),
            )
            .await;
        assert!(matches!(
            inv.result,
            Err(InvocationError::PartNotPermitted { .. })
        ));
        assert!(rig.fake.captured().is_empty());
    }

    #[test]
    fn the_resolved_ai_settings_become_the_gateway_config() {
        use crate::config::Source;
        use crate::config::ai::{AiConfig, AiLayer, PriceKind};
        assert_eq!(
            GatewayConfig::from_ai(&AiConfig::default()),
            GatewayConfig::default()
        );
        let mut ai = AiConfig::default();
        ai.apply(
            &AiLayer {
                tiers: BTreeMap::from([(AgentRole::Strategist, ModelTier::Standard)]),
                prices: BTreeMap::from([(
                    (ModelTier::Standard, PriceKind::InputPerMtok),
                    Decimal::from(3),
                )]),
                ..AiLayer::default()
            },
            &Source::CommandLine,
        );
        let config = GatewayConfig::from_ai(&ai);
        assert_eq!(config.tier_of(AgentRole::Strategist), ModelTier::Standard);
        assert_eq!(
            config.prices.standard.input_per_mtok,
            Some(Decimal::from(3))
        );
        assert_eq!(
            config.prices.standard.both(),
            None,
            "one price alone is unknown"
        );
    }

    #[test]
    fn the_permitted_table_matches_the_contract() {
        use AgentRole::*;
        use PriorKind::*;
        for role in [MarketAnalyst, NewsAnalyst] {
            let allowed: Vec<_> = [Snapshot, MarketReport, SizedProposal, Discrepancies]
                .into_iter()
                .filter(|k| k.permitted_for(role))
                .collect();
            assert_eq!(allowed, [Snapshot]);
        }
        assert!(Snapshot.permitted_for(Strategist) && !Snapshot.permitted_for(RiskManager));
        assert!(Disagreement.permitted_for(Strategist) && Disagreement.permitted_for(RiskManager));
        assert!(VetoFeedback.permitted_for(Strategist) && !VetoFeedback.permitted_for(RiskManager));
        assert!(
            SizedProposal.permitted_for(RiskManager) && !SizedProposal.permitted_for(Strategist)
        );
        assert!(
            ClosedTrades.permitted_for(RiskManager) && !ClosedTrades.permitted_for(MarketAnalyst)
        );
    }

    /// Request content must never reach the oplog (contracts/model-provider.md §2.5).
    #[tokio::test]
    async fn log_lines_carry_metadata_only() {
        use std::sync::Mutex;
        use tracing_subscriber::fmt::MakeWriter;

        #[derive(Clone, Default)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> MakeWriter<'a> for Sink {
            type Writer = Sink;
            fn make_writer(&'a self) -> Sink {
                self.clone()
            }
        }

        let sink = Sink::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(sink.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let rig = rig(Duration::ZERO);
        rig.fake.push(
            AgentRole::MarketAnalyst,
            Step::respond(json!({"secretive": "reply"})),
        );
        let guard = tracing::subscriber::set_default(subscriber);
        let content = ContentParts::new("INSTRUCTIONS-CANARY")
            .with(PriorKind::Snapshot, json!({"pair": "SNAPSHOT-CANARY"}));
        rig.gateway
            .invoke(
                AgentRole::MarketAnalyst,
                1,
                NOW + Duration::from_secs(60),
                "{}",
                content,
            )
            .await;
        drop(guard);
        let logged = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        for needle in [
            "role",
            "market_analyst",
            "claude-sonnet-5-5",
            "outcome",
            "elapsed_ms",
        ] {
            assert!(logged.contains(needle), "{needle} missing from {logged}");
        }
        for canary in ["INSTRUCTIONS-CANARY", "SNAPSHOT-CANARY", "secretive"] {
            assert!(!logged.contains(canary), "{canary} leaked: {logged}");
        }
    }

    // `ProviderResponse` is re-exported for the fake's users.
    #[allow(dead_code)]
    fn _types(_: ProviderResponse) {}
}
