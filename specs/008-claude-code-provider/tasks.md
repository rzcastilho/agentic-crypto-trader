---
description: "Task list for 008 Claude Code as an Opt-In AI Model Provider"
---

# Tasks: Claude Code as an Opt-In AI Model Provider

**Input**: Design documents from `/specs/008-claude-code-provider/`

**Prerequisites**: plan.md, spec.md, research.md (R0–R13), data-model.md, contracts/ (`claude-code-program.md`, `cli.md`, `ai-availability.md`, `trail-entry-v5.md`), quickstart.md

**Tests**: INCLUDED. Constitution VI requires tests written first and seen to fail. Hermetic: a `/bin/sh` stand-in for the program, no network, no real `claude`, injected clock and environment.

**Organization**: Grouped by user story (US1–US4 of spec.md).

## Format: `[ID] [P?] [Story] Description`

- **[P]**: different files from the other [P] tasks of the same group, no dependency on an incomplete task
- **[Story]**: US1–US4; none for Setup, Foundational, Polish
- "program §n" = `contracts/claude-code-program.md`; "cli" = `contracts/cli.md`; "availability §n" = `contracts/ai-availability.md`
- `data-model.md Entity.field` points to the canonical constraint; it is not restated here.

## Path Conventions

Paths are relative to the repository root. The only package is `crates/actrader/`. Run checks with `mise run fmt|lint|test|check`; run a single cargo command as `mise exec -- cargo …`. The workspace forbids `unsafe` (so tests cannot call `std::env::set_var`): code that reads the environment takes a lookup function or map, and binary tests set variables on the child process.

---

## Phase 1: Setup

- [X] T001 Get the Operator's answer to the open decision in `specs/008-claude-code-provider/plan.md` (research R4: Claude Code adds the account email to every request, against 004 FR-032 and the product rules FR-2.2, INT-2 and AG-7.6). If accepted, amend `specs/008-claude-code-provider/spec.md`: record the answer in Clarifications; add an exception, for this provider and the account email only, to 004 FR-032, FR-2.2, INT-2 and AG-7.6 beside "Amends 004 for this provider only"; and qualify FR-013 the same way. Then mark the decision closed in `plan.md` and `research.md` R4. If rejected, stop: do not start T002
- [X] T002 Add `process` and `io-util` to the `tokio` features and add `rustix = { version = "1.1", features = ["process"] }` to `[workspace.dependencies]` in `Cargo.toml`; reference `rustix.workspace = true` in `crates/actrader/Cargo.toml`; confirm `Cargo.lock` gains no new package and `mise run deny` passes (R7)

---

## Phase 2: Foundational (blocks all user stories)

**Purpose**: Trail format 5, provider name in usage records, and the trait and config additions. These also change the default provider's records.

### Tests first

- [X] T003 [P] Write `crates/actrader/tests/trail_v5.rs` covering every rule of `contracts/trail-entry-v5.md`: new decisions are written with `v = 5` and `versions.record_format = 5`; every `usage[]` entry has `provider` (`data-model.md ModelUsage.provider`); a format 5 entry without it, and a format 2–4 entry with it, are rejected; a v1–v4 trail followed by v5 reads and verifies; a v4 decision appended after a v5 one is refused; `v = 6` is `unsupported_format_version`; a correction and a risk event appended after a v5 decision still read back
- [X] T004 [P] Add tests to `crates/actrader/tests/config_ai.rs`: `ai.provider = "claude_code"` is accepted in every layer that accepts `anthropic`; the default stays `anthropic`; an unknown name exits 2 with a `fix:` line naming both (`data-model.md AiConfig.provider`, cli "Configuration")

### Implementation

