//! Opt-in conformance run against the real Anthropic API (contracts/model-provider.md §3). It
//! needs network access and a credential and is excluded from the default suite:
//! `mise run test-live-ai` (sets `ACTRADER_LIVE_AI=1`; the key is read from
//! `ACTRADER_AI_API_KEY`).

use std::time::Duration;

use actrader::agents::roles::AgentRole;
use actrader::agents::schemas::schema_for;
use actrader::config::ai::{DEFAULT_MODEL_ADVANCED, DEFAULT_MODEL_STANDARD};
use actrader::gateway::anthropic::AnthropicProvider;
use actrader::gateway::provider::{ModelProvider, ProviderReply, ProviderRequest};
use secrecy::SecretString;
use serde_json::Value;

fn live_provider() -> AnthropicProvider {
    assert_eq!(
        std::env::var("ACTRADER_LIVE_AI").as_deref(),
        Ok("1"),
        "set ACTRADER_LIVE_AI=1 (mise run test-live-ai)"
    );
    let key = std::env::var("ACTRADER_AI_API_KEY").expect("ACTRADER_AI_API_KEY is set");
    AnthropicProvider::new(SecretString::from(key), None)
}

#[tokio::test]
#[ignore = "talks to the real Anthropic API; run with `mise run test-live-ai`"]
async fn every_role_schema_gets_a_tool_call_that_parses_or_fails_validation_cleanly() {
    let provider = live_provider();
    for role in AgentRole::ALL {
        // The models each tier uses by default.
        let model = match role {
            AgentRole::MarketAnalyst | AgentRole::NewsAnalyst => DEFAULT_MODEL_STANDARD,
            AgentRole::Strategist | AgentRole::RiskManager => DEFAULT_MODEL_ADVANCED,
        };
        let request = ProviderRequest {
            model: model.to_owned(),
            system: "You are a test double for a trading analyst. Fill the form with plausible \
                     values; nothing here is real."
                .to_owned(),
            content: r#"{"snapshot":{"pair":"BTC/USDT","note":"synthetic"}}"#.to_owned(),
            tool_name: role.tool_name().to_owned(),
            tool_schema: schema_for(role),
        };
        let response = provider
            .complete(request, Duration::from_secs(90))
            .await
            .unwrap_or_else(|e| panic!("{role}: {e}"));
        assert!(response.input_units > 0, "{role}: input tokens reported");
        assert!(response.output_units > 0, "{role}: output tokens reported");
        match response.reply {
            ProviderReply::ToolInput(raw) => {
                assert!(raw.is_object(), "{role}: tool input is an object: {raw}");
                // Whether it validates is the role parser's business; it must not panic.
                let _: Result<(), String> = validate(role, &raw);
            }
            ProviderReply::NoToolCall => panic!("{role}: the requested tool call returned none"),
            ProviderReply::SchemaMismatch(fields) => panic!("{role}: schema mismatch: {fields:?}"),
        }
    }
}

fn validate(role: AgentRole, raw: &Value) -> Result<(), String> {
    use actrader::agents::outputs::{MarketAnalysis, NewsAnalysis, RiskOutput, StrategistOutput};
    match role {
        AgentRole::MarketAnalyst => MarketAnalysis::parse(raw).map(|_| ()),
        AgentRole::NewsAnalyst => NewsAnalysis::parse(raw).map(|_| ()),
        AgentRole::Strategist => StrategistOutput::parse(raw).map(|_| ()),
        AgentRole::RiskManager => {
            RiskOutput::parse_for(raw, rust_decimal::Decimal::ONE).map(|_| ())
        }
    }
}
