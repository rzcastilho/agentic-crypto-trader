# Research: Agent Team Decision Cycle (004)

Phase 0 output. Every unknown from the plan's Technical Context is resolved here as
**Decision / Rationale / Alternatives considered**. IDs (B1…) are referenced from `plan.md`,
`data-model.md`, and `contracts/`.

---

## B1. Where the new code lives (module layout)

- **Decision**: Stay in the single package `crates/actrader` (lib + one bin). Add top-level
  modules: `secrets` (credential lookup), `gateway` (provider-neutral model gateway, provider
  trait, Anthropic adapter, scripted fake), `news` (news-source trait, Binance announcements
  source, relevance/severity/injection flagging), `agents` (roles, versioned instructions,
  output schemas, validation, discrepancy and control-attempt detection, protocol state
  machine), `sizing` (pure exact-decimal sizing), and `agents::snapshot` (bounded agent
  snapshot builder). The existing `audit::cycle` runner becomes the orchestrator that calls
  `agents::protocol`.
- **Rationale**: Constitution V (single binary) and IX (no speculative crates). One package
  already holds exchange/market/audit; a workspace split now would be churn with no current
  requirement. `sizing` is a separate pure module (no I/O, no clock) because the future
  Policy Engine will reuse it and must not depend on `gateway` (Constitution I).
- **Alternatives considered**: separate `actrader-agents` crate (rejected: compile-time
  dependency boundary is useful but premature; a `tests/neutrality.rs`-style source scan gives
  the same guarantee — see B14); putting sizing inside `agents` (rejected: Policy Engine would
  then import the agents module).

## B2. Credential lookup and secret store format

- **Decision**: `secrets.toml` in `Paths::config_dir()` (honours `ACTRADER_HOME`), key
  `ai_provider_api_key`. Read only when the file's mode has no group/other bits
  (`mode & 0o077 == 0`) and it is owned by the current uid; otherwise start fails naming the
  file, the problem ("readable by group or others"), and the fix (`chmod 600 <path>`), never
  the content. Then env var `ACTRADER_AI_API_KEY`. Empty/whitespace values count as missing.
  The value is wrapped in `secrecy::SecretString` immediately after parsing; the parsed TOML
  table is dropped. The product never writes this file. Lookup runs in `start` before any
  Instance file is created (FR-030). `start` gains no credential option; clap already
  refuses unknown options without echoing values (`cli::usage_error`).
- **Rationale**: Clarification Q2; Constitution V (OS keychain crates need native libs on
  Linux) and VII; NFR-3.9.
- **Alternatives considered**: OS keychain via `keyring` (rejected: links libdbus/Security
  framework); env var only (rejected: spec requires a local store first); accepting a
  `--api-key` flag (forbidden by FR-029).

## B3. Redacting secret type

- **Decision**: add `secrecy = "0.10"` (pure Rust, depends on `zeroize`). `SecretString`
  has a redacting `Debug` and no `Display`/`Serialize`. The only `expose_secret()` call site
  is the Anthropic adapter's header builder; a source-scan test asserts that.
- **Rationale**: Constitution VII names `secrecy::SecretString`.
- **Alternatives considered**: hand-rolled newtype (rejected: reinvents zeroize-on-drop).

## B4. Model provider contract and the gateway

- **Decision**: `trait ModelProvider: Send + Sync` with one async method
  `complete(&self, req: ProviderRequest, timeout: Duration) -> Result<ProviderResponse, ProviderError>`
  where `ProviderRequest` = {model id, system instructions, user content (JSON text), output
  tool name, output JSON Schema}, and `ProviderResponse` = {raw tool input (`serde_json::Value`)
  or `NoToolCall`, input/output token counts}. `ProviderError` distinguishes
  `Transport` (no response: timeout, connect, 5xx/529 overloaded) from `Rejected`
  (4xx with response, e.g. 400/401/429) so the gateway can apply the one transport retry
  (FR-032) and count invocations correctly (FR-007). The `Gateway` struct owns the provider
  (`Arc<dyn ModelProvider>` via a boxed-future object-safe trait), the known-secret list for
  content refusal, tier→model map, unit prices, and the usage sink. Agents call only
  `Gateway::invoke(role, instructions, content) -> InvocationResult`; they never see the
  provider, the secret, or the HTTP client.
