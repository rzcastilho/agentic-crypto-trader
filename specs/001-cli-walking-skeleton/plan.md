# Implementation Plan: CLI Walking Skeleton

**Branch**: `001-cli-walking-skeleton` (git: `feature/001-cli-walking-skeleton`) | **Date**: 2026-12-20 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/001-cli-walking-skeleton/spec.md`

## Summary

Deliver the first runnable slice of the product: one executable, `actrader`, with the actions
`start`, `list`, `status`, and `stop`. `start <PAIR> <INTERVAL>` resolves settings through four
layers (built-in defaults → account `config.toml` → named profile → command line), validates
everything (pair form, interval set, paper-only mode, Binance-only exchange, allocation, port,
and the 13 RP-9 limits with bounds and the approval-expiry/interval consistency rule), binds a
loopback-only port, records the Instance in a per-user state directory, serves a read-only
placeholder dashboard page, and prints a startup summary showing every value with its source.
The Instance runs in the foreground as its own OS process; other invocations list, inspect, and
stop it through per-Instance JSON records, a held file lock (liveness and crash detection), and a
stop-request file. Nothing trades.

Technical approach (details and rejected alternatives in [research.md](./research.md)): Rust
1.100.1 / edition 2024 workspace with a single package and a single binary target; `clap` for the
CLI, `tokio` + `axum` for the loopback HTTP page, `toml` + `serde` (`deny_unknown_fields`) for
configuration, `rust_decimal` for allocation and limits, `uuid` v7 identifiers, `time` for UTC
timestamps behind an injected clock, std `File::try_lock` for liveness, atomic owner-only file
writes. No TLS is linked yet (no outbound traffic); `deny.toml` bans OpenSSL/native-tls so later
features must use `rustls`.

**Assumptions taken in planning** (spec left them to planning; no human available):

- Program name `actrader` (spec silent; `act` collides with a common tool) — research R2.
- Exit codes 0/1/2/3 (success / runtime / invalid input / not found) — research R16.
- Configuration format TOML with decimals written as strings; TOML floats rejected — R9.
- Dead-process detection by OS file lock rather than PID probing — R13.
- Stop delivered by a stop-request file polled every 100 ms rather than signals or a socket — R14.
- Linux and macOS only; Windows deferred — R20.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`)

**Primary Dependencies**: `clap` 4 (derive), `tokio` 1, `axum` 0.8, `serde` 1 + `serde_json` 1,
`toml`, `rust_decimal` 1, `uuid` 1 (v7), `time` 0.3, `directories`, `thiserror` 2, `tracing` +
`tracing-subscriber`. Dev: `assert_cmd`, `predicates`, `tempfile`, `proptest`. No TLS crate in
this feature; `rustls` is the mandated stack when outbound TLS arrives (research R5).

**Storage**: Plain files in a per-user location (`ACTRADER_HOME` override): Operator-written
TOML config/profiles; program-written JSON Instance records (`schema_version: 1`, atomic replace,
mode 0600, dirs 0700) plus `.lock` and `.stop` companions (research R8, R12).

**Testing**: `cargo nextest` via `mise run test`; module unit tests + process-level integration
tests in `crates/actrader/tests/` with per-test temporary `ACTRADER_HOME`; `proptest` for
parsing/bounds; fully hermetic (loopback only) (research R17).

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64); one self-contained
executable (research R18, R20).

**Project Type**: Single-binary CLI with an embedded loopback HTTP page.

**Performance Goals**: `start` reaches Running and the page responds within 3 s (SC-002;
expected < 200 ms); `stop` confirms within 1 s typical (100 ms poll), 10 s timeout; `list` over
100 records < 200 ms.

**Constraints**: loopback-only bind; owner-only files; no colour/escape codes in output; JSON
output is a single document on stdout; no `unsafe`; no floats for money; no outbound network;
no system OpenSSL.

**Scale/Scope**: One Operator, one machine, tens of concurrent Instances (SC-005 tests five);
4 subcommands, 18 settings (5 general + 13 limits).

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-research evaluation: PASS. Post-design re-evaluation (after research.md, data-model.md,
contracts/, quickstart.md): PASS, no new deviations.

**I. Reasoning Is Separated from Authority (NON-NEGOTIABLE)**

- [x] No AI model on the order path — N/A in substance: feature has no Model Gateway, no agents, no orders; no AI-provider crate is added.
- [x] Agent output typed and validated; external text never executed — N/A: no agent output or external content is consumed; the only inputs (CLI args, TOML) are parsed into typed structs with `deny_unknown_fields`.
- [x] Executor requires a bound Policy pass; agents lack exchange/secret/fs/network handles — N/A: no Executor or agents exist in this feature.
- [x] Only the Operator changes limits — limits come only from Operator-owned files and the Operator's command line; nothing else writes them (FR-014).

**II. Safety Survives the Process (NON-NEGOTIABLE)**

