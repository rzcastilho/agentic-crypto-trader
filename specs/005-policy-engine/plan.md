# Implementation Plan: Deterministic Policy Engine and Instance Halts

**Branch**: `feature/005-policy-engine` | **Date**: 2026-12-21 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/005-policy-engine/spec.md`

## Summary

Every cycle outcome that would act — an entry proposal or a Position Action (partial/full exit,
stop adjustment) — passes a pure, deterministic Policy Engine before anything later may act on
it. The engine evaluates every applicable rule (23 entry-class rules, 6 reducing-class rules),
using only system-computed figures (it recomputes sizing figures through the existing pure
`sizing` module and fails `figures-consistent` on any mismatch with the 004 proposal). One
failing rule rejects; missing inputs fail entries and pass exits; exposure-reducing actions are
blocked only by exchange constraints the order itself would breach, and stops may only be
tightened. Each evaluation is stored rule by rule (measured values, bound, plain-language
explanation) inside the Decision Record (format v3); an approval bound to (cycle id, SHA-256
digest of the canonical action) exists only after that record is durably appended. An Instance
Risk State (DM-14) is assessed at every candle close and before every entry evaluation; daily
loss ≥ 3 % halts until the 00:00 UTC reset, drawdown ≥ 8 % halts until the Operator runs
`actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`. Halts cancel pending
entries, keep the position's stop, and are recorded as `risk_event` trail entries plus
lifecycle transitions (new Halted → Running). `actrader risk <instance> [--json]` shows limits,
risk state, halts, the latest evaluation, and the three "not covered" statements; `status`
lists active halts.

Technical approach (details in [research.md](./research.md)): new module tree
`crates/actrader/src/policy/` (pure; boundary scan test forbids clock/I/O/AI imports),
orchestration in the existing `audit/cycle.rs`, record format v3 with read-time upgrade of
v1/v2, a new trail entry kind `risk_event`, a `risk_state.json` owner-only sidecar, and a
`resume.request` file delivered like 001's stop request. No new crates.

Assumptions recorded (spec ambiguities resolved without a human):

- **Engine placement**: module inside the existing crate, isolation proven by a source-scan
  test (P1). Rejected: a separate workspace crate (more structure, same guarantee).
- **Evaluation storage**: inside the Decision Record as format v3 (FR-010 says "stored in the
  Decision Record"; one append keeps record-before-act atomic) (P8). Rejected: separate
  `policy` entry after the decision (two appends, inconsistent window).
- **Halts/resume audit**: new envelope kind `risk_event` because halts and resets happen
  independently of any action (P9). Rejected: lifecycle file only (not tamper-evident).
- **Risk state source in this feature**: owner-only sidecar `records/<id>/risk_state.json`
  holding injected position/trade inputs; nothing fills positions in production until 006
  (spec Assumption "No execution yet") (P10). Rejected: rebuilding from trail fills (no fills
  exist yet).
- **Limits**: all 13 RP-9 keys keep their 001 parsing/bounds/display behaviour (no
  regression); the engine reads the 8 keys the spec makes configurable, everything else is a
  `const` (P15). Rejected: refusing the other 5 keys at `start` (breaks 001/004 contracts).
- **Approval lifetime**: in memory, current cycle only, dropped at the next candle close;
  nothing consumes it until 006 (P7).
- **Halted with no position**: candle closes produce a risk assessment (and its `risk_event`s
  if any) but no cycle and no Decision Record (FR-039; P13).
- **`stop-tightens-only`** is the one non-exchange rule that may reject a reducing action —
  the spec mandates it (FR-007, RP-3.4); a loosening stop increases exposure, so it is not an
  exception to RP-1.3.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing only — `rust_decimal` (exact money), `time` (UTC times),
`sha2` (action digest), `serde`/`serde_json` (records, JSON output), `clap` 4 (`risk`,
`resume`), `tokio` (orchestrator only, never in `policy/`), `tracing`, `thiserror`, `uuid` v7,
`reqwest`/`tokio-tungstenite` with rustls (unchanged, exchange/AI only). No new crate; no
OpenSSL or native library.

**Storage**: Local owner-only files (003 layout): `records/<id>/trail.jsonl` gains decision
entries `v = 3` and `risk_event` entries; new sidecars `records/<id>/risk_state.json`
(atomic replace, 0600) and transient `resume.request` in the Instance directory. Lifecycle
file (001) records Halted ⇄ Running transitions with reasons.

**Testing**: `cargo nextest` via `mise run test`, hermetic: table-driven unit tests per rule
(just inside / just beyond / missing), `proptest` (verdict ⇔ all pass; byte-identical
re-evaluation; reducing actions never fail entry-only rules), `CycleRunner` integration tests
with `ScriptedProvider`, `FakeExchange`, manual clock across 00:00 UTC, spawned-binary CLI
tests for `risk`/`resume`/`status`/`record show`, source-scan purity test, committed mixed
v1/v2/v3 trail fixture.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64), single static
binary.

**Project Type**: Single-binary CLI with embedded loopback dashboard (Cargo workspace, package
`actrader`, lib + one bin).

**Performance Goals**: one evaluation < 1 ms (pure arithmetic over ≤ 30 rules and ≤ 100
candles); risk assessment + evaluation + record append adds < 50 ms to a cycle; `actrader
risk` < 1 s (reads sidecar + tail of trail).

**Constraints**: zero guardrail breaches (SM-1); no clock/I/O/randomness/AI inside
`src/policy/`; exact decimals, inclusive bounds on the allowed side, no rounding before
comparison; record before approval; exits never blocked except by order-level exchange
constraints; older trails stay readable and verifiable.

**Scale/Scope**: one Instance per process, one pair, ≤ 288 cycles/day (5m); ~8 new source
files (~3–4 k lines incl. tests); 2 new CLI actions, 2 extended (`status`, `record show`);
record format v2 → v3; one new trail entry kind.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-research gate: PASS. Post-design re-check (after data-model and contracts): PASS, no
unjustified deviation.

- [x] **I. Reasoning separated from authority (NON-NEGOTIABLE)** — `src/policy/` imports no
  `gateway`/`agents`/AI client, directly or indirectly: its `crate::` imports are limited to an
  allowlist (`sizing`, `config::limits`, `domain`) whose own sources are scanned too, and 004's
  `SizedTradeProposal` (which carries agent types) is converted outside `policy/` into the
  plain-decimal `ProposalFigures`; `tests/policy_boundaries.rs` enforces both;
  engine inputs are system-computed (agent-stated figures used only to detect mismatch,
  `figures-consistent`); approvals are bound to cycle + action digest (NFR-3.6); no agent
  output can change limits, halts, or state (FR-033 — risk state is written only by the
  orchestrator and resume handler; `tests/policy_agent_authority.rs` proves it); limits change only via Operator configuration at start.
- [x] **II. Safety survives the process (NON-NEGOTIABLE)** — Missing data fails entries and
  passes exits (FR-005); halts never touch the position's stop and never block exits
  (FR-029); approval issued only after the Decision Record append succeeds (record before
  act); halt/risk state persisted to the sidecar and trail before the Instance proceeds; no
  withdrawal/transfer code. Stop-on-exchange placement and order idempotency: N/A — no orders
  are placed until 006.
- [x] **III. Operator-owned hard limits, proven by tests** — Engine is pure (no I/O, no clock:
  time passed in); every rule has pass, fail, and missing-input tests (FR-037, data-model §7
  table drives them); proptests for verdict/determinism; one failing rule rejects, no override
  API exists.
- [x] **IV. Exact money and exchange neutrality** — All figures `Decimal`, compared exactly;
  sizing recomputation reuses floor-to-increment (never rounds up); engine consumes neutral
  002 types (`BookTop`, `Candle`, `TradingRules`), never `exchange::binance`; timestamps UTC,
  daily reset at 00:00 UTC.
- [x] **V. Single static Rust binary** — Same single bin target; no new dependencies; rustls
  unchanged; `#![forbid(unsafe_code)]` kept in `lib.rs`; `risk`/`resume` follow the CLI
  contract (no colour, `--json` one document, stderr errors, non-zero exits).
