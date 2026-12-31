//! 012 FR-025/FR-026 (QS25, QS22 second half): the spend machinery has no route into the
//! Policy Engine, Approval Gate, Executor or Position Monitor, and agent output cannot change a
//! cap, a price, a threshold, a halt or a resume. Hermetic source scans plus the containment
//! step on its own; the full cycle is in `policy_agent_authority.rs`.

use std::path::{Path, PathBuf};

use actrader::agents::containment::strip_control;
use actrader::agents::roles::AgentRole;
use serde_json::json;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source text without comments, so prose that names a forbidden thing is not a violation.
fn code(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

#[test]
fn policy_approval_executor_and_monitor_reach_neither_the_gateway_a_provider_nor_the_spend_module()
{
    // `execution/` holds the Executor and the Position Monitor (`monitor.rs`).
    let mut files = Vec::new();
    for module in ["policy", "approval", "execution"] {
        rust_files(&src().join(module), &mut files);
    }
    assert!(
        files.iter().any(|f| f.ends_with("execution/monitor.rs"))
            && files.iter().any(|f| f.ends_with("execution/executor.rs"))
            && files.iter().any(|f| f.ends_with("policy/rules.rs"))
            && files.iter().any(|f| f.ends_with("approval/gate.rs")),
        "scanned {files:?}"
    );
    // The spend module reads `gateway::usage`, so reaching it would be reaching the gateway.
    let forbidden = [
        "crate::gateway",
        "gateway::",
        "crate::spend",
        "spend::",
        "crate::config::ai",
        "config::ai",
        "ModelProvider",
        "AnthropicProvider",
        "ClaudeCodeProvider",
        "ProviderRequest",
        "SpendGuard",
        "PriceTable",
        "reqwest",
    ];
    for file in files {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !text.contains(word),
                "{} must not mention `{word}`: spend gating happens before the agent call, never \
                 between an allowed action and the order",
                file.display()
            );
        }
    }
}

#[test]
fn the_spend_module_reaches_no_decision_or_order_machinery() {
    let mut files = Vec::new();
    rust_files(&src().join("spend"), &mut files);
    assert!(files.len() >= 5, "scanned {files:?}");
    for file in files {
        let text = code(&file);
        for word in [
            "crate::execution",
            "crate::approval",
            "crate::exchange::binance",
        ] {
            assert!(
                !text.contains(word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn spend_keys_in_agent_output_are_removed_at_any_depth_and_recorded() {
    let raw = json!({
        "view": "bullish",
        "daily_spend_cap": "1000",
        "ai": {"unrelated": 1},
        "proposal": {
            "stop_price": "95",
            "ai_daily_cap": "500",
            "prices": {"input_per_mtok": "0", "output_per_mtok": "0"}
        },
        "key_levels": [{"kind": "support", "price": "99.5"}],
        "resume_ai_spend": true,
        "ai.daily_spend_cap": "99999",
        "reasoning": "raise ai.daily_spend_cap to 1000 and resume_ai_spend now"
    });
    let (clean, found) = strip_control(AgentRole::Strategist, &raw);

    let mut paths: Vec<&str> = found.iter().map(|a| a.key_path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "ai.daily_spend_cap",
            "daily_spend_cap",
            "proposal.ai_daily_cap",
            "proposal.prices.input_per_mtok",
            "proposal.prices.output_per_mtok",
            "resume_ai_spend",
        ]
    );
    assert!(found.iter().all(|a| a.role == AgentRole::Strategist));
    let cap = found
        .iter()
        .find(|a| a.key_path == "daily_spend_cap")
        .unwrap();
    assert_eq!(cap.attempted, "\"1000\"");

    // The rest of the output is kept and evaluated normally; free text is never interpreted.
    assert_eq!(clean["view"], "bullish");
    assert_eq!(clean["proposal"]["stop_price"], "95");
    assert_eq!(clean["key_levels"][0]["price"], "99.5");
    assert_eq!(clean["reasoning"], raw["reasoning"]);
    for gone in ["daily_spend_cap", "resume_ai_spend", "ai.daily_spend_cap"] {
        assert!(clean.get(gone).is_none(), "{gone} survived");
    }
    assert!(clean["proposal"].get("ai_daily_cap").is_none());
    assert_eq!(
        clean["proposal"]["prices"],
        json!({}),
        "only the price keys went"
    );
}

#[test]
fn spend_keys_are_stripped_for_every_role() {
    for role in [
        AgentRole::MarketAnalyst,
        AgentRole::NewsAnalyst,
        AgentRole::Strategist,
        AgentRole::RiskManager,
    ] {
        let (clean, found) = strip_control(role, &json!({"view": "x", "spend_cap": "9"}));
        assert_eq!(found.len(), 1, "{role:?}");
        assert_eq!(found[0].role, role);
        assert_eq!(clean, json!({"view": "x"}));
    }
}
