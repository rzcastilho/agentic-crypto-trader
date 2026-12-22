# Implementation Plan: Agent Team Decision Cycle

**Branch**: `feature/004-agent-decision-cycle` | **Date**: 2026-12-20 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/004-agent-decision-cycle/spec.md`

## Summary

At every on-time confirmed candle close of a Running Instance, a four-role agent team (Market
Analyst ∥ News and Sentiment Analyst → Strategist → system sizing → Risk Manager, with one
revision after a first veto) produces exactly one outcome — `no_action`, `entry_proposed`
(recorded as a proposal pending the future Policy Engine), `abandoned`, or `skipped` — and the
existing 003 Decision Record (now format v2) holds every agent's structured output, reasoning,
confidence, "what would change my mind", timing, and usage. Nothing an agent produces reaches
an order path or a setting: no Policy Engine, Approval Gate, or Executor exists yet, and the
agents module has no handle to the exchange, secrets, filesystem, or network. The Operator
reads records with the new `actrader record show <ID> [--id] [--json]`.

Technical approach (details in [research.md](./research.md)): new modules in the existing
`actrader` crate — `secrets` (owner-only `secrets.toml` then `ACTRADER_AI_API_KEY`, wrapped in
`secrecy::SecretString`, B2/B3), `gateway` (provider-neutral `ModelProvider` trait, allow-listed
content, secret-in-content refusal, per-request timeout and one transport retry, usage records;
one real adapter for the Anthropic Messages API using forced tool choice, B4/B5/B20), `news`
(news-source trait, Binance public announcements source, relevance/severity/injection flags,
B11/B12), `agents` (embedded versioned instructions, closed output types with
`deny_unknown_fields`, validation + single retry, discrepancy and control-attempt detection,
protocol state machine with a hard 6-invocation budget, B6/B7/B15/B21), `sizing` (pure
exact-decimal RP-2.1 sizing with fees and slippage, B13). `audit::cycle` becomes the
orchestrator with a deadline of `min(interval/4, 10 min)` from the close, overlap detection
via `tokio::select!`, and skip records queued after the running record to keep the chain
ordered (B8/B9). `audit::formats` gains the v2 decoder; v1 trails still verify (B16).
New crates: `secrecy` 0.10 (pulls `zeroize`), `regex` (already in the lockfile). Both pure Rust.

Assumptions recorded (spec ambiguities resolved without a human):

- **Announcements source** is Binance's public, unauthenticated CMS announcement list (B11).
  It is undocumented; any failure degrades to "news unavailable" (NFR-4.5). Rejected: the
  signed announcement WebSocket (needs an exchange API key that paper mode does not have).
- **Deadline** is measured from the confirmed close with the injected `Clock` (spec
  Clarifications): remaining time = deadline − `Clock::now()`, turned into a
  `Clock::monotonic()` deadline; expiry, request timeouts, and the retry decision read only the
  injected `Clock`. A tokio sleep is used only as the wake-up and re-checks the `Clock` before
  abandoning (B8; see Complexity Tracking).
- **Overlap skip ordering**: a close arriving during a running cycle is written as `skipped`
  *after* the running cycle's record so `candle_close_time` stays strictly increasing (B9).
  Rejected: immediate write (breaks 003 ordering invariant).
- **Control attempts** are detected as keys from a fixed control vocabulary in the raw agent
  JSON, removed before strict parsing so the rest is evaluated normally (B15). Rejected:
  failing validation on such keys (spec says "ignored … rest evaluated normally").
- **Status warning persistence** uses an owner-only sidecar `records/<id>/warnings.json`
  (B18). Rejected: trail scan per status (O(n)) and editing the 001 lifecycle record schema.
- **Default model identifiers**: `standard → claude-sonnet-5-5`, `advanced → claude-opus-5-5`
  (Clarification Q16(b)); configurable via `ai.model.*`. Unit prices default to unknown.
- **Exit codes for `record show`**: unknown Instance → 3 (003 convention), no/unknown record → 1.
- **Existing spawned-binary tests** that start Instances now set `ACTRADER_AI_API_KEY` to a
  dummy and point `ACTRADER_ANTHROPIC_URL` at a loopback stub (B19).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing — `tokio`, `reqwest` 0.12 (rustls-tls-webpki-roots, json;
used for Anthropic and announcements), `serde`/`serde_json`, `rust_decimal`, `time`, `clap` 4,
`thiserror`, `tracing`, `tracing-subscriber`, `uuid` v7, `sha2`, `jiff`, `toml`, `axum` (also
for test stubs); new — `secrecy` 0.10 (redacting credential type), `regex` 1 (injection and
severity patterns; already resolved in `Cargo.lock`). No OpenSSL, no C code, no AI SDK crate.

**Storage**: Local owner-only files (003 layout). Trail `records/<id>/trail.jsonl` gains v2
decision entries (envelope `v = 2`); new sidecar `records/<id>/warnings.json` (atomic replace);
read-only Operator file `<config_dir>/secrets.toml`. No other storage.

**Testing**: `cargo nextest` via `mise run test` — hermetic: in-process `ScriptedProvider` and
`ScriptedNews`, `FakeExchange` (002), `ManualClock`, `SequenceIdGenerator`, tokio paused time
for deadlines; spawned-binary tests with loopback Anthropic and announcements stubs
(`ACTRADER_ANTHROPIC_URL`, `ACTRADER_ANNOUNCEMENTS_URL`); `proptest` for sizing invariants;
source-scan boundary tests; committed v1 and mixed v1→v2 trail fixtures; canary-key leak
tests. Live provider test `#[ignore]` + `ACTRADER_LIVE_AI=1` via new `mise run test-live-ai`.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64); Unix permission
modes for the secret store check.

