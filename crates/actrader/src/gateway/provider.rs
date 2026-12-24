//! Provider-neutral model interface (contracts/model-provider.md §1). Adapters (Anthropic, the
//! scripted fake) implement [`ModelProvider`]; nothing outside `gateway` talks to one directly.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// One request to a model. `content` is already allow-listed by the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRequest {
    /// Concrete model id from the tier mapping.
    pub model: String,
    /// Role instructions (versioned, embedded).
    pub system: String,
    /// JSON text: allow-listed snapshot slice and permitted prior outputs.
    pub content: String,
    /// The one tool the model must call, e.g. `submit_market_analysis`.
    pub tool_name: String,
    /// JSON Schema of the role's output (contracts/agent-outputs.md).
    pub tool_schema: &'static str,
}

/// What a model answered with.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderReply {
    /// The raw, unvalidated tool input.
    ToolInput(serde_json::Value),
    /// A response without the required tool call: a validation failure upstream, never an entry.
    NoToolCall,
    /// The provider itself refused the tool input against the schema: also a validation failure.
    /// Holds the fields at fault when known (`evidence[7].value`), never the model's text.
    SchemaMismatch(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderResponse {
    pub reply: ProviderReply,
    pub input_units: u64,
    pub output_units: u64,
}

/// A request that produced no usable response. The text never carries the credential, the request
/// headers or the request body (contracts/model-provider.md §1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// No usable response: timeout, connect error, 5xx or 529. Retryable once.
    Transport(String),
    /// A response was received and refused (4xx). Not retried; abandons the cycle.
    Rejected { status: u16, message: String },
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(why) => write!(f, "the model provider could not be reached: {why}"),
            Self::Rejected { status, message } => {
                write!(
                    f,
                    "the model provider refused the request ({status}): {message}"
                )
            }
        }
    }
}

impl std::error::Error for ProviderError {}

/// A boxed future, so the trait stays object-safe and instances hold `Arc<dyn ModelProvider>`.
pub type ProviderFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ProviderResponse, ProviderError>> + Send + 'a>>;

pub trait ModelProvider: Send + Sync {
    /// The name written into usage records: `anthropic`, `claude_code`, or `scripted`.
    fn name(&self) -> &'static str;

    /// Send one request, waiting at most `timeout`. Returns `Transport` on expiry.
    fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_>;

    /// Whether `text` contains a secret this provider holds (its credential). The gateway asks
    /// before every request and refuses one that does, so a secret never leaves in content
    /// (FR-032). A provider with no secret answers `false`.
    fn holds_secret_in(&self, _text: &str) -> bool {
        false
    }
}