- [x] **VI. Test-first, hermetic, deterministic** — Tests listed per rule before
  implementation in tasks; fakes for exchange/provider, injected manual clock across the day
  boundary, no network (SC-009); byte-identical re-evaluation test (SC-005).
- [x] **VII. Secrets and least privilege** — N/A for new secrets: the feature reads no
  credential; new sidecar and request files are created owner-only (0600) with the existing
  `audit::perms` helper; nothing new is exposed on the dashboard.
- [x] **VIII. Append-only audit and observability** — Evaluations live in hash-chained
  Decision Records (v3) and halts/resumes in `risk_event` entries; v1/v2 read through a v3
  view (read-time migration) with a committed mixed fixture; `verify` covers the new kind;
  operational log gets structured `warn`/`error` lines for halts; Operator errors use the
  three-part `error/done/fix` shape.
- [x] **IX. Simplicity and version-1 scope** — Spot, long-only, one position per Instance;
  account-level rules, reconciliation (RP-7.7), spend caps, approval thresholds, auto-close on
  halt, and runtime limit changes are explicitly out (FR-025, FR-031); no trait abstraction
  added (plain functions + data); no new crate split.
- [x] **Toolchain (mise)** — No new tools or tasks needed; gates `fmt`, `clippy -D warnings`,
  `nextest --locked`, `build --release --locked`, `cargo deny check` run via `mise run`;
  `Cargo.lock` unchanged (no new crates).
