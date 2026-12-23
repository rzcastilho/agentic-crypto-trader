# Implementation Plan: Claude Code as an Opt-In AI Model Provider

**Branch**: `feature/008-claude-code-provider` | **Date**: 2026-12-22 | **Spec**: [spec.md](./spec.md)

## Summary

Add a second `ModelProvider` adapter that answers each agent request by running the installed
`claude` program once, under the Operator's own subscription login, with no tools, no personal
customizations and a cleared environment. The Anthropic API stays the default. Alongside it: a
start check, the provider name in usage records (trail format 5), and an AI availability notice in
`status` and the dashboard for both providers.

**Go/no-go check: passed.** All four role schemas returned structured output with tools disabled in
5–18 s, and 19 s at the maximum snapshot size ([research R0](./research.md)).

## Operator decision: account email (closed)

Claude Code adds the Operator's account email to every request, and no working switch to stop it
was found ([research R4](./research.md)). The Operator accepted this for the Claude Code provider
and the account email only. [spec.md](./spec.md) records the exception to 004 FR-032, FR-2.2,
INT-2 and AG-7.6.

## Technical Context

**Language/Version**: Rust 1.100.1, edition 2024 (pinned in `mise.toml`)

**Primary Dependencies**: existing crates. `tokio` gains features `process` and `io-util`; `rustix`
1.1 (`process` feature) becomes a direct dependency and is already in `Cargo.lock`. External
program, only when opted in: Claude Code ≥ 2.1.356.

**Storage**: trail decision format 5; new sidecar `records/<id>/ai_availability.json`

**Testing**: `cargo nextest` via mise; a shell stand-in for the program; opt-in live test

**Target Platform**: macOS and Linux. The program was probed on macOS only.

**Project Type**: single-binary CLI with an embedded loopback dashboard

**Performance Goals**: each request ≤ 90 s including program start; failed start check < 15 s

**Constraints**: no API key use or fallback; request content never in arguments, logs or errors; no
process left after timeout, completion or stop; default provider unchanged

**Scale/Scope**: at most 2 program processes at once per Instance; about 3 new source files

## Constitution Check

*Checked before research and again after design: pass, with one tracked deviation (V) and the accepted
account email exception above, which concerns product and spec rules rather than a constitution rule.*

| Principle | Status | How |
|---|---|---|
| I. Reasoning separated from authority | Pass | The adapter sits behind the gateway. Tools are disabled and checked on every request. Answers pass the existing typed validation. Policy, execution and monitoring code is untouched. |
| II. Safety survives the process | Pass | Every failure maps to the existing abandon or no-action paths. Tests hold an open position through each failure and check its exit. |
| III. Operator-owned hard limits | Pass | No rule or limit changes. |
| IV. Exact money, neutral traits | Pass | Costs stay `Decimal`. Claude Code details stay in one module behind the provider trait. Times are UTC. |
| V. Single static Rust binary | **Deviation** | An external program is needed at run time when opted in. See Complexity Tracking. No `unsafe`, no new native library. |
| VI. Test-first, hermetic | Pass | Stand-in program by default; the real one only in an `#[ignore]` test. Clock injected. |
| VII. Secrets and least privilege | Pass | Cleared environment with an allow-list; the login is never read; fixed error phrases; owner-only sidecar. |
| VIII. Append-only audit | Pass | Format 5 is added; stored bytes are untouched; committed older fixtures must still verify. |
| IX. Simplicity | Pass | Uses the mandated provider trait and existing error types. No fallback, pooling or allowance display. |
| Toolchain and gates | Pass | mise tasks only; one task added for the live test. |

## Project Structure

### Documentation (this feature)

```text
specs/008-claude-code-provider/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── claude-code-program.md
│   ├── cli.md
│   ├── ai-availability.md
│   └── trail-entry-v5.md
└── tasks.md                 # created by /speckit-tasks
```

### Source Code (repository root)

```text
Cargo.toml, crates/actrader/Cargo.toml   # tokio features, rustix
mise.toml                                # test-live-claude-code
README.md                                # setup, shared limits, overflow, terms, added context
crates/actrader/src/
├── gateway/
│   ├── claude_code.rs       # NEW: request, environment, outcome mapping, process guard, start check
│   ├── availability.rs      # NEW: state and transitions, no file access
│   ├── provider.rs          # ModelProvider::name
│   ├── mod.rs               # record provider name; publish availability
│   ├── usage.rs             # ModelUsage.provider
│   └── anthropic.rs, fake.rs  # name only
├── audit/
│   ├── ai_availability_file.rs  # NEW: sidecar read and write
│   └── record.rs, formats.rs, trail.rs, cycle.rs, mod.rs  # format 5
├── config/ai.rs             # second provider value
├── instance.rs              # provider choice; availability writer task
├── main.rs                  # start check, notice, status inputs
├── output.rs                # status, record show, notice
└── dashboard/               # source.rs, view.rs, instance_page.rs, record_view.rs, assets/app.js
crates/actrader/tests/
├── common/fake_claude.rs    # NEW: stand-in program
├── claude_code_adapter.rs, claude_code_isolation.rs, claude_code_start.rs  # NEW
├── claude_code_cycle.rs     # NEW: failures with an open position, stop during a request
├── ai_availability.rs       # NEW: both providers
├── live_claude_code.rs      # NEW: ignored by default
├── audit_fixture.rs         # v5 fixture; older ones unchanged
└── agent_boundaries.rs      # only the adapter may start a process
```

**Structure Decision**: everything stays in the existing `crates/actrader` package. The adapter is
one module beside `gateway/anthropic.rs`.

## Implementation notes

- **Order**: format 5 and the provider name first (they affect the default provider), then the
  adapter, then the start check and selection, then availability, then documentation.
- **Existing tests**: those that assert format 4 for *new* records change to 5, as FR-021 allows.
  Tests of stored v1–v4 trails must not change.
- **Unverified**: the shape of a real limit refusal, and behaviour on Linux. Unknown shapes become
  failures, never entries; quickstart §5 closes the first gap.
- **Program updates**: `DISABLE_AUTOUPDATER` applies to actrader's requests only. The Operator's own
  use may update the program, so the `init` check runs on every request, not only at start.

## Complexity Tracking

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| V: needs a separately installed program at run time, only with `ai.provider = "claude_code"` | A subscription login can be used only through Claude Code, and actrader must not handle the login (FR-004) | The built-in HTTP adapter needs a per-token API key, which is the cost this feature avoids. Bundling the program would redistribute it and make actrader manage its updates and sign-in. The default provider stays self-contained. |
