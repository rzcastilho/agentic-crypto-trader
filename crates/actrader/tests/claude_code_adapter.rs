//! The Claude Code adapter against the stand-in program (feature 008,
//! contracts/claude-code-program.md §1 and §4). Hermetic.

mod common;

use std::time::{Duration, Instant};

use actrader::agents::roles::AgentRole;
use actrader::agents::schemas::SUBMIT_MARKET_ANALYSIS;
use actrader::gateway::claude_code::{ClaudeCodeProvider, ProviderReadiness, start_check};
use actrader::gateway::provider::{ModelProvider, ProviderError, ProviderReply, ProviderRequest};
use common::fake_claude::{FakeClaude, INPUT_UNITS, Scenario, UNITS, all_gone, init_event};
use serde_json::{Value, json};

const SYSTEM: &str = "be the market analyst\nand say so";
const CONTENT: &str = r#"{"snapshot":{"pair":"CONTENT-MARKER"}}"#;

async fn provider(fake: &FakeClaude) -> ClaudeCodeProvider {
    let env = fake.env();
    match start_check(|name| env.get(name).cloned()).await {
        Ok(ProviderReadiness::Ready(program)) => ClaudeCodeProvider::new(program),
        other => panic!("not ready: {other:?}"),
    }
}

fn request() -> ProviderRequest {
    ProviderRequest {
        model: "claude-sonnet-5-5".into(),
        system: SYSTEM.into(),
        content: CONTENT.into(),
        tool_name: "submit_market_analysis".into(),
        tool_schema: SUBMIT_MARKET_ANALYSIS,
    }
}

async fn answer(
    scenario: Scenario,
) -> (
    FakeClaude,
    Result<actrader::gateway::provider::ProviderResponse, ProviderError>,
) {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, scenario);
    let result = provider(&fake)
        .await
        .complete(request(), Duration::from_secs(20))
        .await;
    (fake, result)
}

#[tokio::test]
async fn the_provider_is_named_and_holds_no_secret() {
    let fake = FakeClaude::new();
    let provider = provider(&fake).await;
    assert_eq!(provider.name(), "claude_code");
    assert!(!provider.holds_secret_in("anything"));
}

#[tokio::test]
async fn the_arguments_are_the_contract_and_content_goes_on_stdin_only() {
    let (fake, result) = answer(Scenario::Success(json!({"view": "bullish"}))).await;
    assert!(result.is_ok(), "{result:?}");
    let run = fake.runs().remove(0);
    let system = run.arg("--system-prompt");
    assert!(system.starts_with(SYSTEM), "{system}");
    let expected = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "claude-sonnet-5-5",
        "--system-prompt",
        system,
        "--json-schema",
        SUBMIT_MARKET_ANALYSIS,
        "--tools",
        "",
        "--safe-mode",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-chrome",
        "--no-session-persistence",
    ];
    assert_eq!(run.args, expected);
    assert_eq!(run.stdin, CONTENT);
    assert!(run.args.iter().all(|a| !a.contains("CONTENT-MARKER")));
}

#[tokio::test]
async fn success_is_the_tool_input_with_cached_input_counted() {
    let (_fake, result) = answer(Scenario::Success(json!({"view": "bullish"}))).await;
    let response = result.unwrap();
    assert_eq!(
        response.reply,
        ProviderReply::ToolInput(json!({"view": "bullish"}))
    );
    assert_eq!(
        (response.input_units, response.output_units),
        (INPUT_UNITS, UNITS.3)
    );
}

#[tokio::test]
async fn an_answer_without_a_structured_object_is_no_tool_call_with_units() {
    for scenario in [Scenario::NoStructured, Scenario::NotAnObject] {
        let (_fake, result) = answer(scenario).await;
        let response = result.unwrap();
        assert_eq!(response.reply, ProviderReply::NoToolCall);
        assert_eq!(
            (response.input_units, response.output_units),
            (INPUT_UNITS, UNITS.3)
        );
    }
}

#[tokio::test]
async fn an_answer_refused_by_the_schema_is_a_mismatch_with_units() {
    let (_fake, result) = answer(Scenario::MaxRetries).await;
    let response = result.unwrap();
    assert_eq!(response.reply, ProviderReply::SchemaMismatch(vec![]));
    assert_eq!(
        (response.input_units, response.output_units),
        (INPUT_UNITS, UNITS.3)
    );
}

