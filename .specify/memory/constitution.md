# Agentic Crypto Trader Constitution

## Core Principles

### I. Reasoning Is Separated from Authority (NON-NEGOTIABLE)

AI agents reason and propose; deterministic code decides and acts.

- No AI model call MAY sit on the path between "action allowed" and "order sent". The Policy
  Engine, Approval Gate, Executor, Position Monitor, and Account Coordinator MUST NOT depend on
  the Model Gateway module or any AI-provider client crate.
- Agent output MUST be parsed into typed Rust structures (`serde`, `deny_unknown_fields`) and
  validated before use. Free text from an agent or from external content (news, announcements)
  MUST NEVER be executed, evaluated, or interpreted as a command.
- The Executor MUST accept only actions that carry a Policy Engine pass bound to that exact
  action and cycle (NFR-3.6). Agents MUST have no handle to the exchange, the secret store, the
  file system, or the network (NFR-3.4).
- Only the Operator changes risk limits, through the dashboard or configuration (C-5).

Rationale: the worst case of a confused or manipulated agent must be a trade inside all hard
limits (NFR-3.7, AR-P1).

### II. Safety Survives the Process (NON-NEGOTIABLE)

Protection of money MUST NOT depend on this binary staying alive.

- Every open position MUST have a protective stop resting on the exchange for its full quantity,
  confirmed within the placement window; otherwise the position is sold at market and the
  Instance halts (RP-3.1, RP-3.5).
- State MUST be persisted before and after every order request (AR-P5, NFR-4.2). Every order
  operation MUST carry a client-generated idempotency identifier so resumption never duplicates an
  order (NFR-4.7).
- Missing data MUST fail entries and pass exits (RP-1.4). Loss of the AI provider, news, or
  notification channel MUST NEVER cause an entry or block an exit (NFR-4.5).
- No code path MAY request a withdrawal, transfer, or account-settings change (C-4, NFR-3.8).

Rationale: crashes, power loss, and network loss are expected, not exceptional (AR-P2).

### III. Operator-Owned Hard Limits, Proven by Tests

The Policy Engine is pure, deterministic, and exhaustively tested.

- Every rule in `12-risk-policy-and-guardrails.md` MUST have at least one passing and one failing
  automated test case. A change to a rule MUST ship with a corresponding test change in the same
  pull request (NFR-10.4).
- Policy evaluation MUST use values the system computes from exchange data, never values an
  agent states (RP-1.2). One failing rule rejects the action; there are no per-action overrides
  (RP-1.1).
- Policy Engine code MUST perform no I/O and read no clock directly; inputs (including time) are
  passed in. Property-based tests SHOULD cover sizing and rounding invariants.

Rationale: zero guardrail breaches (SM-1) is the product's primary success metric.

### IV. Exact Money and Exchange Neutrality

- Prices, quantities, fees, balances, and P&L MUST use exact decimal types (e.g. `rust_decimal`).
  Binary floating point (`f32`/`f64`) MUST NOT represent money. Rounding MUST respect exchange
  increments and MUST NEVER increase an order beyond a limit (NFR-5.3).
- All exchange access MUST go through the exchange adapter trait (INT-1). No exchange-specific
  type, endpoint, or error MAY appear outside its adapter module (C-2). Binance is the only
  adapter in version 1 (C-1); a new adapter MUST pass the shared conformance suite (INT-1.4).
- The AI provider, news sources, and notification channel each sit behind their own trait
  (AR-P3).
- Timestamps MUST be stored in UTC (NFR-5.4).

### V. Single Static Rust Binary

- The product MUST ship as one self-contained executable built from a Cargo workspace with a
  single binary target. The web dashboard's static assets MUST be embedded in the binary; no
  separate runtime, interpreter, or asset directory MAY be required at run time.
- TLS MUST use a pure-Rust stack (`rustls`); dependencies requiring system OpenSSL or other
  dynamically linked native libraries MUST NOT be added without a recorded justification.
- First-party crates MUST declare `#![forbid(unsafe_code)]`. Any exception requires a written
  justification in the feature's `plan.md` Complexity Tracking table.
- The CLI MUST follow the spec's command contract: human output readable without colour, a
  machine-readable (JSON) option for list and status actions, errors on stderr, and non-zero
  exit codes on failure (NFR-8.4).

Rationale: one artifact to copy onto the always-on machine; nothing to drift at run time.

### VI. Test-First, Hermetic, and Deterministic

- Tests for a behaviour MUST be written and seen to fail before the implementation that makes
  them pass.
- The default test suite MUST be hermetic: no real exchange, AI provider, news, or notification
  calls. These dependencies are replaced by in-process fakes implementing the same traits.
  Tests that hit real services MUST be `#[ignore]` or feature-gated and run only on request.
- Time and randomness MUST be injected (a clock trait and seeded RNG) so backtest, paper, and
  live modes share code and backtests are reproducible from recorded agent outputs (AR §6).
- Every adapter, Policy Engine rule, and order state transition MUST have automated coverage.

### VII. Secrets and Least Privilege

- Credentials MUST live only in the local secret store and process memory (NFR-3.1). They MUST
  be wrapped in a redacting type (e.g. `secrecy::SecretString`) and MUST NEVER appear in logs,
  records, exports, the dashboard, notifications, errors, or AI model requests.
- Live mode MUST refuse a credential that permits withdrawals, wherever the exchange exposes
  that check (C-4).