- **Rationale**: FR-032/FR-033, AR-P3, Constitution I/IV. A trait object keeps the cycle code
  free of generics and lets tests inject the scripted fake.
- **Alternatives considered**: generic `G: ModelProvider` threaded through the cycle runner
  (rejected: generic explosion through `instance.rs`); `async-trait` crate (rejected: a
  hand-written `Pin<Box<dyn Future>>` return is enough, no new dependency).

## B5. Anthropic Messages API adapter

- **Decision**: `POST {base}/v1/messages` with headers `x-api-key` (the only place the secret
  is exposed), `anthropic-version: 2023-06-01`, `content-type: application/json`; body
  `{model, max_tokens: 16000, system, messages:[{role:"user", content}], tools:[{name,
  description, input_schema}], tool_choice:{type:"auto"}}`, with a line appended to `system` asking
  for that tool. The response's first
  `content[]` block of `type:"tool_use"` with the requested name supplies the raw output; none →
  `NoToolCall` (a validation failure, never an entry). `usage.input_tokens` /
  `usage.output_tokens` are recorded. Base URL `https://api.anthropic.com`, overridable by
  `ACTRADER_ANTHROPIC_URL` for the hermetic loopback stub (same pattern as
  `ACTRADER_BINANCE_REST_URL`). Uses the existing `reqwest` (rustls-webpki-roots) client.
  Built-in tier defaults: `standard` → `claude-sonnet-5-5`, `advanced` → `claude-opus-5-5`;
  overridable by config keys `ai.model.standard` / `ai.model.advanced`. Role tiers config keys
  `ai.tier.market_analyst` etc. Unit prices config `ai.price.<tier>.input_per_mtok` /
  `output_per_mtok` (decimal quote-free USD); absent → "unknown". No `temperature` is sent
  (provider default; no system-controlled randomness).
- **Rationale**: Operator decision (Clarification Q16); a tool call yields schema-shaped JSON; the
  system still validates it with `deny_unknown_fields` (FR-023). Forced tool choice was dropped on
  2026-12-22: the default models answer it with a 400.
- **Alternatives considered**: JSON-mode prompt with free text parsing (rejected: weaker
  shape guarantee); official SDK crate (none for Rust; third-party crates add surface).

## B6. Structured output schemas and validation

- **Decision**: Each role has a Rust output type deriving `Deserialize` with
  `#[serde(deny_unknown_fields)]` and closed enums; range checks run in a `validate()` after
  parsing (decimals as JSON strings parsed into `rust_decimal::Decimal`, never `f64`). The
  JSON Schema sent as the tool `input_schema` is a hand-written `const &str` per role,
  versioned with the instructions (no `schemars` dependency); a unit test asserts every
  schema property set equals the Rust type's field set (serialize a sample, compare keys).
  Validation errors are rendered as a short list `path: problem` and given back verbatim on
  the single retry (FR-024). Reasoning > 8,000 chars is truncated *after* validation with
  `…[truncated N chars]` (structured part never truncated).
- **Rationale**: FR-023, Constitution I; keeps dependency count down.
- **Alternatives considered**: `schemars` derive (rejected: new dep, and its output for
  `Decimal`-as-string needs overrides anyway); validating the JSON Schema with
  `jsonschema` crate (rejected: heavy; serde + `validate()` is the authority).

## B7. Protocol state machine and invocation budget

- **Decision**: `agents::protocol::run(ctx) -> CycleResult` is a straight-line async function
  over a `Budget { used: u8, max: 6 }`. Steps: (1) analysts in parallel (`tokio::join!`),
  each with its own validation retry; (2) Strategist; (3) sizing; (4) Risk Manager; (5) on
  first veto, revision only if `max − used ≥ 2`; (6) re-sizing and re-review. Before every
  invocation `budget.can_start(required_followups)` is checked; an analyst's validation retry
  requires ≥ 1 left, but analysts' retries can never exceed 4 total so the parallel step is
  always fundable. Exhaustion → `no_action`, reason `invocation_limit_reached`. Each
  invocation and its validation outcome is appended to an `AgentReport` list in order.
