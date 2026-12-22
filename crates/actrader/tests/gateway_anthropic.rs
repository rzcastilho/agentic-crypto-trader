//! US3 (004): the Anthropic adapter against the loopback stub (contracts/model-provider.md §3):
//! request shape, the credential only in `x-api-key`, and the response → error mapping.

mod common;

use std::time::Duration;

use actrader::gateway::anthropic::AnthropicProvider;
use actrader::gateway::provider::{ModelProvider, ProviderError, ProviderReply, ProviderRequest};
use common::fake_anthropic::{FakeAnthropic, tool_use};
use secrecy::SecretString;
use serde_json::json;

const KEY: &str = "sk-ant-canary-42";
const TOOL: &str = "submit_market_analysis";
const T: Duration = Duration::from_secs(5);

fn provider(stub: &FakeAnthropic) -> AnthropicProvider {
    AnthropicProvider::from_env(SecretString::from(KEY.to_owned()), Some(stub.url.clone()))
        .expect("loopback address accepted")
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn request() -> ProviderRequest {
    ProviderRequest {
        model: "claude-sonnet-5-5".into(),
        system: "be the analyst".into(),
        content: r#"{"snapshot":{"pair":"BTC/USDT"}}"#.into(),
        tool_name: TOOL.into(),
        tool_schema: r#"{"type":"object","properties":{"view":{"type":"string"}}}"#,
    }
}

#[test]
fn the_request_has_the_contract_shape_and_the_key_only_in_its_header() {
    let stub = FakeAnthropic::start();
    block_on(async {
        stub.reply(
            TOOL,
            200,
            tool_use(TOOL, &json!({"view": "bullish"}), 120, 30),
        );
        let response = provider(&stub).complete(request(), T).await.unwrap();
        assert_eq!(
            response.reply,
            ProviderReply::ToolInput(json!({"view": "bullish"}))
        );
        assert_eq!((response.input_units, response.output_units), (120, 30));

        let seen = stub.requests();
        assert_eq!(seen.len(), 1);
        let r = &seen[0];
        assert_eq!(r.header("x-api-key"), Some(KEY));
        assert_eq!(r.header("anthropic-version"), Some("2023-06-01"));
        assert_eq!(r.header("content-type"), Some("application/json"));
        let body = r.json();
        assert_eq!(body["model"], "claude-sonnet-5-5");
        assert_eq!(body["max_tokens"], 16_000);
        let system = body["system"].as_str().unwrap();
        assert!(system.starts_with("be the analyst"), "{system}");
        assert!(system.contains(TOOL), "{system}");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], request().content);
        assert_eq!(body["tools"][0]["name"], TOOL);
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["tool_choice"], json!({"type": "auto"}));
        assert!(!r.body.contains(KEY), "the key is in the header only");
    });
}

#[test]
fn a_reply_without_the_tool_call_is_no_tool_call() {
    let stub = FakeAnthropic::start();
    block_on(async {
        stub.reply(
            TOOL,
            200,
            r#"{"content":[{"type":"text","text":"hello"}],"usage":{"input_tokens":9,"output_tokens":4}}"#,
        );
        let response = provider(&stub).complete(request(), T).await.unwrap();
        assert_eq!(response.reply, ProviderReply::NoToolCall);
        assert_eq!((response.input_units, response.output_units), (9, 4));
    });
}

#[test]
fn a_200_with_an_unparseable_body_is_no_tool_call_with_zero_usage() {
    let stub = FakeAnthropic::start();
    block_on(async {
        stub.reply(TOOL, 200, "<html>not json</html>");
        let response = provider(&stub).complete(request(), T).await.unwrap();
        assert_eq!(response.reply, ProviderReply::NoToolCall);
        assert_eq!((response.input_units, response.output_units), (0, 0));
    });
}

#[test]
fn timeouts_and_server_errors_are_transport_and_other_4xx_are_rejected() {
    let stub = FakeAnthropic::start();
    block_on(async {
        let p = provider(&stub);
        for status in [408, 500, 502, 503, 529] {
            stub.reply(TOOL, status, "{}");
            let error = p.complete(request(), T).await.unwrap_err();
            assert!(
                matches!(error, ProviderError::Transport(_)),
                "{status}: {error}"
            );
        }
        for status in [400, 401, 403, 404, 429] {
            stub.reply(
                TOOL,
                status,
                json!({"error": {"message": format!("bad {KEY} request")}}).to_string(),
            );
            match p.complete(request(), T).await.unwrap_err() {
                ProviderError::Rejected {
                    status: got,
                    message,
                } => {
                    assert_eq!(got, status);
                    assert!(!message.contains(KEY), "the key is scrubbed: {message}");
                }
                other => panic!("{status}: {other}"),
            }
        }
    });
}

#[test]
fn an_unreachable_provider_is_transport_and_the_text_carries_no_secret() {
    block_on(async {
        let p = AnthropicProvider::from_env(
            SecretString::from(KEY.to_owned()),
            Some("http://127.0.0.1:1".to_owned()),
        )
        .unwrap();
        let error = p.complete(request(), T).await.unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)));
        let text = error.to_string();
        assert!(!text.contains(KEY) && !text.contains("snapshot"), "{text}");
    });
}

#[test]
fn only_https_or_loopback_addresses_are_accepted() {
    let key = || SecretString::from(KEY.to_owned());
    assert!(AnthropicProvider::from_env(key(), Some("http://api.example.com".into())).is_err());
    assert!(AnthropicProvider::from_env(key(), Some("https://api.example.com".into())).is_ok());
    assert!(AnthropicProvider::from_env(key(), None).is_ok());
}