- [X] T005 [P] In `crates/actrader/src/config/ai.rs` add `PROVIDER_CLAUDE_CODE = "claude_code"`, accept it in `provider()`, and name both providers in the unsupported-provider `fix:` text (`data-model.md AiConfig.provider`)
- [X] T006 [P] In `crates/actrader/src/gateway/usage.rs` add `provider: Option<String>` to `ModelUsage` (`data-model.md ModelUsage.provider`) with `#[serde(default, skip_serializing_if = "Option::is_none")]` so older bytes are unchanged, plus a `with_provider(name)` builder; `ModelUsage::new` keeps its signature
- [X] T007 Add `fn name(&self) -> &'static str` to `ModelProvider` in `crates/actrader/src/gateway/provider.rs` (program §7); implement it in `gateway/anthropic.rs` (`anthropic`), `gateway/fake.rs` (`scripted`) and the `Ticking` test provider in `gateway/mod.rs`; in `Gateway::invoke` apply `.with_provider(self.provider.name())` to all three usage records, the refused-secret one included
- [X] T008 Add `RECORD_FORMAT_V5 = 5` in `crates/actrader/src/audit/record.rs` and set `RECORD_FORMAT_VERSION = 5` in `audit/mod.rs`: `DecisionRecordV4::new` writes format 5, `DecisionRecordV4::validate` accepts 4 or 5, `DecisionRecordV2::validate` accepts format 5 and enforces the `data-model.md ModelUsage.provider` rule for the record's format; `append_decision_v4` in `audit/trail.rs` uses the record's own `record_format` as the envelope version and rejects a mismatch. Check the version branches in `audit/formats.rs` and the tail reader in `audit/trail.rs` route 5 to the v4 decoder (R9)
- [X] T009 Update tests that expect format 4 or unnamed usage for *newly written* records (`crates/actrader/tests/trail_v4.rs`, `tests/common/trail.rs`, the tests in `src/audit/records.rs` and `src/audit/record.rs`, and whatever `mise run test` reports). Do not edit anything under `tests/fixtures/`; where a test needs a v4 record, set `record_format = 4` and `provider = None`
- [X] T010 Add a `trail-v1-v2-v3-v4-v5` fixture: a refuse-to-overwrite ignored generator `generate_fixtures_v1_v2_v3_v4_v5` plus verify/read tests in `crates/actrader/tests/audit_fixture.rs` (v5 entries built in `tests/common/trail.rs`), run it once with `mise exec -- cargo test -p actrader --test audit_fixture --locked -- --ignored --exact generate_fixtures_v1_v2_v3_v4_v5`, commit the output under `crates/actrader/tests/fixtures/audit/`; the v1–v4 fixtures must verify unchanged (SC-010)
- [X] T011 Write a failing test in `crates/actrader/tests/record_show.rs`, then show the provider in `crates/actrader/src/output.rs` (`Usage:` line gains `, provider <name>` or `, provider not recorded`; `--json` gives `usage[].provider`, `null` when absent) and add the same per-agent usage line with provider to the dashboard record page in `crates/actrader/src/dashboard/record_view.rs` (it shows no usage today), escaped through the existing `html.rs` helpers, with a test in `tests/dashboard_record.rs` (`contracts/trail-entry-v5.md`)

**Checkpoint**: `mise run check` green; the default provider behaves as before apart from the provider name.

---

## Phase 3: User Story 1 - Run the agents on the subscription (P1) 🎯 MVP

**Goal**: With `ai.provider = "claude_code"` and no API key, a paper Instance starts and records full cycles.

**Independent Test**: Select the provider, remove every API key, start a paper Instance against the stand-in, finish one cycle, read its Decision Record.

### Tests first

