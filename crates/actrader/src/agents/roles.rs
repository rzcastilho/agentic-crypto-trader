//! Closed vocabularies of the agent team (data-model.md §1): roles, model tiers and the enums
//! the agents' structured outputs are built from. Every one is a closed set: an unknown value
//! fails to parse and is therefore a validation failure, never a new meaning.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The four agents of the team (data-model.md §1 `AgentRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    MarketAnalyst,
    NewsAnalyst,
    Strategist,
    RiskManager,
}

impl AgentRole {
    pub const ALL: [AgentRole; 4] = [
        Self::MarketAnalyst,
        Self::NewsAnalyst,
        Self::Strategist,
        Self::RiskManager,
    ];

    /// The name of the role in records, configuration keys and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MarketAnalyst => "market_analyst",
            Self::NewsAnalyst => "news_analyst",
            Self::Strategist => "strategist",
            Self::RiskManager => "risk_manager",
        }
    }

    /// The tier a role uses unless `ai.tier.<role>` says otherwise (research B5): the analysts
    /// are `standard`; the strategist and the Risk Manager are `advanced`.
    pub fn default_tier(self) -> ModelTier {
        match self {
            Self::MarketAnalyst | Self::NewsAnalyst => ModelTier::Standard,
            Self::Strategist | Self::RiskManager => ModelTier::Advanced,
        }
    }

    /// The one tool the role must call to answer (contracts/agent-outputs.md).
    pub fn tool_name(self) -> &'static str {
        match self {
            Self::MarketAnalyst => "submit_market_analysis",
            Self::NewsAnalyst => "submit_news_analysis",
            Self::Strategist => "submit_strategy_decision",
            Self::RiskManager => "submit_risk_verdict",
        }
    }
}

impl fmt::Display for AgentRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How capable (and costly) a model an agent gets (data-model.md §1 `ModelTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Standard,
    Advanced,
}

impl ModelTier {
    pub const ALL: [ModelTier; 2] = [Self::Standard, Self::Advanced];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Advanced => "advanced",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "standard" => Some(Self::Standard),
            "advanced" => Some(Self::Advanced),
            _ => None,
        }
    }
}

impl fmt::Display for ModelTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

impl Confidence {
    /// `medium` or `high`: the bar for a strong disagreement (data-model.md §8).
    pub fn is_at_least_medium(self) -> bool {
        self != Self::Low
    }
}

/// An analyst's directional view. `no_data` is valid for the News Analyst only, and always with
/// `low` confidence (data-model.md §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Bullish,
    Bearish,
    Neutral,
    NoData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryMethod {
    Market,
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Approve,
    Reduce,
    Veto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionActionKind {
    Hold,
    AdjustStop,
    PartialExit,
    FullExit,
}

/// How much an announcement matters, assessed by the system and never by the source (DM-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    None,
    Low,
    High,
}

/// Who vouches for a news item. Only the exchange's own announcements exist in this feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustLevel {
    #[serde(rename = "exchange-official")]
    ExchangeOfficial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsStatus {
    Available,
    Empty,
    Unavailable,
}

/// A structured part of an agent output that must not carry a field this program does not know.
/// Used as the shape of `{key, value}` evidence citations (data-model.md §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceItem {
    pub key: String,
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_serialise_to_their_record_names() {
        for role in AgentRole::ALL {
            let json = serde_json::to_string(&role).unwrap();
            assert_eq!(json, format!("\"{}\"", role.as_str()));
            assert_eq!(serde_json::from_str::<AgentRole>(&json).unwrap(), role);
        }
        assert!(serde_json::from_str::<AgentRole>("\"reviewer\"").is_err());
    }

    #[test]
    fn tier_defaults_follow_research_b5() {
        assert_eq!(AgentRole::MarketAnalyst.default_tier(), ModelTier::Standard);
        assert_eq!(AgentRole::NewsAnalyst.default_tier(), ModelTier::Standard);
        assert_eq!(AgentRole::Strategist.default_tier(), ModelTier::Advanced);
        assert_eq!(AgentRole::RiskManager.default_tier(), ModelTier::Advanced);
        assert_eq!(ModelTier::parse("advanced"), Some(ModelTier::Advanced));
        assert_eq!(ModelTier::parse("premium"), None);
    }

    #[test]
    fn every_role_has_a_distinct_tool() {
        let mut names: Vec<_> = AgentRole::ALL.iter().map(|r| r.tool_name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 4);
    }

    #[test]
    fn closed_sets_reject_unknown_values() {
        assert!(serde_json::from_str::<View>("\"no_data\"").is_ok());
        assert!(serde_json::from_str::<View>("\"sideways\"").is_err());
        assert!(serde_json::from_str::<Confidence>("\"certain\"").is_err());
        assert!(serde_json::from_str::<EntryMethod>("\"stop\"").is_err());
        assert!(serde_json::from_str::<VerdictKind>("\"approve\"").is_ok());
        assert!(serde_json::from_str::<PositionActionKind>("\"adjust_stop\"").is_ok());
        assert!(serde_json::from_str::<Severity>("\"critical\"").is_err());
        assert_eq!(
            serde_json::to_string(&TrustLevel::ExchangeOfficial).unwrap(),
            "\"exchange-official\""
        );
        assert!(serde_json::from_str::<NewsStatus>("\"unavailable\"").is_ok());
    }

    #[test]
    fn evidence_items_reject_extra_fields() {
        assert!(serde_json::from_str::<EvidenceItem>(r#"{"key":"a","value":"b"}"#).is_ok());
        assert!(serde_json::from_str::<EvidenceItem>(r#"{"key":"a","value":"b","x":1}"#).is_err());
    }
}