- [x] Protective stop on every position — N/A: no positions or orders can exist; stop output states none remain (FR-023).
- [x] State persisted before/after every order request; idempotency ids — N/A for orders; the same discipline is applied to lifecycle: every transition persisted atomically before its effect is reported, and identifiers are reserved with `create_new` (R7, R12).
- [x] Missing data fails entries / passes exits — N/A: no entries or exits; validation fails closed (any invalid or unreadable config refuses start).
- [x] No withdrawal/transfer/settings path — no exchange client exists; nothing can request one.

**III. Operator-Owned Hard Limits, Proven by Tests**

- [x] Every rule has passing and failing tests — the 13 RP-9 bounds and the approval-expiry consistency rule are table-driven, each with an in-bounds and an out-of-bounds test (plus both bound edges, inclusive) (data-model §2).
- [x] Policy uses system-computed values; no overrides — N/A: no Policy Engine yet; limits are display-and-validate only.
- [x] Policy Engine pure, no I/O, no clock — N/A: no Policy Engine; the limit validation module is pure (no I/O, no clock) to set the pattern.

**IV. Exact Money and Exchange Neutrality**

- [x] Exact decimals — allocation and all percentage/ratio limits use `rust_decimal`; TOML floats are rejected (R9, R11).
- [x] Exchange behind adapter trait — N/A: no exchange access; `Exchange` is a plain enum value (`binance`); no exchange types or endpoints exist.
- [x] AI/news/notification behind traits — N/A: none used.
- [x] UTC timestamps — all record timestamps are `OffsetDateTime` UTC, RFC 3339 `Z` (R15).

**V. Single Static Rust Binary**

- [x] One workspace, one binary target, embedded assets — `crates/actrader` has exactly one `[[bin]]`; the page is generated in code, no asset files (R1, contracts/dashboard.md).
- [x] rustls only, no system OpenSSL — no TLS linked yet; `deny.toml` bans `openssl`, `openssl-sys`, `native-tls` (R5, R19).
- [x] `#![forbid(unsafe_code)]` — declared in `lib.rs` and `main.rs` plus workspace lint `unsafe_code = "forbid"`; file locking uses std, permissions use std `*Ext` traits (no `libc`).
- [x] CLI contract — no-colour human output, `--json` on list/status, errors on stderr, non-zero exit on failure (contracts/cli.md).

**VI. Test-First, Hermetic, and Deterministic**

- [x] Tests written and seen failing first — tasks will order contract/integration tests before each implementation step.
- [x] Hermetic suite — no external services; integration tests use per-test temp `ACTRADER_HOME` and loopback only.
- [x] Injected time and randomness — `Clock` trait and `IdGenerator` trait injected into lifecycle code (R7, R15).
- [x] Coverage of adapters, rules, transitions — every reachable state transition (data-model §5) and every limit rule has a test; no adapters yet.

**VII. Secrets and Least Privilege**

- [x] Secrets in secret store / redacted — N/A: feature handles no credentials; no option accepts a secret (FR-010), so none can leak into output.
- [x] Refuse withdrawal-enabled credentials — N/A: no live mode, no credentials.
- [x] Dashboard loopback by default; remote needs 2FA etc.; CSRF — binds `127.0.0.1` only; remote access not offered; page is read-only (no state-changing action, so no CSRF surface) (FR-026, FR-027).
- [x] Owner-only files; no telemetry — dirs 0700, files 0600 (R8); no network egress at all.

**VIII. Append-Only Audit and Observability**

- [x] Append-only, tamper-evident trading records — N/A: no trading or Decision Records yet; the Instance record keeps an append-only `transitions` list (hash chaining arrives with the audit-trail feature).
- [x] Orders trace to Decision Records; reproducible analytics — N/A: no orders or analytics.
- [x] Structured `tracing` logs separate from records; three-part errors — `tracing` to stderr, separate from JSON records; every `AppError` renders what happened / what was done / what to do (R16).
- [x] Readable by later versions; migrations — records carry `schema_version: 1`; readers reject unknown higher versions with a clear message (data-model §4).

**IX. Simplicity and Version-1 Scope**

- [x] No out-of-scope features — paper only; backtest/live rejected; no margin/futures/shorting/transfers.
- [x] Abstractions justified — only `Clock` and `IdGenerator` traits (mandated by VI); one package, no speculative crates or exchange/AI traits yet.
- [x] Deviations tracked — none; see Complexity Tracking.

**Technology Stack and Toolchain / Quality Gates**

- [x] mise as single toolchain source — existing `mise.toml` pins Rust 1.100.1, nextest 0.9.154, cargo-deny 0.22.3; all gates via `mise run`.
- [x] `Cargo.lock` committed; `--locked` — first implementation task creates and commits the lockfile; mise tasks already pass `--locked`.
- [x] Gates fmt / clippy -D warnings / nextest / release build — `mise run check`; `mise run deny` with new `deny.toml`.
- [x] Requirement IDs cited — spec cites FR-1.x, FR-14.x, NFR-8.4, NFR-3.2, NFR-3.9, EC-1.2, EC-1.6, DM-2, RP-9.

## Project Structure

### Documentation (this feature)

