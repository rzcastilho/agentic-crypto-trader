# Implementation Plan: AI Spend Tracking and Caps

**Branch**: `feature/012-ai-spend-controls` | **Date**: 2026-12-30 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/012-ai-spend-controls/spec.md` (breakdown id 004,
ai-spend-controls).

## Summary

Every model request already produces a `ModelUsage` with a stored exact cost or `"unknown"`
(004/008). This feature turns those records into trustworthy figures and limits. Prices per tier
and a **daily AI spend cap** become 011 settings (configuration layers, `--ai-daily-cap`,
settings page; raising the cap is a loosening needing the 011 confirmation). A new pure `spend`
module computes the **startup estimate** (measured mean of the last 20 full cycles when ≥ 5
exist, else worst case `6 × (65,536 × max input price + 16,000 × max output price) / 1e6`) and
the **proposed cap** `min(ceil2(1.5 × daily), ceil2(5 % × allocation / 30))`; a `SpendLedger`
rebuilt from the trail at start answers per-cycle, per-trade, per-day, 30-day, per-role and
since-start figures with request and unknown counts. A `SpendGuard` in the agent orchestrator
(`agents/protocol.rs`) checks the cap **before every invocation** and after each usage write: when
reached, entry-path invocations stop, any proposal is dropped, an open position gets one
Strategist-only (minimum set) invocation, and later cycles that UTC day run minimum-set only or
are skipped at zero cost. The 30-day **warning (> 2 %)** and **latched halt (> 5 %)** of allocated
capital become new `HaltRule`s in the existing Instance Risk State, so cancellation, banners,
`status` and independence from other halts reuse 005/010 paths; resume is a new 010 control
action with acknowledgement, edge-triggered re-arm. A deterministic **pre-check** allows
**reduced cycles** (Market Analyst only; `neutral` ends, otherwise escalate in-cycle). A
**costs page** (`/costs`, `/api/costs`) and `status` show fees and spend against the caps. Trail
format 8 → 9 with migration-on-read and a fixture. Policy Engine, Approval Gate, Executor and
Position Monitor gain no dependency on the gateway.

**Recorded assumptions (headless; no Operator available)**:

1. **Price changes are not loosenings** (R2). A lower price lets more requests through before the
   cap, but the cap is the bound and the price is a statement of fact about the bill; requiring a
   confirmation would encourage leaving wrong prices. Rejected: classify price decreases as
   loosening.
2. **Measured basis requires known costs**: a full cycle with any unknown-cost request is
   excluded from the 20-cycle mean; with < 5 eligible cycles the worst case is used. Rejected:
   counting unknown as 0 (forbidden by FR-003).
3. **Raising the cap while reached** clears the daily-cap halt at the 011 promotion point (next
   cycle start or candle close), never mid-cycle (spec edge case).
4. **Escalated reduced cycle reuses the Market Analyst answer** already received (no second
   Market Analyst invocation); the invocation bound of 6 counts it once.
5. **Measured history scope**: usage records of earlier runs of the same Instance id in its own
   trail; a new Instance always starts on the worst-case basis.
6. **Resume token validity**: 5 minutes, reusing 009/011 `RAISE_TOKEN_VALIDITY`.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing workspace crates only — `rust_decimal 1` (all money,
percentages), `time 0.3`/`jiff` (UTC days, 720 h window), `tokio 1` (orchestrator, desk actor,
`watch`), `axum 0.8` (costs page, resume routes), `serde`/`serde_json` (trail v9), `clap 4`
(`--ai-daily-cap`), `uuid`, `sha2`, `tracing`. TLS stays `rustls` (`rustls-tls-webpki-roots`);
no OpenSSL. **No new crate.**

**Storage**: append-only hash-chained per-Instance audit trail (JSON lines), format v8 → v9 with
migration-on-read and committed fixture; risk-state sidecar format 2 → 3 (derived cache; trail
authoritative); no other store.

**Testing**: `mise run test` (`cargo nextest run --workspace --all-features --locked`); unit tests
in `src/spend/*`; integration tests `crates/actrader/tests/spend_*.rs` (listed in
`quickstart.md`), extended `audit_fixture.rs`, `agent_budget.rs`, `policy_agent_authority.rs`;
fake provider reporting scripted usage, injected `Clock`; `proptest` for ledger window and
rounding invariants. Hermetic.

**Target Platform**: Linux and macOS (x86_64/aarch64), single static binary, dashboard on
loopback.

**Project Type**: CLI + embedded local web dashboard in one binary (Cargo workspace, one crate
`crates/actrader`).

**Performance Goals**: spend check before an invocation O(log n) over ≤ ~52 k ledger entries
(5 m interval × 30 days × 6); start-up replay of a 30-day trail < 1 s; costs page < 200 ms
locally; SC-008 (find figures within 30 s).

**Constraints**: no AI call on any gate path; Policy Engine pure (spend halts arrive as risk-state
input); exact decimals, rounding for display only (4 dp per-request/cycle, 2 dp totals,
half-up); comparisons `>=` for cap, strict `>` for 2 %/5 %; UTC day by injected clock; minimum
set never blocked; record-before-act for Operator Actions.

**Scale/Scope**: one Instance per process, two tiers, four roles, ≤ 6 invocations/cycle; ~30
FRs; new module `src/spend/` (~5 files), changes in ~15 existing files, ~14 new test files.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

- [x] **I. Reasoning separated from authority** — spend state computed by deterministic code from
  stored usage; `SpendGuard` sits in the orchestrator before the gateway call; Policy Engine,
  Approval Gate, Executor, Position Monitor gain no gateway import (guarded by
  `policy_agent_authority.rs`); pre-check uses only computed values and the typed `View`; agent
  text attempting to change caps/prices is ignored and recorded (004 FR-026).
- [x] **II. Safety survives the process** — minimum set (Strategist alone) is never blocked by any
  spend limit; protective stops untouched; spend halts only fail entries; an unwritable usage
  record stops entries, not exits (FR-028).
- [x] **III. Operator-owned hard limits, proven by tests** — RP-8.1, RP-8.4, RP-8.5 each get pass
  and fail cases including exact boundaries (at cap, 20.00/20.01, 50.00/50.01); thresholds are
  constants, cap changes only by Operator via config/dashboard; halt evaluation takes `now` as
  input.
- [x] **IV. Exact money and exchange neutrality** — `Decimal` for prices, costs, caps,
  percentages; no float; quote asset only, no conversion; UTC timestamps; no exchange types
  touched; provider stays behind the gateway trait.
- [x] **V. Single static Rust binary** — costs page server-rendered, assets embedded in the
  existing `dashboard/assets`; no new crate, rustls unchanged, `#![forbid(unsafe_code)]`
  retained; `status --json` extended per NFR-8.4.
- [x] **VI. Test-first, hermetic, deterministic** — tests per scenario written first against fake
  provider with scripted usage and injected clock (UTC rollover, 720 h window); no network.
- [x] **VII. Secrets and least privilege** — no new secret; resume and settings changes keep CSRF,
  origin and freshness guards; dashboard stays loopback; spend figures contain no credential.
- [x] **VIII. Append-only audit and observability** — prices, caps, warnings, halts, resumes and
  acknowledgements are appended trail entries/Operator Actions; trail v9 ships with
  migration-on-read and fixture; every figure recomputable from usage records; three-part
  Operator errors.
- [x] **IX. Simplicity and version-1 scope** — no account-wide or backtest caps, no notification
  channel, no Reviewer; thresholds not configurable; no new trait (spend module is concrete);
  halts reuse the existing risk-state machinery.

**Post-design re-check (after Phase 1)**: all nine still pass. The design adds two `HaltRule`
variants, one control action, five setting keys, one trail format bump; no deviation needs
Complexity Tracking.

## Project Structure

### Documentation (this feature)

```text
specs/012-ai-spend-controls/
├── plan.md              # This file
├── research.md          # Phase 0: R1–R13 decisions
├── data-model.md        # Phase 1: entities, halts, record blocks
├── quickstart.md        # Phase 1: validation scenarios → test files
├── contracts/
│   ├── cli.md                   # config keys, --ai-daily-cap, startup summary, status/--json
│   ├── dashboard-costs-http.md  # /costs, /api/costs, resume_ai_spend, settings keys
│   └── trail-entries-v9.md      # Decision Record ai_spend block, new entry kinds, actions
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks; not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── src/
│   ├── spend/                    # NEW: pure spend logic, no I/O, clock passed in
│   │   ├── mod.rs                #   constants (WARN_PCT=2, HALT_PCT=5, bounds), Enforcement
│   │   ├── ledger.rs             #   SpendLedger, SpendFigure, trade attribution, replay
│   │   ├── estimate.rs           #   worst case, measured mean, cycles/day, proposal
│   │   ├── guard.rs              #   SpendGuard: may_invoke(Entry|MinimumSet), cap state
│   │   └── precheck.rs           #   PrecheckResult, reduced-cycle verdict
│   ├── agents/protocol.rs        # guard before each run_agent; reduced path; minimum set;
│   │                             #   ended_by_spend_cap; dropped proposal
│   ├── audit/cycle.rs            # CycleRunner: ledger ownership, skip-by-cap, per-cycle
│   │                             #   PriceTable from settings snapshot, assess spend halts
│   ├── audit/record.rs, mod.rs   # ai_spend block, ai_spend_event/skip, RECORD_FORMAT_VERSION 9
│   ├── audit/formats.rs          # v8→v9 migration-on-read
│   ├── audit/operator_action.rs  # AiPriceChange, AiDailyCapChange, ResumeAiSpend
│   ├── audit/trades.rs           # per-trade AI spend, fees for costs page
│   ├── gateway/usage.rs          # comments "USD" → quote asset; PriceTable per cycle
│   ├── config/ai.rs, resolve.rs  # ai.daily_spend_cap, validation, source labels
│   ├── config/settings.rs        # SettingKey::Price(..), SettingKey::DailySpendCap
│   ├── control/{request,desk,consequence,validate}.rs  # ResumeAiSpend; cap-raise confirmation
│   ├── policy/risk_state.rs      # HaltRule::{AiSpendDailyCap, AiSpend30Day}, armed, warning;
│   │                             #   sidecar format 3
│   ├── dashboard/costs_page.rs   # NEW: /costs, /api/costs
│   ├── dashboard/{mod,settings_page,instance_page,risk_panel}.rs  # routes, rows, banners
│   ├── cli.rs, main.rs, output.rs, instance.rs  # --ai-daily-cap, start refusals, summary, status
│   └── lib.rs                    # mod spend
└── tests/
    ├── spend_cost.rs, spend_figures.rs, spend_estimate.rs, spend_start.rs
    ├── spend_daily_cap.rs, spend_30day.rs, spend_resume.rs, spend_reduced.rs
    ├── spend_bounds.rs, spend_costs_page.rs, spend_status.rs, spend_settings.rs
    ├── spend_restart.rs, spend_authority.rs, spend_unwritable.rs
    ├── audit_fixture.rs (v8→v9), fixtures/audit/v8_to_v9/
    └── common/ (fake provider scripted usage helpers)
```

**Structure Decision**: Single Cargo workspace crate `crates/actrader` (existing). Pure spend
logic goes into a new `crates/actrader/src/spend/` module, wired into the existing
`src/agents/protocol.rs` orchestrator, `src/audit/cycle.rs` runner, `src/policy/risk_state.rs`,
`src/control/`, `src/config/` and `src/dashboard/`; tests in `crates/actrader/tests/`. No new
crate or binary.

## Phase 0 / Phase 1 outputs

- [research.md](./research.md) — R1–R13; every unknown resolved.
- [data-model.md](./data-model.md) — PriceSetting, ModelUsage, SpendFigure, SpendLedger,
  DailySpendCap, SpendEstimate, Enforcement, spend halts, CycleMode, PrecheckResult, record
  blocks, Operator Actions, spend events.
- [contracts/](./contracts/) — CLI/config/status, dashboard HTTP, trail v9.
- [quickstart.md](./quickstart.md) — 25 validation scenarios mapped to test files.

## Complexity Tracking

No constitution violations. Design choices with a rejected simpler alternative are recorded in
`research.md` (R2 price classification, R5 in-memory ledger vs sidecar, R6 gate location, R7
halts in risk state) and the Summary's recorded assumptions.

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| None | — | — |