#[tokio::test]
async fn a_mismatch_names_the_fields_of_the_schema_and_no_other_text() {
    let refused = json!({"type":"result","subtype":"error_max_structured_output_retries",
        "is_error":true,"errors":["Failed to provide valid structured output after 1 attempts \
        — last StructuredOutput error: Output does not match required schema: \
        /evidence/9/value: must match pattern \"^[0-9]+$\", /trend: PROGRAM-TEXT-MARKER, \
        /trend: again, /secret_marker/0: x, /evidence/MARKER: x"]});
    let (_fake, result) = answer(Scenario::Events(vec![init_event(), refused])).await;
    assert_eq!(
        result.unwrap().reply,
        ProviderReply::SchemaMismatch(vec!["evidence[9].value".into(), "trend".into()])
    );
}

#[tokio::test]
async fn no_readable_result_is_a_transport_failure() {
    let other = json!({"type":"result","subtype":"error_during_execution","is_error":false});
    for scenario in [
        Scenario::Garbage,
        Scenario::Crash,
        Scenario::Events(vec![init_event()]),
        Scenario::Events(vec![init_event(), other]),
    ] {
        let (_fake, result) = answer(scenario).await;
        assert_eq!(
            result,
            Err(transport("the Claude Code program gave no readable answer"))
        );
    }
}

fn transport(why: &str) -> ProviderError {
    ProviderError::Transport(why.into())
}

fn rejected(status: u16, message: &str) -> ProviderError {
    ProviderError::Rejected {
        status,
        message: message.into(),
    }
}

/// `subtype = success, is_error = true`, with the status and category when there are any.
fn failed(status: Option<u16>, category: Option<&str>) -> Value {
    let mut result = json!({"type":"result","subtype":"success","is_error":true,
                            "result":"PROGRAM-TEXT-MARKER"});
    if let Some(status) = status {
        result["api_error_status"] = status.into();
    }
    if let Some(category) = category {
        result["error"] = category.into();
    }
    result
}

async fn mapped(events: Vec<Value>) -> ProviderError {
    let mut all = vec![init_event()];
    all.extend(events);
    let (_fake, result) = answer(Scenario::Events(all)).await;
    result.expect_err("a failure")
}

#[tokio::test]
async fn a_reached_limit_is_refused_as_429_however_it_is_reported() {
    let limit = rejected(429, "Claude plan limit reached");
    let category = json!({"type":"assistant","error":"rate_limit","message":{}});
    let event = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}});
    assert_eq!(mapped(vec![failed(None, Some("rate_limit"))]).await, limit);
    assert_eq!(mapped(vec![failed(Some(429), None)]).await, limit);
    assert_eq!(mapped(vec![category, failed(None, None)]).await, limit);
    assert_eq!(mapped(vec![event, failed(None, None)]).await, limit);
    // First match wins: a limit before anything else.
    assert_eq!(
        mapped(vec![failed(Some(401), Some("rate_limit"))]).await,
        limit
    );
}

#[tokio::test]
async fn the_reset_time_is_added_to_the_limit_message_when_given() {
    let event = json!({"type":"rate_limit_event",
        "rate_limit_info":{"status":"rejected","resetsAt":1_800_000_000}});
    assert_eq!(
        mapped(vec![event, failed(Some(429), None)]).await,
        rejected(
            429,
            "Claude plan limit reached; resets 2027-01-15T08:00:00Z"
        )
    );
}

#[tokio::test]
async fn every_other_row_of_the_outcome_table() {
    let account = rejected(
        401,
        "not signed in to Claude Code, or the account cannot be used",
    );
    let billing = rejected(
        402,
        "the Claude account refused the request for billing reasons",
    );
    let model = rejected(
        404,
        "the configured model is not available on this Claude plan",
    );
    let temporary = transport("the Claude service failed temporarily");
    let cases = [
        (None, Some("authentication_failed"), account.clone()),
        (None, Some("oauth_org_not_allowed"), account.clone()),
        (None, Some("account_on_hold"), account.clone()),
        (Some(401), None, account.clone()),
        (Some(403), Some("invalid_request"), account),
        (None, Some("billing_error"), billing),
        (None, Some("model_not_found"), model.clone()),
        (Some(404), None, model),
        (
            None,
            Some("invalid_request"),
            rejected(400, "the request was refused"),
        ),
        (Some(413), None, rejected(413, "the request was refused")),
        (Some(408), None, temporary.clone()),
        (Some(500), Some("server_error"), temporary.clone()),
        (Some(529), Some("overloaded"), temporary.clone()),
        (None, None, temporary),
    ];
    for (status, category, expected) in cases {
        assert_eq!(
            mapped(vec![failed(status, category)]).await,
            expected,
            "{status:?} {category:?}"
        );
    }
}