```text
specs/001-cli-walking-skeleton/
├── spec.md                          # Feature spec (specify + clarify)
├── plan.md                          # This file
├── research.md                      # Phase 0: decisions R1–R20
├── data-model.md                    # Phase 1: types, limits table, record, state machine
├── quickstart.md                    # Phase 1: validation scenarios
├── contracts/
│   ├── cli.md                       # Commands, options, exit codes, output shapes
│   ├── config-file.md               # TOML schema, value syntax, locations
│   ├── dashboard.md                 # HTTP contract of the placeholder page
│   ├── cli-output.schema.json       # JSON Schema for list/status --json
│   └── instance-record.schema.json  # JSON Schema for persisted Instance records
├── checklists/requirements.md       # From specify
└── tasks.md                         # Phase 2 (/speckit-tasks; not created here)
```

### Source Code (repository root)

```text
Cargo.toml                    # NEW: [workspace] members = ["crates/actrader"], resolver 3,
                              #      [workspace.lints.rust] unsafe_code = "forbid"
Cargo.lock                    # NEW: committed
deny.toml                     # NEW: licences, advisories, bans openssl/native-tls
mise.toml                     # EXISTING: toolchain + fmt/lint/test/build/deny/check tasks
crates/
└── actrader/                 # NEW: the single package
    ├── Cargo.toml            # one [lib] + one [[bin]] name = "actrader"
    ├── src/
    │   ├── main.rs           # entry: parse CLI, run, map AppError → stderr + exit code
    │   ├── lib.rs            # #![forbid(unsafe_code)], module wiring
    │   ├── cli.rs            # clap definitions (start/list/status/stop, --json, --limit)
    │   ├── output.rs         # human tables/summary (no colour) and JSON views
    │   ├── error.rs          # AppError (what/done/fix), exit-code mapping
    │   ├── clock.rs          # Clock trait, SystemClock
    │   ├── ids.rs            # IdGenerator trait, UUID v7 generator
    │   ├── paths.rs          # ACTRADER_HOME / directories resolution, 0700/0600 helpers
    │   ├── domain/
    │   │   ├── mod.rs
    │   │   ├── pair.rs       # Pair parsing (BASE/QUOTE)
    │   │   ├── interval.rs   # Interval enum
    │   │   ├── mode.rs       # Mode, Exchange enums
    │   │   └── state.rs      # InstanceState + transition rules
    │   ├── config/
    │   │   ├── mod.rs        # Source, Sourced<T>, ResolvedConfig
    │   │   ├── file.rs       # TOML layer parsing (deny_unknown_fields, float rejection)
    │   │   ├── limits.rs     # RP-9 LimitSpec table, value syntax, bounds
    │   │   └── resolve.rs    # layering + collected validation errors
    │   ├── store.rs          # Instance record I/O: create_new, atomic replace, lock, stop file,
    │   │                     # crash detection, list/sort, schema_version check
    │   ├── instance.rs       # foreground run loop: bind → Starting → Running → stop/signal
    │   └── dashboard.rs      # axum router on 127.0.0.1, HTML render + escaping, headers
    └── tests/
        ├── common/mod.rs     # temp ACTRADER_HOME, spawn start, read summary, raw HTTP GET
        ├── start.rs          # US1 scenarios, summary contents, pinned port, loopback bind
        ├── validation.rs     # US2 rejections, exit codes, no record left behind
        ├── lifecycle.rs      # US3 list/status/stop, JSON schema shape, crash → Failed, signals,
        │                     # five concurrent Instances
        └── config_layers.rs  # US4 four layers, provenance labels, unknown key/profile, bounds
```

**Structure Decision**: Single Cargo workspace at the repository root (alongside the existing
`mise.toml`, `.autonomous.toml`, `specs/`, and `macro-spec/`) with one package in the new
directory `crates/actrader/`, holding one library target and the only binary target. Unit tests
live in their modules; process-level tests live in `crates/actrader/tests/`. Later features add
modules here (or, when justified, library crates under `crates/`) without adding binaries.

## Complexity Tracking

No constitution violations; no deviation requires justification. Recorded planning choices
where a simpler option was rejected:

| Choice | Why Needed | Simpler Alternative Rejected Because |
|---|---|---|
| tokio + axum for a one-page server | Later features need async I/O and the real dashboard; avoids a second HTTP stack | `tiny_http` on threads would be replaced within a few features |
| File lock for liveness instead of PID file | OS releases lock on any process death; immune to PID reuse; no `unsafe`/`libc` | PID + `kill(pid,0)` gives false "alive" on PID reuse and needs `libc` |
| Stop-request file instead of signals | Keeps reason "stopped by operator" distinct from "stopped by signal"; no `libc`; dashboard stays read-only | Sending SIGTERM to stored PID loses the reason and risks PID reuse |
| Host (non-musl) release build in this feature | Pure-Rust deps already make the binary self-contained; macOS cannot be fully static | Adding the musl target now costs toolchain downloads with no feature-001 requirement; deferred to release packaging |