- The dashboard MUST bind to the loopback interface by default. Remote access MUST require
  two-factor sign-in, encryption, session expiry, and lockout (NFR-3.2). State-changing dashboard
  actions MUST be protected against cross-site request forgery (NFR-3.3).
- Files the product creates MUST be readable and writable only by the Operator's user (NFR-3.9).
  No telemetry is sent by default (NFR-6.2).

### VIII. Append-Only Audit and Observability

- Trading records and Decision Records MUST be append-only and tamper-evident (e.g. hash
  chained); corrections are appended entries, never in-place edits (NFR-5.1, NFR-5.5).
- Every order MUST trace to a complete Decision Record (SM-4). Every analytics figure MUST be
  reproducible from stored orders, fills, and usage records (NFR-5.2).
- Operational logs MUST be structured (`tracing`), levelled, and separate from the audit trail
  (NFR-7.1). Errors shown to the Operator MUST state what happened, what the system did, and
  what the Operator should do (NFR-7.4).
- Records written by one version MUST remain readable by later versions; storage schema changes
  MUST ship with a migration (NFR-10.5).

### IX. Simplicity and Version-1 Scope

- Version 1 is spot, long-only, one pair per Instance, Binance only. Features listed as out of
  scope in `00-overview.md` §5.2 (margin, futures, shorting, arbitrage, HFT, multi-user,
  transfers, tax calculation, native mobile app) MUST NOT be built.
- Abstractions MUST be justified by a current requirement; the only speculative seams allowed are
  those the spec mandates (exchange, AI provider, news, notification traits).
- Any deviation from these principles MUST be recorded in the feature's `plan.md` Complexity
  Tracking table with the simpler alternative that was rejected and why.

## Technology Stack and Toolchain (mise)

- **Language**: Rust, stable channel, edition 2024, built with Cargo.
- **Toolchain management**: [mise](https://mise.jdx.dev) is the single source of truth. A
  committed `mise.toml` at the repository root MUST pin the Rust toolchain version and every
  auxiliary development tool (e.g. `cargo-nextest`, `cargo-deny`) to exact versions.
  Contributors, CI, and automated sessions MUST run tools via mise (`mise exec -- cargo …` or
  `mise run <task>`); global or ad-hoc toolchain installs (`rustup` defaults, `cargo install`
  outside mise, Homebrew) MUST NOT be relied on. Shared commands (build, test, lint, release)
  SHOULD be defined as mise tasks.
- **Dependencies**: `Cargo.lock` MUST be committed, and builds in CI and release MUST use
  `--locked`. A new crate is allowed only when added to `Cargo.toml` and `Cargo.lock` in the
  same pull request that uses it. Licence and advisory checks (`cargo deny check`) SHOULD gate
  merges.
- **Source of requirements**: `macro-spec/agentic-crypto-trader/` is the product specification.
  Feature specs MUST cite the requirement IDs they implement (FR-, NFR-, RP-, INT-, AR-, SM-, C-).
  Spec details override this section's examples; this constitution overrides both on governance.

## Development Workflow and Quality Gates (autonomous pipeline)

- Features are built by [autonomous](https://github.com/rzcastilho/autonomous), which drives the
  Spec Kit loop (`specify → clarify → plan → tasks → analyze → implement → converge`) one feature
  at a time, each in its own git worktree, with one stacked pull request per feature.
- The build environment is declared only in the committed `.autonomous.toml`. Its `[image]`
  table MUST install mise as a toolchain manager driven by the repository's `mise.toml`, and its
  `[[volume]]` entries SHOULD persist mise, Cargo, and `target/` caches. Sessions MUST NOT
  install system packages or toolchains by hand; a missing dependency MUST be reported as
  `## NEEDS HUMAN` in the feature's `spec.md` and fixed by editing `.autonomous.toml` or
  `mise.toml`.
- Every pull request MUST pass, through mise:
  1. `cargo fmt --all --check`
  2. `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
  3. the full hermetic test suite (`cargo nextest run` or `cargo test`) with `--locked`
  4. `cargo build --release --locked` producing the single binary
- `/speckit-analyze` treats any violation of a MUST in this constitution as CRITICAL; a feature
  with an unresolved CRITICAL finding MUST NOT proceed to `implement`.
- Each feature's `plan.md` MUST contain a Constitution Check that lists every principle and states
  compliance or a justified, tracked deviation.
- Changes touching the Policy Engine, Executor, Position Monitor, secret handling, or record
  storage MUST include tests proving the related NON-NEGOTIABLE guarantees still hold.

## Governance

- This constitution supersedes all other practices, templates, and agent instructions for this
  repository. Where a runtime guidance file (e.g. `CLAUDE.md`) conflicts with it, this document
  wins.
- **Amendments** are made by pull request that edits `.specify/memory/constitution.md`, states
  the rationale, bumps the version, and updates any affected templates or docs in the same
  change. Only the Operator approves amendments. The constitution MUST be committed before
  autonomous runs, which refuse an uncommitted or template constitution.
- **Versioning** follows semantic versioning: MAJOR for removing or redefining a principle or
  weakening a NON-NEGOTIABLE guarantee; MINOR for a new principle or section or materially
  expanded guidance; PATCH for clarifications and wording.
- **Compliance review**: every plan runs the Constitution Check; every analyze run checks
  spec, plan, and tasks against the MUSTs above; every review verifies the quality gates.
  Unjustified complexity is rejected.

**Version**: 1.0.0 | **Ratified**: 2026-12-20 | **Last Amended**: 2026-12-20