**Project Type**: Single-binary CLI with embedded loopback dashboard (one Cargo workspace,
package `actrader`, lib + one bin).

**Performance Goals**: cycle finishes within `min(25 % × interval, 10 min)` (5m → 75 s);
non-model work per cycle (snapshot build ≤ 64 KiB, validation, sizing, record write) < 200 ms;
at most 6 model calls per cycle; `record show` of the latest record O(trail size) streaming,
< 1 s for a year of 5m records on SSD.

**Constraints**: zero agent-originated orders or setting changes; credential never in
requests/logs/records/outputs; ≤ 6 invocations; exact decimals only; hermetic default suite;
v1 trails remain verifiable; no new native libraries.

**Scale/Scope**: one Instance per process, one pair, ≤ 288 cycles/day (5m); ~10 new source
files (~4–5 k lines incl. tests); 1 new CLI action; record format v1 → v2.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-research gate: PASS. Post-design re-check (after data-model and contracts): PASS, no
unjustified deviation.

- [x] **I. Reasoning separated from authority (NON-NEGOTIABLE)** — Agents only return text
  via `Gateway::invoke`; outputs parsed into closed `deny_unknown_fields` types and validated;
  no Policy Engine/Executor exists and nothing consumes outcomes beyond the record (FR-040);
  `tests/agent_boundaries.rs` forbids `exchange`/`secrets`/`std::fs`/net imports in
  `src/agents` and `gateway` imports in `src/sizing.rs` (B14). Free text is stored/displayed
  only, with control characters escaped on display.
- [x] **II. Safety survives the process (NON-NEGOTIABLE)** — No order path, position, or
  withdrawal code is added; every failure (provider down, timeout, budget, invalid output)
  resolves to no entry (FR-003, NFR-4.5); missing news never blocks a cycle. Stop/idempotency
  rules N/A beyond this: no orders exist in this feature.
- [x] **III. Operator-owned hard limits, proven by tests** — No limit is changed or enforced
  here (Policy Engine later); sizing is pure (no I/O, no clock), uses computed values only,
  and has example + proptest coverage (B13); agent attempts to change limits are ignored and
  recorded (B15).
- [x] **IV. Exact money and exchange neutrality** — All prices/quantities/costs are `Decimal`
  as JSON strings, rounding floor-to-step only; AI provider and news each sit behind their own
  trait (B4, B11); announcements code lives in `news/`, Binance market types stay in
  `exchange/binance`; UTC timestamps.