- [X] T012 [US1] Create `crates/actrader/tests/common/fake_claude.rs` (and declare it in `tests/common/mod.rs`): writes an executable `/bin/sh` script into a temp dir that answers `--version` and `auth status --json` from configurable values, and for `-p` records argv, environment, working directory and stdin to files and replays a scripted `stream-json` scenario (`init`, `rate_limit_event`, `result`), with scenarios for success per role, missing `structured_output`, error results, hang, hang with a grandchild, crash and garbage output (R12)
- [X] T013 [P] [US1] Write `crates/actrader/tests/claude_code_adapter.rs`: the argument list of program §1 with model, system prompt and schema of the request; content only on stdin; success returns `ToolInput` with input units summing the three input fields (`data-model.md ModelUsage.input_units`); `structured_output` missing or not an object, and `error_max_structured_output_retries`, return `NoToolCall` with units (program §4)
- [X] T014 [P] [US1] Write `crates/actrader/tests/claude_code_start.rs`: library tests for the start check of program §6: every row, including the order of location (`ACTRADER_CLAUDE_CODE_PATH`, else absolute `PATH` entries only), relative or empty override exiting 2, version below 2.1.356, `loggedIn` false, `authMethod` other than `claude.ai`, `apiProvider` other than `firstParty`, the 5 s and 8 s limits, and that no `-p` run happens. In the same file add binary tests, seen to fail before T018: each result of cli "`start` with `claude_code`" prints exactly its `error:`, `done:` and `fix:` lines, exits 1 within 15 s and creates no Instance (FR-005, SC-008)
- [X] T015 [P] [US1] Write `crates/actrader/tests/claude_code_cycle.rs` full-cycle tests (spec US1 scenarios 1–3 and 5): no API key present, Instance reaches Running, the Decision Record holds each invoked agent's validated output and one usage record per attempt with `provider = "claude_code"` and cost `"unknown"`; one validation retry then no action; default config still requires the Anthropic key

### Implementation

- [X] T016 [US1] Create `crates/actrader/src/gateway/claude_code.rs` (declare in `gateway/mod.rs`): `ClaudeProgram` (program path plus prepared environment; `data-model.md AiAccess.ClaudeCode`), `ProviderReadiness` (`data-model.md` §2) and `async fn start_check(env)` per program §6. Only `loggedIn`, `authMethod` and `apiProvider` are deserialised from `auth status`; the rest is never stored or logged. A `ClaudeProgram` can only be built by a successful check
- [X] T017 [US1] In the same file implement `ClaudeCodeProvider: ModelProvider` with `name() = "claude_code"`: spawn per program §1, write content to stdin and close it, read `stream-json` lines up to the `result` event, map success rows of program §4 with input units per `data-model.md ModelUsage.input_units`, return `Transport("the Claude Code program gave no readable answer")` otherwise
- [X] T018 [US1] In `crates/actrader/src/instance.rs` make `production_agents` take `AiAccess` (`ApiKey(AiCredential)` | `ClaudeCode(ClaudeProgram)`, `data-model.md` §1) and build the matching provider; in `crates/actrader/src/main.rs` `start`, branch on `config.ai.provider.value`: for `claude_code` run `start_check` in the place of the key lookup (before the exchange is contacted, no secret store read for the key), mapping every non-ready result to an `AppError` per the table in cli "`start` with `claude_code`" (exit 1; relative/empty override exit 2)

**Checkpoint**: full cycle runs on the stand-in without a key. Not safe for real use until US2 and US3.

---

## Phase 4: User Story 2 - No API charges and no leaks (P1)

**Goal**: The program receives only allow-listed environment and permitted content, with no tools or personal customizations.

**Independent Test**: Start with marker values in key and secret variables and with personal customizations present; inspect all the stand-in receives.

### Tests first

