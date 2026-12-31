//! Tool input schemas, one per role (contracts/agent-outputs.md). They are hints to the model:
//! the system validates every output itself ([`super::outputs`]).

use super::roles::AgentRole;

pub const SUBMIT_MARKET_ANALYSIS: &str = r##"{"type":"object","additionalProperties":false,
"required":["view","confidence","trend","momentum","volatility_regime","key_levels","invalidation","evidence","reasoning"],
"properties":{
"view":{"enum":["bullish","bearish","neutral"]},
"confidence":{"enum":["low","medium","high"]},
"trend":{"type":"string","maxLength":200},
"momentum":{"type":"string","maxLength":200},
"volatility_regime":{"type":"string","maxLength":200},
"key_levels":{"type":"array","maxItems":10,"items":{"type":"object","additionalProperties":false,"required":["kind","price"],"properties":{"kind":{"enum":["support","resistance"]},"price":{"type":"string"}}}},
"invalidation":{"type":"string","minLength":1,"maxLength":1000},
"evidence":{"$ref":"#/$defs/evidence"},
"reasoning":{"type":"string"}},
"$defs":{"evidence":{"type":"array","maxItems":30,"items":{"type":"object","additionalProperties":false,"required":["key","value"],"properties":{"key":{"type":"string"},"value":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"}}}}}}"##;

pub const SUBMIT_NEWS_ANALYSIS: &str = r##"{"type":"object","additionalProperties":false,
"required":["view","confidence","events","source_reliability","invalidation","evidence","reasoning"],
"properties":{
"view":{"enum":["bullish","bearish","neutral","no_data"]},
"confidence":{"enum":["low","medium","high"]},
"events":{"type":"array","maxItems":20,"items":{"type":"object","additionalProperties":false,"required":["headline_ref","direction","horizon"],"properties":{"headline_ref":{"type":"integer","minimum":0},"direction":{"enum":["bullish","bearish","neutral"]},"horizon":{"enum":["hours","days","weeks"]}}}},
"source_reliability":{"type":"string","maxLength":200},
"invalidation":{"type":"string","minLength":1,"maxLength":1000},
"evidence":{"$ref":"#/$defs/evidence"},
"reasoning":{"type":"string"}},
"$defs":{"evidence":{"type":"array","maxItems":30,"items":{"type":"object","additionalProperties":false,"required":["key","value"],"properties":{"key":{"type":"string"},"value":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"}}}}}}"##;

pub const SUBMIT_STRATEGY_DECISION: &str = r##"{"type":"object","additionalProperties":false,
"required":["decision","invalidation","reasoning"],
"properties":{
"decision":{"enum":["no_action","entry","position_action"]},
"reason":{"type":"string","maxLength":500,"description":"no_action only"},
"proposal":{"type":"object","additionalProperties":false,"description":"entry only",
 "required":["side","entry_method","reference_price","tolerance","stop_price","confidence","rationale","evidence"],
 "properties":{
 "side":{"enum":["buy"]},
 "entry_method":{"enum":["market","limit"]},
 "reference_price":{"type":"string"},
 "tolerance":{"type":"string","description":"above 0, at most 0.05"},
 "stop_price":{"type":"string","description":"above 0, below reference_price"},
 "target_price":{"type":"string","description":"above reference_price; give this or time_exit_candles"},
 "time_exit_candles":{"type":"integer","minimum":1,"maximum":200},
 "confidence":{"enum":["low","medium","high"]},
 "rationale":{"type":"string","minLength":1},
 "evidence":{"$ref":"#/$defs/evidence"},
 "requested_quantity":{"type":"string","description":"only ever shrinks the system-sized quantity"}}},
"action":{"type":"object","additionalProperties":false,"description":"position_action only","required":["kind"],
 "properties":{"kind":{"enum":["hold","adjust_stop","partial_exit","full_exit"]},"new_stop":{"type":"string"},"quantity":{"type":"string"}}},
"chosen_style":{"enum":["trend_following","mean_reversion","breakout"],"description":"discretionary profile only: required there, never otherwise"},
"invalidation":{"type":"string","minLength":1,"maxLength":1000},
"reasoning":{"type":"string"}},
"$defs":{"evidence":{"type":"array","maxItems":30,"items":{"type":"object","additionalProperties":false,"required":["key","value"],"properties":{"key":{"type":"string"},"value":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"}}}}}}"##;

pub const SUBMIT_RISK_VERDICT: &str = r##"{"type":"object","additionalProperties":false,
"required":["verdict","reasons","concerns","invalidation","reasoning"],
"properties":{
"verdict":{"enum":["approve","reduce","veto"]},
"quantity":{"type":"string","description":"required iff verdict = reduce; must be lower than the proposed quantity"},
"reasons":{"type":"array","minItems":1,"items":{"type":"string"}},
"concerns":{"type":"array","items":{"type":"string"}},
"invalidation":{"type":"string","minLength":1,"maxLength":1000},
"reasoning":{"type":"string"}}}"##;

/// The tool schema of `role`.
pub fn schema_for(role: AgentRole) -> &'static str {
    match role {
        AgentRole::MarketAnalyst => SUBMIT_MARKET_ANALYSIS,
        AgentRole::NewsAnalyst => SUBMIT_NEWS_ANALYSIS,
        AgentRole::Strategist => SUBMIT_STRATEGY_DECISION,
        AgentRole::RiskManager => SUBMIT_RISK_VERDICT,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde::Serialize;
    use serde_json::{Value, json};

    use super::*;
    use crate::agents::outputs::{
        DecisionKind, Horizon, KeyLevel, LevelKind, MarketAnalysis, NewsAnalysis, NewsEvent,
        PositionActionInput, RiskOutput, StrategistOutput, TradeProposalInput,
    };
    use crate::agents::roles::{Confidence, EntryMethod, PositionActionKind, VerdictKind, View};
    use crate::agents::strategy_profiles::Style;
    use crate::audit::record::Side;

    fn keys(value: &Value) -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    }

    fn properties(schema: &str) -> BTreeSet<String> {
        let schema: Value = serde_json::from_str(schema).unwrap();
        keys(&schema["properties"])
    }

    fn fields(value: &impl Serialize) -> BTreeSet<String> {
        keys(&serde_json::to_value(value).unwrap())
    }

    fn proposal() -> TradeProposalInput {
        TradeProposalInput {
            side: Side::Buy,
            entry_method: EntryMethod::Market,
            reference_price: "1".into(),
            tolerance: "0.01".into(),
            stop_price: "0.9".into(),
            target_price: None,
            time_exit_candles: None,
            confidence: Confidence::Low,
            rationale: String::new(),
            evidence: vec![],
            requested_quantity: None,
        }
    }

    #[test]
    fn every_schema_is_valid_json_and_names_exactly_its_types_fields() {
        let market = MarketAnalysis {
            view: View::Bullish,
            confidence: Confidence::Low,
            trend: String::new(),
            momentum: String::new(),
            volatility_regime: String::new(),
            key_levels: vec![KeyLevel {
                kind: LevelKind::Support,
                price: "1".into(),
            }],
            invalidation: String::new(),
            evidence: vec![],
            reasoning: String::new(),
        };
        assert_eq!(properties(SUBMIT_MARKET_ANALYSIS), fields(&market));
        let news = NewsAnalysis {
            view: View::NoData,
            confidence: Confidence::Low,
            events: vec![NewsEvent {
                headline_ref: 0,
                direction: View::Neutral,
                horizon: Horizon::Days,
            }],
            source_reliability: String::new(),
            invalidation: String::new(),
            evidence: vec![],
            reasoning: String::new(),
        };
        assert_eq!(properties(SUBMIT_NEWS_ANALYSIS), fields(&news));
        let strategist = StrategistOutput {
            decision: DecisionKind::Entry,
            reason: None,
            proposal: Some(proposal()),
            action: Some(PositionActionInput {
                kind: PositionActionKind::Hold,
                new_stop: None,
                quantity: None,
            }),
            chosen_style: Some(Style::Breakout),
            invalidation: String::new(),
            reasoning: String::new(),
        };
        assert_eq!(properties(SUBMIT_STRATEGY_DECISION), fields(&strategist));
        let schema: Value = serde_json::from_str(SUBMIT_STRATEGY_DECISION).unwrap();
        assert_eq!(
            keys(&schema["properties"]["proposal"]["properties"]),
            fields(&proposal())
        );
        assert_eq!(
            keys(&schema["properties"]["action"]["properties"]),
            fields(&PositionActionInput {
                kind: PositionActionKind::Hold,
                new_stop: None,
                quantity: None
            })
        );
        let risk = RiskOutput {
            verdict: VerdictKind::Approve,
            quantity: None,
            reasons: vec![],
            concerns: vec![],
            invalidation: String::new(),
            reasoning: String::new(),
        };
        assert_eq!(properties(SUBMIT_RISK_VERDICT), fields(&risk));
        let _ = json!(null);
    }
}
