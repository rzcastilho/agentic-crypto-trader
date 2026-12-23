//! Anthropic Messages API provider (contracts/model-provider.md §3).
//!
//! The one place the credential is read out of its [`SecretString`]: the `x-api-key` header.
//! Error text carries a status, a provider message with the key scrubbed, or a short cause
//! phrase; never a header, the request body, or the URL's query.

use std::time::Duration;

use reqwest::StatusCode;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};

use super::provider::{
    ModelProvider, ProviderError, ProviderFuture, ProviderReply, ProviderRequest, ProviderResponse,
};
use crate::error::AppError;

/// The environment variable that points the adapter at another address (a loopback stub in tests).
pub const URL_VAR: &str = "ACTRADER_ANTHROPIC_URL";
const DEFAULT_URL: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2023-06-01";
/// Room for the tool input and the thinking newer models do first; only what is used is billed.
const MAX_TOKENS: u32 = 16_000;
/// Longest provider message kept in an error.
const MESSAGE_LIMIT: usize = 200;

pub struct AnthropicProvider {
    client: reqwest::Client,
    endpoint: String,
    key: SecretString,
}

impl AnthropicProvider {
    pub fn new(key: SecretString, base_url: Option<&str>) -> Self {
        let base = base_url.unwrap_or(DEFAULT_URL).trim_end_matches('/');
        Self {
            client: reqwest::Client::new(),
            endpoint: format!("{base}/v1/messages"),
            key,
        }
    }

    /// Use `ACTRADER_ANTHROPIC_URL` when set; it must be `https://` or a loopback address.
    pub fn from_env(key: SecretString, url: Option<String>) -> Result<Self, AppError> {
        let url = url.filter(|u| !u.trim().is_empty());
        if let Some(url) = &url {
            check_override(url)?;
        }
        Ok(Self::new(key, url.as_deref()))
    }

    fn request_body(req: &ProviderRequest) -> Value {
        let schema: Value = serde_json::from_str(req.tool_schema).unwrap_or_else(|_| json!({}));
        // Newer models refuse a forced `tool_choice` with a 400, so the call is asked for instead.
        let system = format!(
            "{}\n\nAnswer only by calling the `{}` tool, exactly once.",
            req.system, req.tool_name
        );
        json!({
            "model": req.model,
            "max_tokens": MAX_TOKENS,
            "system": system,
            "messages": [{"role": "user", "content": req.content}],
            "tools": [{
                "name": req.tool_name,
                "description": "Submit your analysis.",
                "input_schema": schema,
            }],
            "tool_choice": {"type": "auto"},
        })
    }

    async fn send(
        &self,
        req: ProviderRequest,
        timeout: Duration,
    ) -> Result<ProviderResponse, ProviderError> {
        let sent = self
            .client
            .post(&self.endpoint)
            .timeout(timeout)
            .header("x-api-key", self.key())
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .body(Self::request_body(&req).to_string())
            .send()
            .await
            .map_err(|e| ProviderError::Transport(describe(&e)))?;
        let status = sent.status();
        let text = sent
            .text()
            .await
            .map_err(|e| ProviderError::Transport(describe(&e)))?;
        if status.is_success() {
            return Ok(parse_success(&text, &req.tool_name));
        }
        if status == StatusCode::REQUEST_TIMEOUT
            || status.is_server_error()
            || status.as_u16() == 529
        {
            return Err(ProviderError::Transport(format!(
                "the provider answered {}",
                status.as_u16()
            )));
        }
        Err(ProviderError::Rejected {
            status: status.as_u16(),
            message: self.scrub(&provider_message(&text)),
        })
    }

    /// The credential, read out here and nowhere else (FR-027: one `expose_secret` site).
    fn key(&self) -> &str {
        self.key.expose_secret()
    }

    /// Remove the credential from text that came back from the provider.
    fn scrub(&self, text: &str) -> String {
        let key = self.key();
        if key.is_empty() {
            return text.to_owned();
        }
        text.replace(key, "[redacted]")
    }
}