/// `is_error` is read before `subtype`: an API error arrives as `success`.
#[tokio::test]
async fn an_error_is_never_an_answer() {
    let mut result = failed(Some(429), None);
    result["structured_output"] = json!({"view": "bullish"});
    assert_eq!(
        mapped(vec![result]).await,
        rejected(429, "Claude plan limit reached")
    );
    let mut retries = failed(Some(401), None);
    retries["subtype"] = "error_max_structured_output_retries".into();
    assert!(matches!(
        mapped(vec![retries]).await,
        ProviderError::Rejected { status: 401, .. }
    ));
}

// ---- the process (§5) ----------------------------------------------------------------------

async fn run_shell(
    script: &'static str,
    limit: Duration,
) -> (FakeClaude, Result<(), ProviderError>) {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, Scenario::Shell(script));
    let result = provider(&fake)
        .await
        .complete(request(), limit)
        .await
        .map(|_| ());
    (fake, result)
}

#[tokio::test]
async fn a_timeout_ends_the_whole_process_group_inside_the_limit() {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, Scenario::HangWithGrandchild);
    let provider = provider(&fake).await;
    let began = Instant::now();
    let result = provider.complete(request(), Duration::from_secs(3)).await;
    assert_eq!(result, Err(transport("the request timed out")));
    assert!(began.elapsed() < Duration::from_secs(3));
    assert_eq!(fake.pids().len(), 2);
    assert!(all_gone(&fake.pids()).await);
}

#[tokio::test]
async fn sigterm_comes_a_second_before_the_limit_and_sigkill_at_it() {
    // Notes the signal and carries on: only SIGKILL ends it.
    let (fake, result) = run_shell(
        "echo $$ > \"$run/pid\"\ntrap 'echo term > \"$run/signalled\"' TERM\nwhile :; do sleep 0.1; done\n",
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(result, Err(transport("the request timed out")));
    assert!(fake.dir().join("runs/market_analyst.1/signalled").exists());
    assert!(all_gone(&fake.pids()).await);
}

#[tokio::test]
async fn a_late_answer_is_discarded() {
    let (_fake, result) = run_shell(
        "trap '' TERM\nsleep 1.5\necho '{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[],\"mcp_servers\":[],\"apiKeySource\":\"none\"}'\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"structured_output\":{}}'\n",
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(result, Err(transport("the request timed out")));
}

#[tokio::test]
async fn after_the_result_nothing_is_left_running() {
    // Answers, then neither exits nor lets its grandchild go.
    let began = Instant::now();
    let (fake, result) = run_shell(
        "echo $$ > \"$run/pid\"\nsleep 300 >/dev/null 2>&1 &\necho $! > \"$run/grandchild\"\necho '{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[],\"mcp_servers\":[],\"apiKeySource\":\"none\"}'\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"structured_output\":{}}'\nwait\n",
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(result, Ok(()));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(all_gone(&fake.pids()).await);
}

#[tokio::test]
async fn dropping_the_request_kills_the_group() {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, Scenario::HangWithGrandchild);
    let provider = provider(&fake).await;
    let request = provider.complete(request(), Duration::from_secs(60));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .is_err()
    );
    assert_eq!(fake.pids().len(), 2);
    assert!(all_gone(&fake.pids()).await);
}

#[tokio::test]
async fn a_request_past_its_time_limit_times_out() {
    let fake = FakeClaude::new();
    fake.script(AgentRole::MarketAnalyst, 1, Scenario::Hang);
    let result = provider(&fake)
        .await
        .complete(request(), Duration::from_secs(2))
        .await;
    assert_eq!(
        result,
        Err(ProviderError::Transport("the request timed out".into()))
    );
}

#[tokio::test]
async fn a_program_removed_after_the_start_cannot_be_run() {
    let fake = FakeClaude::new();
    let provider = provider(&fake).await;
    std::fs::remove_file(fake.path()).unwrap();
    let result = provider.complete(request(), Duration::from_secs(5)).await;
    assert_eq!(
        result,
        Err(ProviderError::Transport(
            "the Claude Code program could not be run".into()
        ))
    );
}