- [X] T019 [P] [US2] Write `crates/actrader/tests/claude_code_isolation.rs`: with markers in `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, proxy variables, exchange secret variables and the secret store, the recorded environment is exactly program §2 and no marker appears in argv, environment, stdin, records, operational log or errors (SC-002, SC-003); stdin holds only the content parts permitted for the role, and the secret store is never read (FR-003, FR-013); no content in argv; working directory `/`; all isolation flags present and `--fallback-model` absent; `init` with an extra tool, an MCP server, `apiKeySource` other than `none`, or no `init` before the result ends the process and returns `Rejected 403` (program §3); long or marker-bearing program error text is never copied
- [X] T020 [P] [US2] Add to `crates/actrader/tests/agent_boundaries.rs`: only `gateway/claude_code.rs` uses `process::Command`; only `gateway/claude_code.rs` and `instance.rs` name `ClaudeCodeProvider`

### Implementation

- [X] T021 [US2] In `crates/actrader/src/gateway/claude_code.rs`: `env_clear()` and set exactly program §2 for both the start check and requests; `current_dir("/")`; stderr to null; stdout capped at 4 MiB; append the framing of program §1 to the system prompt (R4 wording included); enforce the `init` check of program §3

**Checkpoint**: isolation tests pass; `holds_secret_in` stays `false` for this provider because actrader holds no secret; the gateway scan has nothing to match (FR-013), so T019 is the proof that no secret leaves.

---

## Phase 5: User Story 3 - Limits and failures are safe (P1)

**Goal**: No entry on a limit, hang, crash or lost login; positions stay protected; no process left; the Operator sees that AI is unavailable.

**Independent Test**: With an open simulated position, make the stand-in report a limit, hang, crash and signed-out; check outcomes, exits and remaining processes.

### Tests first

- [X] T022 [P] [US3] Add to `crates/actrader/tests/claude_code_adapter.rs`: one test per row of program §4 (status, fixed message, first match wins, `is_error` before `subtype`); the reset time is added to the limit message when given
- [X] T023 [P] [US3] Add to `crates/actrader/tests/claude_code_cycle.rs`: limit, hang, crash and signed-out, each with an open position: no entry, the record names the reason, no retry for `Rejected`, one retry for `Transport` within the deadline, never a call to another provider, and stop/target exits still execute (SC-004); a late answer is discarded; after a timeout, after completion and after an Instance stop during a request no process of the group remains, the grandchild included (SC-005, program §5)
- [X] T024 [P] [US3] Write `crates/actrader/tests/ai_availability.rs` for both providers: every row of availability §1, including kept `since` with updated `reason`, later validation failure still counting as available, drop before the deadline changing nothing; the sidecar fields `data-model.md AiAvailability.format`, `.provider`, `.available`, `.reason`, `.detail`, `.since` (availability §2, owner-only, atomic, write failure does not affect the cycle); `status` text and `--json`, dashboard view and page per availability §3, terminal state included, and the three "unknown" outputs for an unreadable and an unknown-format file; the Instance stays Running and the notice clears on the next success (SC-009)

### Implementation

- [X] T025 [US3] In `crates/actrader/src/gateway/claude_code.rs` map every row of program §4 to `ProviderError::{Rejected, Transport}` or `NoToolCall` with the fixed messages
- [X] T026 [US3] In the same file add the process-group guard of program §5: `process_group(0)`, signals through `rustix::process::kill_process_group`, SIGTERM at `T − 1 s` (`T / 2` when `T < 2 s`) then SIGKILL, SIGKILL on `Drop`, 1 s to exit after a `result`
- [X] T027 [P] [US3] Create `crates/actrader/src/gateway/availability.rs` (no file access): the state of `data-model.md` §4 (`AiAvailability.provider`, `.available`, `.reason`, `.detail`, `.since`), the reason mapping of availability §2 and the transitions of availability §1
- [X] T028 [US3] In `crates/actrader/src/gateway/mod.rs` hold the state in `Gateway`, publish changes on a `tokio::sync::watch` channel with a subscribe method, apply the final result of each `invoke`, and add a drop guard so a request dropped after the deadline records `timed_out` (the drop happens in `agents::protocol::run_bounded`) while one dropped earlier changes nothing
- [X] T029 [P] [US3] Create `crates/actrader/src/audit/ai_availability_file.rs` (declare in `audit/mod.rs`), following `audit/risk_state_file.rs`: `file`, `write`, `read` for `records/<id>/ai_availability.json` with the fields and `data-model.md AiAvailability.format` of availability §2
- [X] T030 [US3] In `crates/actrader/src/instance.rs` spawn a task that writes the sidecar on each change from the gateway's channel; log write failures; end it with the Instance
- [X] T031 [US3] In `crates/actrader/src/output.rs` and `crates/actrader/src/main.rs` `status`: the `AI: UNAVAILABLE since …` line and the additive `ai_availability` JSON field per availability §3, the "unknown" outputs included
- [X] T032 [US3] Dashboard per availability §3: read the sidecar in `crates/actrader/src/dashboard/source.rs`, add `ai_unavailable` to the state in `dashboard/view.rs`, render `<section id="ai-unavailable" role="status">` beside the halt banners in `dashboard/instance_page.rs`, and update and remove it live in `dashboard/assets/app.js` using text nodes only, the "unknown" state included; view `format` stays 1

**Checkpoint**: US1–US3 (all P1) complete. This is the first releasable increment.

---

## Phase 6: User Story 4 - Know what is configured and what to fix (P2)

**Goal**: The Operator sees the provider in use, gets remedies at start, and finds limits and risks documented.

**Independent Test**: Start with the program missing and then signed out; read `status` in both forms.

### Tests first

- [X] T033 [P] [US4] Add binary tests to `crates/actrader/tests/claude_code_start.rs` (the start-failure tests are in T014): the plan notice appears after a successful start without waiting for input; `status` text and `--json` per cli "`status`" for both providers, with a stored API key ignored under `claude_code`; the settings table shows `ai.provider` and its source

### Implementation

- [X] T034 [US4] In `crates/actrader/src/output.rs` add `required` to `AiCredentialStatus` and the `not needed (claude_code …)` line; in `crates/actrader/src/main.rs` `status` skip the key lookup for an Instance whose `ai.provider` setting is `claude_code` (take the provider from the Instance's recorded settings, not the current configuration)
- [X] T035 [US4] Print the notice of cli after the start summary, from `crates/actrader/src/output.rs` called by `start` in `crates/actrader/src/main.rs`
- [X] T036 [P] [US4] Add a "Claude Code provider" section to `README.md` (FR-022, FR-023, R13): setup, `ACTRADER_CLAUDE_CODE_PATH`, minimum version, shared session and weekly limits, usage credits can cost money and are turned off or capped in the Claude account (confirm the current settings path on support.claude.com before writing it), configured prices give an API-equivalent estimate, billing rules can change, unattended personal use is not expressly covered by the terms, context the program adds including the account email, proxy variables and `CLAUDE_CODE_OAUTH_TOKEN` are not passed, administrator-managed policy still applies, a killed actrader may leave a request running until it finishes

---

## Phase 7: Polish & Cross-Cutting

- [X] T037 [P] Create `crates/actrader/tests/live_claude_code.rs` (all `#[ignore]`, gated by `ACTRADER_LIVE_CLAUDE=1`): each of the four roles with synthetic data returns output accepted by the Rust parsers within 90 s (quickstart §3); add `[tasks.test-live-claude-code]` to `mise.toml` following `test-live-ai`
- [X] T038 Confirm SC-006: compare the test diff for the default provider and make sure no expected result changed beyond FR-002; then run `mise run check` and `mise run deny` with no `claude` on `PATH` and no API key (quickstart §1)
- [X] T039 With the Operator's consent (uses plan allowance), run quickstart §3 and §4 (`mise run test-live-claude-code`, one real paper cycle with a marker `ANTHROPIC_API_KEY`, `quickstart §2` start errors) and record the results in `specs/008-claude-code-provider/quickstart-run.md`; note that a real limit refusal (quickstart §5) stays unverified

---

## Dependencies & Execution Order

- **Setup**: T001 gates everything. T002 next.
- **Foundational**: T003, T004 first; T005, T006 parallel; T007 after T006; T008 after T006; T009 after T007 and T008; T010, T011 after T009.
- **US1**: after Foundational. T012 first, then T013–T015; T016 → T017 → T018.
- **US2**: after US1 (same adapter file).
- **US3**: after US1; adapter tasks T025, T026 after T021 (same file). Availability (T024, T027–T032) needs only Foundational and can run beside US2.
- **US4**: after US1; T034 and T035 after T031 (same files).
- **Polish**: after all stories.

```text
Setup → Foundational → US1 → US2 → US3 → US4 → Polish
```

## Parallel Examples

- Foundational: T003 + T004, then T005 + T006
- US1: T013 + T014 + T015 (after T012)
- US2: T019 + T020
- US3: T022 + T023 + T024, then T027 + T029
- US4: T033 + T036

## Implementation Strategy

1. **MVP** for a demo on the stand-in: Setup, Foundational, US1. Do not use it against a real account: isolation and limit handling are missing.
2. **First releasable**: add US2 and US3.
3. Add US4 and Polish.

Commit after each task or logical group; stop at each checkpoint and run `mise run check`.