- [x] **Workflow gates** — Touches the Policy Engine and record storage: tests prove purity,
  exits-never-blocked, approval-after-append, and trail verify/readability of older formats.

## Project Structure

### Documentation (this feature)

```text
specs/005-policy-engine/
├── plan.md              # This file
├── research.md          # Phase 0 (P1–P18)
├── data-model.md        # Phase 1: Action, EvaluationInput, PolicyEvaluation, RuleResult,
│                        #          InstanceRiskState, Halt, rule table, record v3
├── quickstart.md        # Phase 1 validation guide
├── contracts/
│   ├── cli.md                 # `risk`, `resume`, `status` halts, `record show` block
│   ├── policy-evaluation.md   # policy module API, canonical action digest, evaluation JSON
│   └── trail-entries-v3.md    # decision v3, `risk_event` v1, verify compatibility
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── src/
│   ├── lib.rs                    # + pub mod policy
│   ├── policy/                   # NEW — pure: no clock, I/O, randomness, AI
│   │   ├── mod.rs                # evaluate(&EvaluationInput) -> PolicyEvaluation
│   │   ├── input.rs              # Action, ActionClass, EvaluationInput, HealthInputs, PolicyLimits
│   │   ├── rules.rs              # RuleId (fixed order), fixed constants, per-rule checks
│   │   ├── figures.rs            # recompute via crate::sizing; atr14_prior; avg_traded_value_20
│   │   ├── approval.rs           # canonical action digest (sha2), Approval::accepts
│   │   ├── risk_state.rs         # InstanceRiskState, Halt, assess/daily reset/apply_resume/after_cycle
│   │   └── explain.rs            # plain-language explanations, "not covered" statements
│   ├── domain/state.rs           # + Halted -> Running transition
│   ├── audit/
│   │   ├── envelope.rs           # + EntryKind::RiskEvent
│   │   ├── record.rs             # + DecisionRecordV3, RiskEvent entry
│   │   ├── formats.rs            # + v3 decoder; v1/v2 -> v3 upgrade
│   │   ├── verify.rs             # + v3 and risk_event rules
│   │   ├── cycle.rs              # assess risk at close, evaluate, append, issue approval,
│   │   │                         #   halt/resume handling, halted-cycle gating
│   │   └── risk_state_file.rs    # NEW: risk_state.json sidecar (atomic, 0600)
│   ├── config/resolve.rs         # expose the 8 engine limits as PolicyLimits
│   ├── store.rs                  # + resume.request write/read/clear (mirrors stop request)
│   ├── instance.rs               # poll resume request; Halted<->Running via persist_transition
│   ├── cli.rs                    # + `risk`, `resume`
│   ├── output.rs                 # + risk view (human/JSON), status halts, record-show policy block
│   └── main.rs                   # dispatch `risk`, `resume`
└── tests/
    ├── policy_boundaries.rs      # source scan: purity and no-AI dependency
    ├── policy_rules.rs           # per-rule just-inside / just-beyond / missing (entries)
    ├── policy_exits.rs           # reducing actions never blocked (US2)
    ├── policy_halts.rs           # CycleRunner across 00:00 UTC; halts, resume, cancel pending
    ├── policy_approval.rs        # binding, approval only after append, append failure
    ├── policy_cli.rs             # spawned binary: risk, resume, status, record show
    ├── trail_v3.rs               # mixed v1/v2/v3 fixture verifies and reads
    └── fixtures/audit/trail-v1-v2-v3/
```