- [x] **V. Single static Rust binary** — Same single bin target; instructions/schemas embedded
  via `include_str!`/consts; new deps `secrecy`, `regex` pure Rust; rustls via existing
  `reqwest`; `#![forbid(unsafe_code)]` retained; `record show` follows the CLI contract
  (no colour, `--json`, stderr errors, non-zero exits).
- [x] **VI. Test-first, hermetic, deterministic** — Scripted fakes for provider and news,
  loopback stubs for spawned tests, injected `Clock` and tokio paused time, replay test of
  stored outputs → identical figures (US1-7); live tests `#[ignore]` + env-gated.
- [x] **VII. Secrets and least privilege** — Credential only from owner-only `secrets.toml` or
  env, never CLI; `SecretString`; single `expose_secret` site (Anthropic header); gateway
  refuses content containing the secret; canary leak tests over requests, trail, oplog,
  status, stderr (B20); product never writes the secret file. Withdrawal-permission check
  N/A: no exchange credential is used in paper mode.
- [x] **VIII. Append-only audit and observability** — Decision Records stay hash-chained and
  append-only; format v2 with read-side v1 upgrade and fixtures (B16); every exit point
  writes a record (SC-001); oplog gets structured `warn` lines for control attempts and
  per-invocation metadata without content; Operator errors use the three-part shape.
- [x] **IX. Simplicity and version-1 scope** — Spot long-only entries only; no Policy Engine,
  Executor, reduced/out-of-schedule cycles, Lessons, Reviewer, Explainer, spend caps (FR-040);
  only spec-mandated seams (AI provider, news) added; no new crate split.
- [x] **Toolchain (mise)** — No new tools; new task `test-live-ai` in `mise.toml`; `Cargo.lock`
  updated in the same PR as `secrecy`/`regex`; gates `fmt`, `clippy -D warnings`, `nextest
  --locked`, `build --release --locked`, `cargo deny check` (licences: `secrecy`/`zeroize`
  Apache-2.0/MIT, `regex` MIT/Apache-2.0 — already allowed in `deny.toml`).
- [x] **Workflow gates** — Changes touch record storage → tests prove append-only/verify
  guarantees still hold (SC-011 fixtures); secret handling → leak and permission tests.

## Project Structure

### Documentation (this feature)

