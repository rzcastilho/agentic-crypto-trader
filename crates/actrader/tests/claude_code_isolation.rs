//! What the Claude Code program receives, and what is accepted from it (feature 008 US2,
//! contracts/claude-code-program.md §1–§3; SC-002, SC-003). Hermetic.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::time::{Duration, Instant};

use actrader::agents::roles::AgentRole;
use actrader::agents::schemas::SUBMIT_MARKET_ANALYSIS;
use actrader::gateway::claude_code::{ClaudeCodeProvider, ProviderReadiness, start_check};
use actrader::gateway::provider::{
    ModelProvider, ProviderError, ProviderReply, ProviderRequest, ProviderResponse,
};
use common::fake_claude::{FakeClaude, Scenario, init_event, result_event};
use serde_json::{Value, json};

const MARKER: &str = "SECRET-MARKER-7f3a";

/// Set in actrader's environment, never in the program's.
const FORBIDDEN: [&str; 10] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ACTRADER_AI_API_KEY",
    "ACTRADER_BINANCE_API_KEY",
    "ACTRADER_BINANCE_API_SECRET",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

async fn provider(fake: &FakeClaude, extra: &[(&str, &str)]) -> ClaudeCodeProvider {
    let mut env = fake.env();
    for (name, value) in extra {
        env.insert((*name).to_owned(), OsString::from(value));
    }
    match start_check(|name| env.get(name).cloned()).await {
        Ok(ProviderReadiness::Ready(program)) => ClaudeCodeProvider::new(program),
        other => panic!("not ready: {other:?}"),
    }
}

fn request() -> ProviderRequest {
    ProviderRequest {
        model: "claude-sonnet-5-5".into(),
        system: "be the analyst".into(),
        content: r#"{"snapshot":{"pair":"CONTENT-MARKER"}}"#.into(),
        tool_name: "submit_market_analysis".into(),
        tool_schema: SUBMIT_MARKET_ANALYSIS,
    }
}

async fn ask(fake: &FakeClaude) -> Result<ProviderResponse, ProviderError> {
    provider(fake, &[])
        .await
        .complete(request(), Duration::from_secs(20))
        .await
}

fn scripted(scenario: Scenario) -> FakeClaude {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, scenario);
    fake
}

#[tokio::test]
async fn the_environment_is_the_allow_list_and_no_marker_reaches_the_program() {
    let fake = scripted(Scenario::Success(json!({"view": "bullish"})));
    let mut extra: Vec<(&str, &str)> = FORBIDDEN.iter().map(|n| (*n, MARKER)).collect();
    extra.extend([
        ("LOGNAME", "operator"),
        ("TMPDIR", "/tmp"),
        ("LANG", "C"),
        ("CLAUDE_CONFIG_DIR", "/nonexistent/claude"),
    ]);
    provider(&fake, &extra)
        .await
        .complete(request(), Duration::from_secs(20))
        .await
        .unwrap();
    let run = fake.runs().remove(0);

    let expected: BTreeMap<&str, String> = [
        ("HOME", fake.dir().display().to_string()),
        ("USER", "operator".into()),
        ("LOGNAME", "operator".into()),
        ("PATH", "/usr/bin:/bin".into()),
        ("TMPDIR", "/tmp".into()),
        ("LANG", "C".into()),
        ("CLAUDE_CONFIG_DIR", "/nonexistent/claude".into()),
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1".into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("DISABLE_AUTOUPDATER", "1".into()),
        ("CLAUDE_CODE_MAX_RETRIES", "0".into()),
        ("MAX_STRUCTURED_OUTPUT_RETRIES", "1".into()),
    ]
    .into();
    // The stand-in's own shell adds these.
    let got: BTreeMap<&str, String> = run
        .env
        .iter()
        .filter(|(k, _)| !["PWD", "SHLVL", "_", "OLDPWD"].contains(&k.as_str()))
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    assert_eq!(got, expected);
    assert!(run.args.iter().all(|a| !a.contains(MARKER)));
    assert!(!run.stdin.contains(MARKER));
    assert!(run.env.values().all(|v| !v.contains(MARKER)));
}