impl ModelProvider for AnthropicProvider {
    fn name(&self) -> &'static str {
        crate::config::ai::PROVIDER_ANTHROPIC
    }

    fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_> {
        Box::pin(self.send(req, timeout))
    }

    fn holds_secret_in(&self, text: &str) -> bool {
        let key = self.key();
        !key.is_empty() && text.contains(key)
    }
}

/// A cause phrase for a failed send: never the URL, the headers or the body.
fn describe(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "could not connect"
    } else if error.is_body() || error.is_decode() {
        "the response could not be read"
    } else {
        "the request failed"
    }
    .to_owned()
}

/// `error.message` of an Anthropic error body, or a fixed phrase.
fn provider_message(body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "no message".to_owned());
    message.chars().take(MESSAGE_LIMIT).collect()
}

/// First `tool_use` of the required tool is the reply; a 200 without one, or without a readable
/// body, is [`ProviderReply::NoToolCall`] (a validation failure upstream, never an entry).
fn parse_success(body: &str, tool_name: &str) -> ProviderResponse {
    let none = ProviderResponse {
        reply: ProviderReply::NoToolCall,
        input_units: 0,
        output_units: 0,
    };
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return none;
    };
    let units = |key: &str| value["usage"][key].as_u64().unwrap_or(0);
    let tool_input = value["content"].as_array().and_then(|items| {
        items
            .iter()
            .find(|item| item["type"] == "tool_use" && item["name"].as_str() == Some(tool_name))
    });
    ProviderResponse {
        reply: tool_input.map_or(ProviderReply::NoToolCall, |item| {
            ProviderReply::ToolInput(item["input"].clone())
        }),
        input_units: units("input_tokens"),
        output_units: units("output_tokens"),
    }
}

fn check_override(url: &str) -> Result<(), AppError> {
    let ok = url.starts_with("https://")
        || ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
            url.strip_prefix("http://").is_some_and(|rest| {
                rest.strip_prefix(host)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with([':', '/']))
            })
        });
    if ok {
        return Ok(());
    }
    Err(AppError::invalid(
        format!("the AI provider address in {URL_VAR} cannot be used: not https:// or loopback"),
        "no Instance was started",
        "use an https:// address, or a loopback address (127.0.0.1, ::1, localhost) for a local test server",
    )
    .with_setting("AI provider address", format!("environment variable {URL_VAR}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_use_of_the_required_tool_is_the_reply() {
        let body = r#"{"content":[{"type":"text","text":"hi"},
            {"type":"tool_use","name":"submit_x","input":{"a":1}}],
            "usage":{"input_tokens":12,"output_tokens":3}}"#;
        let r = parse_success(body, "submit_x");
        assert_eq!(r.reply, ProviderReply::ToolInput(json!({"a": 1})));
        assert_eq!((r.input_units, r.output_units), (12, 3));
    }

    #[test]
    fn no_tool_call_and_unparseable_bodies_are_no_tool_call() {
        let r = parse_success(r#"{"content":[{"type":"text","text":"hi"}]}"#, "submit_x");
        assert_eq!(r.reply, ProviderReply::NoToolCall);
        let r = parse_success("<html>", "submit_x");
        assert_eq!(
            (r.reply, r.input_units, r.output_units),
            (ProviderReply::NoToolCall, 0, 0)
        );
    }

    #[test]
    fn override_must_be_https_or_loopback() {
        assert!(check_override("https://example.com").is_ok());
        assert!(check_override("http://127.0.0.1:8080").is_ok());
        assert!(check_override("http://localhost").is_ok());
        assert!(check_override("http://example.com").is_err());
        assert!(check_override("http://127.0.0.1.evil.com").is_err());
    }

    #[test]
    fn provider_text_is_scrubbed_of_the_key() {
        let p = AnthropicProvider::new(SecretString::from("sk-canary".to_owned()), None);
        assert_eq!(p.scrub("bad key sk-canary here"), "bad key [redacted] here");
    }
}
