# Contract: Model provider and gateway (feature 004)

Requirements: FR-032, FR-033, FR-034, INT-2, AR-P3, Constitution I/IV/VI/VII. Research B4, B5,
B19, B20.

## 1. Provider-neutral trait (`crate::gateway::provider`)

```rust
pub struct ProviderRequest {
    pub model: String,            // concrete model id from tier mapping
    pub system: String,           // role instructions (versioned, embedded)
    pub content: String,          // JSON text: allow-listed snapshot slice + permitted prior outputs
    pub tool_name: String,        // e.g. "submit_market_analysis"
    pub tool_schema: &'static str,// JSON Schema of the role's output (contracts/agent-outputs.md)
}

pub enum ProviderReply {
    ToolInput(serde_json::Value), // raw, unvalidated
    NoToolCall,                   // validation failure upstream, never an entry
    SchemaMismatch(Vec<String>),  // refused by the provider against the schema: the fields at fault; same handling
}

pub struct ProviderResponse { pub reply: ProviderReply, pub input_units: u64, pub output_units: u64 }

pub enum ProviderError {
    Transport(String),            // no usable response: timeout, connect, 5xx, 529 → retryable once
    Rejected { status: u16, message: String }, // response received (4xx): not retried, abandons cycle
}

pub trait ModelProvider: Send + Sync {
    fn complete(&self, req: ProviderRequest, timeout: Duration)
        -> Pin<Box<dyn Future<Output = Result<ProviderResponse, ProviderError>> + Send + '_>>;
}
```

Error messages never contain the credential, request headers, or request body.

## 2. Gateway (`crate::gateway::Gateway`) — the only door

`invoke(role, attempt, content_parts) -> Invocation` where `Invocation = { reply | error, usage }`.

Guarantees, each covered by a test:

1. Builds `content` only from the allow-list: role instructions, the `AgentSnapshot` without
   `evidence_keys`, permitted prior outputs (protocol table below), discrepancies/disagreement
   for the Risk Manager, the previous validation error on a retry, veto concerns for a revision.
2. Refuses (no network call) when `system + content` contains any known secret value →
   `InvocationError::SecretInContent`; usage outcome `refused_secret`.
3. Timeout per request = `min(90 s, deadline − now)`; ≤ 1 transport retry, only if time remains.
4. Writes one `ModelUsage` per request attempt (data-model §9), including failures.
5. Never logs request content at any level; oplog gets `role`, `model`, `outcome`, `units`,
   `elapsed_ms` only.

Permitted prior outputs:

| Role | Receives |
|---|---|
| market_analyst | snapshot |
| news_analyst | snapshot (news items with `untrusted`/`instruction_flag` shown) |
| strategist | snapshot, both analyst reports, disagreement, profile `trend_following@1`; on revision also its own vetoed proposal and the veto reasons/concerns |
| risk_manager | sized proposal, both analyst reports, risk state, recent decisions, "no closed trades", discrepancies, disagreement |

## 3. Anthropic adapter (`crate::gateway::anthropic`)

- `POST {ACTRADER_ANTHROPIC_URL or https://api.anthropic.com}/v1/messages`
- Headers: `x-api-key: <secret>` (sole `expose_secret()` site), `anthropic-version: 2023-06-01`,
  `content-type: application/json`.
- Body:

```json
{
  "model": "claude-sonnet-5-5",
  "max_tokens": 16000,
  "system": "<instructions>\n\nAnswer only by calling the `submit_market_analysis` tool, exactly once.",
  "messages": [{"role": "user", "content": "<content JSON text>"}],
  "tools": [{"name": "submit_market_analysis", "description": "Submit your analysis.",
             "input_schema": { /* role schema */ }}],
  "tool_choice": {"type": "auto"}
}
```

- Response mapping: first `content[]` item with `type == "tool_use"` and `name == tool_name` →
  `ToolInput(input)`; none → `NoToolCall`; `usage.input_tokens`/`output_tokens` → units.
  HTTP 200 with unparseable body → `NoToolCall` with usage 0 (counts as an invocation).
  HTTP 408/5xx/529, connect error, timeout → `Transport`. Other 4xx → `Rejected`.
- Tier defaults: `standard → claude-sonnet-5-5`, `advanced → claude-opus-5-5` (config
  `ai.model.*` overrides). Role defaults: analysts `standard`; strategist, risk_manager `advanced`.

## 4. Scripted fake (`crate::gateway::fake::ScriptedProvider`, test + hermetic use)

Per-role FIFO of `Step = Respond(Value, units) | NoToolCall | Transport | Rejected(u16) | Never | Delay(Duration, Box<Step>)`;
captures every `ProviderRequest` (inspectable by tests). Exhausted queue → panic in tests
(script bug, not a silent pass).

## 5. Loopback stub for spawned-binary tests (`tests/common/fake_anthropic.rs`)

axum server on 127.0.0.1:0 implementing `POST /v1/messages` with scripted replies keyed by
`tools[0].name`; records method, headers (to assert `x-api-key` is present only there), and
bodies (to assert no canary/secret/account id). Activated by `ACTRADER_ANTHROPIC_URL`.

## 6. News source trait (`crate::news`)

```rust
pub trait NewsSource: Send + Sync {
    fn recent(&self, since: OffsetDateTime)
        -> Pin<Box<dyn Future<Output = Result<Vec<RawNews>, NewsError>> + Send + '_>>;
}
```

Implementations: `BinanceAnnouncements` (`GET {ACTRADER_ANNOUNCEMENTS_URL or https://www.binance.com}/bapi/composite/v1/public/cms/article/list/query?type=1&pageNo=1&pageSize=50`,
5 s timeout), `NoNews`, `ScriptedNews`. Relevance, severity, trust, and injection flagging
are applied by the snapshot builder, not by the source.