**Structure Decision**: Keep the single-package layout already in the repository
(`Cargo.toml` workspace root, `crates/actrader/src`, `crates/actrader/tests`, `mise.toml`).
The Policy Engine is a new sibling module directory `crates/actrader/src/policy/` next to the
existing `audit/`, `market/`, `agents/`, `config/`, `domain/`; orchestration changes go into the
existing `crates/actrader/src/audit/cycle.rs`, `instance.rs`, `store.rs`, `cli.rs`,
`output.rs`. Tests follow the existing `crates/actrader/tests/*.rs` + `tests/common/` +
`tests/fixtures/audit/` pattern.

## Phase Outputs

- Phase 0: [research.md](./research.md) — P1–P18; every open question resolved.
- Phase 1: [data-model.md](./data-model.md), [contracts/](./contracts/)
  ([cli.md](./contracts/cli.md), [policy-evaluation.md](./contracts/policy-evaluation.md),
  [trail-entries-v3.md](./contracts/trail-entries-v3.md)), [quickstart.md](./quickstart.md).

Implementation order hint for `/speckit-tasks` (test-first each step): policy input types +
rule table → entry rules (sizing/exposure/stop, then activity, then market/health) → reducing
rules → evaluate + determinism proptests + boundary scan → approval digest → risk state pure
transitions (daily reset, halts, resume, AI streak) → record v3 + `risk_event` + formats/verify
+ fixture → sidecar + resume request file → state machine Halted → Running → cycle
orchestration (assess, evaluate, append, approve, halted gating, cancel pending) → CLI `risk`,
`resume`, `status`, `record show` → confirm 004 sizing uses configured `risk_per_trade`.

## Complexity Tracking

No constitution violation requires justification. Recorded design choices with rejected
simpler alternatives:

| Choice | Why Needed | Simpler Alternative Rejected Because |
|---|---|---|
| Decision Record format v3 (envelope `v = 3`) | FR-010 stores evaluations in the Decision Record; one append keeps record-before-approval atomic | Separate `policy` entry after the decision: two appends and a window with a decision lacking its evaluation |
| New trail entry kind `risk_event` | Halts, daily resets, and resumes occur without an action and must be tamper-evident (VIII) | Lifecycle file only: not hash-chained |
| `risk_state.json` sidecar | Risk state must survive restarts and be readable by `actrader risk` from another process; positions are injected until 006 | Rebuild from trail fills: no fills exist in this feature |
| Policy module + source-scan test instead of separate crate | Purity/no-AI guarantee with minimal structure | Separate crate: second package and shared-type churn for the same guarantee |
| Line-oriented canonical action form for the digest | Stable bytes independent of serde field order across versions | JSON canonicalization (JCS) needs a new crate |
| Updating 001's "Halted never resumes" test | Spec FR-038 adds Halted → Running | Keeping Halted terminal-ish contradicts FR-038 |