#[tokio::test]
async fn content_is_not_in_arguments_and_the_run_is_cut_off_from_the_machine() {
    let fake = scripted(Scenario::Success(json!({})));
    ask(&fake).await.unwrap();
    let run = fake.runs().remove(0);
    assert_eq!(run.cwd, "/");
    assert!(run.args.iter().all(|a| !a.contains("CONTENT-MARKER")));
    assert!(run.stdin.contains("CONTENT-MARKER"));
    for flag in [
        "--safe-mode",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-chrome",
        "--no-session-persistence",
    ] {
        assert!(run.args.iter().any(|a| a == flag), "{flag}");
    }
    assert_eq!(run.arg("--tools"), "");
    assert_eq!(run.arg("--setting-sources"), "");
    assert!(run.args.iter().all(|a| a != "--fallback-model"));
    let system = run.arg("--system-prompt");
    for phrase in [
        "StructuredOutput",
        "exactly once",
        "account",
        "never repeat",
    ] {
        assert!(system.contains(phrase), "{phrase}: {system}");
    }
}

#[tokio::test]
async fn a_run_that_is_not_isolated_is_ended_and_refused() {
    let with = |key: &str, value: Value| {
        let mut init = init_event();
        init[key] = value;
        init
    };
    let done = result_event(json!({"view": "bullish"}));
    let cases = [
        vec![
            with("tools", json!(["StructuredOutput", "Bash"])),
            done.clone(),
        ],
        vec![with("mcp_servers", json!([{"name": "x"}])), done.clone()],
        vec![
            with("apiKeySource", json!("ANTHROPIC_API_KEY")),
            done.clone(),
        ],
        vec![with("apiKeySource", Value::Null), done.clone()],
        vec![with("tools", Value::Null), done.clone()],
        vec![done.clone()],
        vec![done, init_event()],
    ];
    for events in cases {
        let shown = format!("{events:?}");
        let fake = scripted(Scenario::Events(events));
        assert_eq!(
            ask(&fake).await,
            Err(ProviderError::Rejected {
                status: 403,
                message: "the Claude Code program was not isolated".into()
            }),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn a_bad_init_ends_the_program_without_waiting_for_it() {
    let fake = scripted(Scenario::Shell(
        "echo '{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[\"Bash\"],\"mcp_servers\":[],\"apiKeySource\":\"none\"}'\nexec sleep 30\n",
    ));
    let began = Instant::now();
    let result = ask(&fake).await;
    assert!(
        matches!(result, Err(ProviderError::Rejected { status: 403, .. })),
        "{result:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn an_isolated_run_with_no_tools_at_all_is_accepted() {
    let mut init = init_event();
    init["tools"] = json!([]);
    let fake = scripted(Scenario::Events(vec![
        init,
        result_event(json!({"view": "bullish"})),
    ]));
    let response = ask(&fake).await.unwrap();
    assert_eq!(
        response.reply,
        ProviderReply::ToolInput(json!({"view": "bullish"}))
    );
}

#[tokio::test]
async fn output_past_four_mebibytes_is_a_failure() {
    let fake = scripted(Scenario::Shell(
        "echo '{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[],\"mcp_servers\":[],\"apiKeySource\":\"none\"}'\nhead -c 4300000 /dev/zero | tr '\\0' 'a'\necho\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"structured_output\":{}}'\n",
    ));
    assert_eq!(
        ask(&fake).await,
        Err(ProviderError::Transport(
            "the Claude Code program gave no readable answer".into()
        ))
    );
}

#[tokio::test]
async fn program_text_is_never_copied() {
    let text: &'static str = "PROGRAM-TEXT-SECRET-MARKER-7f3a";
    for status in [400, 401, 429, 500] {
        let fake = scripted(Scenario::Error {
            status,
            category: "whatever",
            text,
        });
        let error = ask(&fake).await.unwrap_err();
        assert!(!format!("{error} {error:?}").contains(MARKER), "{error}");
    }
    let fake = scripted(Scenario::Shell(
        "echo SECRET-MARKER-7f3a >&2\necho SECRET-MARKER-7f3a\nexit 1\n",
    ));
    let error = ask(&fake).await.unwrap_err();
    assert!(!format!("{error:?}").contains(MARKER), "{error}");
}

/// Each role's run is given the parts permitted for it and no other (FR-013).
#[tokio::test]
async fn stdin_holds_the_content_as_given_and_nothing_more() {
    let fake = scripted(Scenario::Success(json!({})));
    ask(&fake).await.unwrap();
    let run = fake.runs().remove(0);
    let keys: BTreeSet<String> = serde_json::from_str::<Value>(&run.stdin)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, BTreeSet::from(["snapshot".to_owned()]));
    assert_eq!(run.stdin, request().content);
}
