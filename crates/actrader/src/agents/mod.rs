//! Agent team: roles, schemas, outputs, containment, snapshot and protocol (feature 004).

pub mod containment;
pub mod outputs;
pub mod protocol;
pub mod roles;
pub mod schemas;
pub mod snapshot;
pub mod strategy_profiles;

use roles::AgentRole;

/// Version of each role's embedded instructions (`<role>@<semver>`); changes whenever the role's
/// instructions or output schema change and is recorded in every v2 record (FR-038).
pub fn instructions_version(role: AgentRole) -> &'static str {
    match role {
        AgentRole::MarketAnalyst => "market_analyst@1.0.3",
        AgentRole::NewsAnalyst => "news_analyst@1.0.1",
        AgentRole::Strategist => "strategist@1.1.0",
        AgentRole::RiskManager => "risk_manager@1.0.0",
    }
}

/// The role's embedded instructions: the same text in every mode (FR-013).
pub fn instructions(role: AgentRole) -> &'static str {
    match role {
        AgentRole::MarketAnalyst => include_str!("instructions/market_analyst.md"),
        AgentRole::NewsAnalyst => include_str!("instructions/news_analyst.md"),
        AgentRole::Strategist => include_str!("instructions/strategist.md"),
        AgentRole::RiskManager => include_str!("instructions/risk_manager.md"),
    }
}