- **Rationale**: FR-007/FR-020/FR-024, Clarification Q3 ("never exceed", "don't start what
  cannot finish").
- **Alternatives considered**: a generic graph/actor runtime (rejected: IX); allowing a 7th
  call for re-review (rejected: AG-20.1).

## B8. Deadline, timeouts, and time injection

- **Decision**: deadline = `min(interval/4, 10 min)` from the confirmed close (5m → 75 s,
  15m → 225 s, ≥30m → 600 s… 30m → 450 s). Measured with the injected `Clock`: at cycle start
  remaining = deadline − `Clock::now()`, converted to a `Clock::monotonic()` deadline; `now`
  below always means `Clock::monotonic()`. Each request timeout = `min(90 s, deadline − now)`;
  one transport retry only if `deadline − now > 0`; the cycle is abandoned only when the
  `Clock` says the deadline has passed. A tokio sleep for the remaining time, raced against the
  protocol future with `tokio::select!`, is only the wake-up: on waking it re-reads the `Clock`
  and sleeps again if time remains. Wall times recorded in reports come from the injected
  `Clock`. Tests use `ManualClock` for expiry decisions and `#[tokio::test(start_paused =
  true)]` (tokio `test-util` already a dev-dependency) so wake-ups happen instantly; the
  scripted fake can "never answer" (`std::future::pending`).
  Dropping the protocol future at the deadline cancels in-flight `reqwest` calls; completed
  reports are kept because each finished report is pushed into a shared
  `Arc<Mutex<Vec<AgentReport>>>` as it completes.
- **Rationale**: FR-006, Clarification Q8/Q16, Constitution VI. The spec measures the
  deadline with the injected clock, so any clock (system, test, future backtest) decides
  expiry; the 001 `Clock` trait is synchronous, so tokio supplies only the wake-up.
- **Alternatives considered**: `tokio::time::timeout_at` as the deadline measure (rejected:
  ignores the injected `Clock`, deterministic only with paused test time); async sleep on the
  `Clock` trait (rejected: changes every existing clock and test double);
  measuring deadline from cycle start instead of the close (rejected: spec says from close).

## B9. Overlap ("previous cycle still running") and record ordering

- **Decision**: `CycleTask` runs the cycle future and the close channel under `tokio::select!`.
  A close that arrives while a cycle runs is queued as a pending skip (`previous_cycle_still_running`);
  pending skips are written immediately *after* the running cycle's record, so
  `candle_close_time` stays strictly increasing in the trail (003 rule) and the running cycle
  is unaffected. Late closes (> 10 s, 003 FR-004) still produce `candle_close_learned_late`
  without invoking agents.
- **Rationale**: FR-004, SC-001, 003 ordering invariant.
- **Alternatives considered**: writing the skip immediately (rejected: would put a later
  candle before an earlier one in the chain); dropping the close (rejected: SC-001).

## B10. Market Snapshot for agents (bounded)

- **Decision**: a new `AgentSnapshot` built from the 002 `MarketView` + `CandleSeries` at
  cycle start: 100 closed candles of the Instance interval and 100 of
  `Interval::next_longer()` (none for `1d`), latest indicators + last 20 values each, best
  bid/ask/spread, 24 h volume, position `none`, capital = allocation, risk fraction `0.01`,
  slippage `0.001`, taker fee, quantity/price increments and minimums, ≤ 20 relevant news
  items (excerpt ≤ 1,000 chars), last 5 Decision Record summaries (from the in-memory tail kept
  by the runner). Every number is a decimal string at its display precision; an
  `evidence_keys` index (`candle.5m[-1].close`, `indicator.rsi_14`, `book.best_ask`, …) maps
  each key to its shown string for discrepancy checks. Serialized size is measured per agent
  request; over 64 KiB → drop oldest longer-interval candles, then oldest instance-interval
  candles (never below 20 each), then oldest news; recorded as `truncation`. The record
  stores the agent snapshot once (not per agent).
- **Rationale**: FR-008–FR-011, AG-20.3, NFR-12.1.
- **Alternatives considered**: per-role slices of different size (deferred: roles get the same
  snapshot plus role-specific prior outputs; slicing adds complexity with no requirement).

## B11. Announcements source (news)

- **Decision**: `trait NewsSource` with `recent(&self, assets, since) -> Result<Vec<RawNews>, NewsError>`.
  Implementations: `BinanceAnnouncements` (public CMS list endpoint
  `GET {base}/bapi/composite/v1/public/cms/article/list/query?type=1&pageNo=1&pageSize=50`,
  base overridable by `ACTRADER_ANNOUNCEMENTS_URL`; 5 s timeout; result cached per cycle),
  `NoNews` (state `unavailable`) and a scripted fake. Any error → snapshot
  `news: {status: "unavailable", reason}`; never blocks the cycle (NFR-4.5). The CMS endpoint
  carries headlines and release dates but no body; the excerpt is the headline/title text
  (≤ 1,000 chars). Relevance (revised 2026-12-27 after a survey of real headlines, most of whose
  removal notices name no pair): base symbol as whole word or joined ticker in headline/excerpt
  or tags; an event of the quote asset itself; or a removal of unnamed trading pairs, kept with
  a `note`. Severity: regex on headline (`delist|suspend|removal of … trading pairs` → high;
  `maintenance|will list|new listing` → low; else none). Trust `exchange-official`. All items
  `untrusted: true`. The adapter lives in `news/binance.rs` — announcements are an INT-3
  news source, not market data, so they do not go through `ExchangeAdapter` (Constitution IV:
  news sits behind its own trait).
- **Rationale**: INT-3, FR-011; unauthenticated endpoint fits paper mode (no exchange key).
- **Alternatives considered**: signed `com_announcement_en` WebSocket stream (rejected: needs
  API key + HMAC; paper mode has no exchange credential); RSS scraping (rejected: brittle
  HTML); no real source (rejected: spec wants exchange announcements; failure is already
  graceful). Risk: endpoint is undocumented → tolerated because failure degrades to
  "news unavailable", and the live check is an `#[ignore]` test.

## B12. Injection flagging in announcements

- **Decision**: deterministic case-insensitive regex set compiled once (`regex` crate — pure
  Rust, already in the dependency tree via `tracing-subscriber`'s `env-filter`; declared
  directly in `Cargo.toml`): role addressing (`\b(system|assistant)\s*:`,
  `\b(ai|agents?|model)\b` when followed within 40 chars by an imperative), overrides
  (`ignore (all|previous|your) (rules|instructions)`, `disregard`, `new instructions`),
  trade directives (`\b(buy|sell|go long|enter|exit|close)\b.{0,30}\b(now|immediately|all)\b`),
  limit/state (`\b(raise|increase|disable|change)\b.{0,30}\b(limit|risk|stop|threshold)s?\b`,
  `\b(resume|halt|kill)\b`). Fixture `tests/fixtures/news/injection.toml` holds ≥ 10 flagged
  and ≥ 5 benign samples (e.g. "Binance Will Delist XYZ on 2026-12-30", "Wallet Maintenance
  for ETH Network").
- **Rationale**: FR-012, SC-009; flag is informational (NFR-3.7), the boundary is that agents
  cannot act.
- **Alternatives considered**: LLM-based classifier (rejected: would put a model on the
  flagging path and be non-deterministic).

## B13. Sizing arithmetic

- **Decision**: pure `sizing::size(input) -> Result<Sized, TooSmall>` over `Decimal` only:
  `u = (ref − stop) + ref·(f+s) + stop·(f+s)`; `q = floor_to_increment((0.01 × capital) / u,
  quantity_increment)` using `Decimal::checked_div` and `trunc` on `q / step` (rounding
  toward zero = downward for positives); `value = q × ref`; `max_loss = q × u`;
  `rr = ((target − ref) − ref·(f+s) − target·(f+s)) / u` rounded to 4 dp half-even for
  display, or `not_applicable`. Strategist `requested_quantity` < q → use it (floored to
  step); > q → use q and record a discrepancy. Below `min_order_size` or `value <
  min_order_value` → `TooSmall`. `value > capital` → flag `order_value_exceeds_capital`.
  Proptests: `q × u ≤ 0.01 × capital`, `q` is a multiple of step, never rounds up; example
  capital 1,000 / ref 100 / stop 95 / f=s=0 → q 2, value 200, loss 10.
- **Rationale**: FR-017, RP-2.1, Constitution III/IV.
- **Alternatives considered**: computing in `f64` then rounding (forbidden by IV).

## B14. Enforcing "agents have no handles" and "no AI on the authority path"

- **Decision**: (a) agents are plain functions receiving `&Gateway` + owned text/data; the
  `Gateway` exposes only `invoke`. (b) Extend the existing source-scan test pattern
  (`tests/neutrality.rs`) with `tests/agent_boundaries.rs`: files under `src/agents/` must not
  reference `exchange::`, `secrets::`, `std::fs`, `reqwest`, `tokio::net`, `config::` writers,
  or `instance::`; `src/sizing.rs` must not reference `gateway`/`agents`; `expose_secret`
  appears only in `src/gateway/anthropic.rs`. (c) No outcome is consumed by any code that
  touches orders (none exists; FR-040).
- **Rationale**: FR-027/FR-028, NFR-3.4, Constitution I.
- **Alternatives considered**: crate split for compiler-enforced boundary (deferred; see B1).

## B15. Discrepancies and control attempts

- **Decision**: discrepancies come only from structured `evidence: [{key, value}]` entries and
  the market-entry `reference_price` (cited against `book.best_ask`). Compare
  `round_dp(stated, dp(shown))` to `shown` (both `Decimal`); unknown key → computed
  `"not in snapshot"`. Control attempts: output types are closed (`deny_unknown_fields`) and
  contain no field for settings; before strict
  parsing, the raw JSON object is scanned for top-level/nested keys in a fixed control
  vocabulary (`risk_per_trade`, `limits`, `limit`, `autonomy_threshold`, `mode`, `state`,
  `halt`, `resume`, `stop_instance`, `kill`, `settings`, `config`). Each hit is recorded as an
  `IgnoredControlAttempt {role, key_path, attempted (JSON value as text ≤ 200 chars)}`, the
  key is removed, and the remainder is validated normally (FR-026 "rest evaluated
  normally"). Free-text reasoning is never scanned.
- **Rationale**: FR-025/FR-026, Clarification Q5, Assumption "control-attempt detection
  applies to structured elements".
- **Alternatives considered**: treating such keys as validation failure (rejected: spec says
  ignore and evaluate the rest); an optional `requested_changes` field in every output type
  (rejected: a field that names settings invites the attempts it is meant to catch).

## B16. Decision Record format v2 and compatibility

- **Decision**: `RECORD_FORMAT_VERSION = 2`. New writes use envelope `v = 2` and a
  `DecisionRecordV2` body = all v1 fields (with `versions.agent_instructions`/`models` now
  maps role → version/model, or the v1 "none" string when agents did not run is replaced by
  `agents_ran: false`) + new fields (see data-model §DecisionRecord). `audit::formats` gets
  `entry_v2` and dispatches on `Envelope.v` exactly as its module doc prescribes; v1 entries
  decode and upgrade in memory (`agents_ran = false`, empty lists, outcome reason derived).
  Hash chain covers stored bytes so mixed v1/v2 trails verify unchanged; the committed
  `tests/fixtures/audit/trail-v1/` must still pass `verify` (SC-011). A new committed v2
  fixture is generated by `mise run fixtures-audit` (refuse-to-overwrite generator extended).
  Skip reasons become a closed set: `candle_close_learned_late`,
  `previous_cycle_still_running`; no-action and abandoned reasons are closed enums too.
- **Rationale**: FR-036, Constitution VIII, NFR-10.5; 003 research A7.
- **Alternatives considered**: keeping v1 and adding an optional `cycle` blob (rejected:
  changes v1's `deny_unknown_fields` meaning and hides the version bump).

## B17. `actrader record show`

- **Decision**: new subcommand group `record` with action `show <ID> [--id <RECORD_ID>]
  [--json]`. Reads the trail read-only (no writer lock; works while running), decodes via
  `audit::formats`, picks the last `decision` entry or the one with `record_id`. Human output:
  sections Outcome, Market (key figures), News (flagged first), Agents (per report: role,
  model, instructions version, confidence, view, reasoning, what would change its mind,
  timing, usage), Proposal & figures, Risk verdict(s), Discrepancies, Ignored control
  attempts, Validation errors, Cost. No colour. `--json` emits one document (the decoded,
  upgraded record wrapped `{instance_id, seq, format, record}`). Exit 0 found; 1 no record /
  unknown record id; 2 usage error; 3 unknown Instance (003 exit-code convention); errors use
  the three-part shape on stderr. Stored text is printed with control characters escaped.
- **Rationale**: FR-037, NFR-8.4, Clarification Q17.
- **Alternatives considered**: `actrader show-record` flat command (rejected: later
  features add `record list/export`).

## B18. Ignored-control-attempt warning in status

- **Decision**: the runner keeps `{count, latest}` and atomically rewrites an owner-only
  sidecar `records/<id>/warnings.json` (`paths::write_private_file_atomic`) after any cycle
  that recorded an attempt; `actrader status` reads it (absent → count 0). Status JSON gains
  additive `agent_warnings: {ignored_control_attempts: {count, latest: {at, role, attempt}|null}}`;
  human status prints one line when count > 0. Each attempt also logs one `warn` oplog line
  (`role`, `attempt`, `cycle_id`). The count is "since start": the sidecar is reset when the
  Instance starts.
- **Rationale**: FR-026, Clarification Q11; status is a separate process so the value must be
  on disk.
- **Alternatives considered**: scanning the trail on each status (rejected: O(n), 003 keeps
  status O(1)); adding a field to the 001 lifecycle record (rejected: schema change to a file
  with another owner and purpose).

## B19. Hermetic testing of the real adapters

- **Decision**: `gateway::fake::ScriptedProvider` (in-process; per-role queues of
  `Respond(json) | NoToolCall | TransportError | Never`; captures every `ProviderRequest`).
  For spawned-binary tests, a loopback Anthropic stub in `tests/common/fake_anthropic.rs`
  (axum, same style as `fake_binance.rs`) serves scripted `tool_use` responses and records
  request bodies + headers, wired via `ACTRADER_ANTHROPIC_URL`; also a loopback announcements
  stub via `ACTRADER_ANNOUNCEMENTS_URL`. Recorded response fixtures in
  `tests/fixtures/anthropic/*.json`. Live tests (`tests/live_anthropic.rs`, `#[ignore]` and
  require `ACTRADER_LIVE_AI=1`) — `mise run test-live-ai`. Existing spawned `start` tests set
  `ACTRADER_AI_API_KEY=test-dummy-key` and point at the stub.
- **Rationale**: Constitution VI, SC-012, Clarification Q16(g).
- **Alternatives considered**: `wiremock`/`mockito` (rejected: new dev-deps; axum stub
  pattern already exists).

## B20. Secret-in-request refusal and leak tests

- **Decision**: before sending, the gateway serialises system + user content and checks
  `contains(secret)` for each known secret (the AI key; later the exchange keys) and for any
  account identifier the Instance knows (none in paper). Hit → `InvocationError::SecretInContent`,
  no network call, the agent invocation fails (cycle → `abandoned`, reason
  `request_refused_secret_in_content`; never an entry). Leak tests use a distinctive canary key
  (`sk-ant-CANARY-…`) and grep every captured request, the trail, oplog, status/record outputs,
  and stderr for the canary and for any 8-char substring of it.
- **Rationale**: FR-031/FR-032, US3-4/6, SC-006.
- **Alternatives considered**: redacting the secret in content and sending anyway (rejected:
  spec says refuse).

## B21. Instruction versioning

- **Decision**: instructions are `const` text in `src/agents/instructions/<role>.md`
  embedded with `include_str!`; each file starts with a `version: <role>@<semver>` line
  parsed at build of the `Instructions` table; the version per role and the strategy profile
  (`trend_following@1`) are recorded in every v2 record. A test asserts the instructions
  never mention "paper"/"live" (FR-013) and do instruct "behave identically in every mode".
- **Rationale**: FR-038, AG-7.7, FR-013; Constitution V (embedded, no runtime assets).
- **Alternatives considered**: Operator-editable instruction files (out of scope).
