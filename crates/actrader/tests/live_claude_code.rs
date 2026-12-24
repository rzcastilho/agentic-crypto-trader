//! Opt-in conformance run against the real Claude Code program (008 quickstart §3). It needs a
//! signed-in subscription login and network access, uses plan allowance, and is excluded from the
//! default suite: `mise run test-live-claude-code` (sets `ACTRADER_LIVE_CLAUDE=1`).

use std::time::Duration;

use actrader::agents::instructions;
use actrader::agents::outputs::{MarketAnalysis, NewsAnalysis, RiskOutput, StrategistOutput};
use actrader::agents::roles::AgentRole;
use actrader::agents::schemas::schema_for;
use actrader::config::ai::{DEFAULT_MODEL_ADVANCED, DEFAULT_MODEL_STANDARD};
use actrader::gateway::REQUEST_TIMEOUT;
use actrader::gateway::claude_code::{ClaudeCodeProvider, start_check};
use actrader::gateway::provider::{ModelProvider, ProviderReply, ProviderRequest};
use rust_decimal::Decimal;
use serde_json::{Value, json};

async fn live_provider() -> ClaudeCodeProvider {
    assert_eq!(
        std::env::var("ACTRADER_LIVE_CLAUDE").as_deref(),
        Ok("1"),
        "set ACTRADER_LIVE_CLAUDE=1 (mise run test-live-claude-code)"
    );
    let program = start_check(|name| std::env::var_os(name))
        .await
        .and_then(|readiness| readiness.into_program())
        .unwrap_or_else(|e| panic!("the start check failed: {e:?}"));
    ClaudeCodeProvider::new(program)
}

fn snapshot() -> Value {
    let candle = |open: &str, high: &str, low: &str, close: &str| json!({"open": open, "high": high, "low": low, "close": close, "volume": "120.5"});
    json!({
        "pair": "BTC/USDT",
        "interval": "5m",
        "candles": {"5m": [
            candle("100.0", "101.0", "99.5", "100.8"),
            candle("100.8", "102.0", "100.6", "101.7"),
            candle("101.7", "103.0", "101.4", "102.6"),
        ]},
        "indicators": {"5m": {"ema_20": {"latest": "101.1"}, "rsi_14": {"latest": "61.2"},
            // Negative, as MACD often is: evidence must be able to cite it.
            "macd_histogram": {"latest": "-0.3"}}},
        "book": {"best_bid": "102.5", "best_ask": "102.6", "spread": "0.1"},
        "volume_24h": "35000",
        "position": "none",
        "capital": "1000",
        "risk_per_trade": "0.01",
        "fee_rate": "0.001",
        "slippage": "0.0005",
        "news": {"status": "available", "window_hours": 24, "items": [{
            "headline": "Scheduled wallet maintenance for a synthetic network",
            "trust": "exchange-official",
        }]},
        "recent_decisions": [],
    })
}

fn content(role: AgentRole) -> Value {
    let market = json!({"view": "bullish", "confidence": "medium", "trend": "up"});
    let news = json!({"view": "neutral", "confidence": "low", "events": []});
    match role {
        AgentRole::MarketAnalyst | AgentRole::NewsAnalyst => json!({"snapshot": snapshot()}),
        AgentRole::Strategist => json!({
            "snapshot": snapshot(),
            "market_report": market,
            "news_report": news,
            "disagreement": false,
            "strategy_profile": "trend_following@1",
        }),
        AgentRole::RiskManager => json!({
            "market_report": market,
            "news_report": news,
            "disagreement": false,
            "sized_proposal": {
                "reference_price": "102.6",
                "stop_price": "101.0",
                "target_price": "106.0",
                "quantity": "1",
                "order_value": "102.6",
                "max_loss": "1.81",
            },
            "risk_state": {"open_positions": 0},
            "recent_decisions": [],
            "closed_trades": [],
            "discrepancies": [],
        }),
    }
}

fn validate(role: AgentRole, raw: &Value) -> Result<(), String> {
    match role {
        AgentRole::MarketAnalyst => MarketAnalysis::parse(raw).map(|_| ()),
        AgentRole::NewsAnalyst => NewsAnalysis::parse_for(raw, 1).map(|_| ()),
        AgentRole::Strategist => StrategistOutput::parse(raw).map(|_| ()),
        AgentRole::RiskManager => RiskOutput::parse_for(raw, Decimal::ONE).map(|_| ()),
    }
}

#[tokio::test]
#[ignore = "uses the real Claude Code program and plan allowance; run with `mise run test-live-claude-code`"]
async fn every_role_returns_output_its_parser_accepts_within_the_request_timeout() {
    let provider = live_provider().await;
    for role in AgentRole::ALL {
        // The models each tier uses by default.
        let model = match role {
            AgentRole::MarketAnalyst | AgentRole::NewsAnalyst => DEFAULT_MODEL_STANDARD,
            AgentRole::Strategist | AgentRole::RiskManager => DEFAULT_MODEL_ADVANCED,
        };
        let request = ProviderRequest {
            model: model.to_owned(),
            system: instructions(role).to_owned(),
            content: content(role).to_string(),
            tool_name: role.tool_name().to_owned(),
            tool_schema: schema_for(role),
        };
        let started = std::time::Instant::now();
        let response = provider
            .complete(request, REQUEST_TIMEOUT)
            .await
            .unwrap_or_else(|e| panic!("{role}: {e}"));
        let taken: Duration = started.elapsed();
        println!(
            "{role}: {model}, {taken:.1?}, {} input and {} output units",
            response.input_units, response.output_units
        );
        assert!(taken <= REQUEST_TIMEOUT, "{role}: took {taken:?}");
        assert!(response.input_units > 0, "{role}: input tokens reported");
        assert!(response.output_units > 0, "{role}: output tokens reported");
        match response.reply {
            ProviderReply::ToolInput(raw) => {
                validate(role, &raw).unwrap_or_else(|why| panic!("{role}: {why}: {raw}"));
            }
            ProviderReply::NoToolCall => panic!("{role}: no structured output"),
            ProviderReply::SchemaMismatch(fields) => panic!("{role}: schema mismatch: {fields:?}"),
        }
    }
}