```text
specs/004-agent-decision-cycle/
├── plan.md              # This file
├── research.md          # Phase 0 (B1–B21)
├── data-model.md        # Phase 1
├── quickstart.md        # Phase 1 validation guide
├── contracts/
│   ├── cli.md               # start/status changes, new `record show`
│   ├── model-provider.md    # provider trait, gateway guarantees, Anthropic wire format, news trait
│   ├── agent-outputs.md     # per-role tool schemas + validation rules
│   └── trail-entry-v2.md    # record format v2 and compatibility
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── Cargo.toml                    # + secrecy, regex
├── src/
│   ├── lib.rs                    # + pub mod secrets, gateway, news, agents, sizing
│   ├── secrets.rs                # NEW: credential lookup (B2)
│   ├── sizing.rs                 # NEW: pure RP-2.1 sizing (B13)
│   ├── gateway/                  # NEW
│   │   ├── mod.rs                # Gateway: allow-list, secret refusal, timeout/retry, usage
│   │   ├── provider.rs           # ModelProvider trait, request/response/error types
│   │   ├── anthropic.rs          # Messages API adapter (sole expose_secret site)
│   │   ├── usage.rs              # ModelUsage, unit prices, cost
│   │   └── fake.rs               # ScriptedProvider
│   ├── news/                     # NEW
│   │   ├── mod.rs                # NewsSource trait, NoNews, ScriptedNews
│   │   ├── binance.rs            # public announcements source
│   │   └── flags.rs              # relevance, severity, injection patterns
│   ├── agents/                   # NEW
│   │   ├── mod.rs
│   │   ├── roles.rs              # AgentRole, tiers, tool names
│   │   ├── instructions/         # <role>.md embedded via include_str!, versioned
│   │   ├── schemas.rs            # tool input schemas (const &str)
│   │   ├── outputs.rs            # typed outputs + validate()
│   │   ├── containment.rs        # control-attempt stripping, discrepancies, disagreement
│   │   ├── snapshot.rs           # bounded AgentSnapshot builder + evidence_keys
│   │   └── protocol.rs           # the cycle state machine + Budget
│   ├── audit/
│   │   ├── mod.rs                # RECORD_FORMAT_VERSION = 2
│   │   ├── record.rs             # DecisionRecordV2, closed reason sets
│   │   ├── formats.rs            # + entry_v2 decoder, v1 upgrade
│   │   ├── cycle.rs              # orchestrator: gate, deadline, overlap queue, protocol call
│   │   ├── verify.rs             # v2 rules
│   │   └── warnings.rs           # NEW: warnings.json sidecar
│   ├── config/                   # + ai.* keys (provider, models, tiers, prices)
│   ├── cli.rs                    # + `record show`
│   ├── output.rs                 # + record rendering (human/JSON), status agent_warnings
│   ├── instance.rs               # credential check before create; wire gateway/news into runner
│   └── main.rs                   # dispatch `record show`
└── tests/
    ├── agent_cycle.rs  agent_sizing.rs  agent_containment.rs  agent_budget.rs
    ├── news_flags.rs  gateway_secrets.rs  secrets_start.rs  record_show.rs
    ├── trail_v2.rs  agent_boundaries.rs  live_anthropic.rs (#[ignore])
    ├── common/fake_anthropic.rs  common/fake_announcements.rs
    └── fixtures/{anthropic/, news/injection.toml, audit/trail-v1-v2/}
mise.toml                          # + task test-live-ai
```

**Structure Decision**: Keep the single-package layout already in the repository
(`crates/actrader/src`, `crates/actrader/tests`, workspace root `Cargo.toml`, `mise.toml`).
New concerns become sibling modules of the existing `audit/`, `market/`, `exchange/`,
`config/` directories inside `crates/actrader/src`; tests follow the existing
`crates/actrader/tests/*.rs` + `tests/common/` + `tests/fixtures/` pattern.

## Phase Outputs

- Phase 0: [research.md](./research.md) — B1–B21; every Technical Context unknown resolved.
- Phase 1: [data-model.md](./data-model.md), [contracts/](./contracts/),
  [quickstart.md](./quickstart.md).

Implementation order hint for `/speckit-tasks` (test-first each step): sizing → secrets →
gateway + fake → outputs/validation/containment → snapshot + news flags → protocol → record v2
+ formats + verify → cycle orchestrator (deadline/overlap) → `record show` + status warnings →
Anthropic adapter + loopback stub → announcements source → update existing start tests.

## Complexity Tracking

No constitution violation requires justification. Recorded design choices with rejected
simpler alternatives:

| Choice | Why Needed | Simpler Alternative Rejected Because |
|---|---|---|
| Object-safe `ModelProvider` with boxed futures | Inject scripted fake and Anthropic adapter without generics through `instance.rs` | Generic parameter threaded through runner/instance: type explosion for no benefit |
| Sidecar `warnings.json` | Status (separate process) must show control-attempt count O(1) | Scanning the trail per status call is O(n); 001 lifecycle record has a different owner |
| Skip records queued behind the running cycle | Preserve strictly increasing `candle_close_time` in the hash chain | Writing skips immediately would break 003's ordering invariant |
| Tokio sleep as deadline wake-up, injected `Clock` as the only judge of expiry | The `Clock` trait (001) has no async sleep; the cycle must still wake when the deadline passes | Adding an async sleep to `Clock` changes every 001–003 clock and test double; using tokio time alone as the deadline measure departs from the spec and Constitution VI time injection (e.g. a future backtest clock) |
| Undocumented Binance announcements endpoint | Spec wants the exchange's own announcements; paper mode has no exchange key | Signed WebSocket stream needs an API key; failure here degrades safely to "news unavailable" |
