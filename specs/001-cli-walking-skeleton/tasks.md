---

description: "Task list for CLI Walking Skeleton (feature 001)"
---

# Tasks: CLI Walking Skeleton

**Input**: Design documents from `/specs/001-cli-walking-skeleton/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R20), data-model.md, contracts/ (cli.md, config-file.md, dashboard.md, cli-output.schema.json, instance-record.schema.json), quickstart.md

**Tests**: INCLUDED. Constitution VI (Test-First, Hermetic, Deterministic) and plan.md require tests written and seen failing before each implementation step. This applies to every phase, not only story phases: within every story phase, test tasks come first; in Foundational and any other task that carries its own tests, the task's first step is writing those tests, running them, and confirming they fail, and only then implementing the code that makes them pass.

**Organization**: Tasks are grouped by user story so each story can be implemented and tested independently. US1–US3 are P1, US4 is P2.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US4 from spec.md; Setup, Foundational, and Polish tasks carry no story label

## Path Conventions

Single Cargo workspace at the repository root with one package in `crates/actrader/` (library + the only binary). Unit tests live in `#[cfg(test)]` modules next to the code; process-level tests live in `crates/actrader/tests/`. Every integration test uses its own temporary `ACTRADER_HOME` and loopback only (research R17).

**Data-model citations**: `data-model.md` is the canonical source for every field constraint. Tasks cite it as `data-model.md` + `Type`/`Entity.field` instead of repeating the rule; a task states a constraint only where it adds to the canonical rule.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Workspace, crate, supply-chain policy, and a compiling skeleton with every module file present so later tasks can run in parallel.

- [X] T001 Create root `Cargo.toml`: `[workspace] members = ["crates/actrader"]`, `resolver = "3"`, `[workspace.package]` edition 2024 and `rust-version = "1.100"`, `[workspace.lints.rust] unsafe_code = "forbid"`, and `[workspace.dependencies]` pinning `clap` 4 (derive), `tokio` 1, `axum` 0.8, `serde` 1 (derive), `serde_json` 1, `toml`, `rust_decimal` 1, `uuid` 1 (`v7`, `serde`), `time` 0.3 (`serde`, `formatting`, `parsing`), `directories`, `thiserror` 2, `tracing`, `tracing-subscriber` (`env-filter`), and dev `assert_cmd`, `predicates`, `tempfile`, `proptest` (research R1, R3, R4, R7, R9, R11, R15, R16)
- [X] T002 Write `crates/actrader/tests/packaging.rs` for SC-008 and Constitution V before any crate manifest exists: assert the resolved dependency graph of `actrader` (`cargo metadata --locked` via `env!("CARGO")`) contains no `openssl`, `openssl-sys`, or `native-tls` package, and that the `actrader` binary (`CARGO_BIN_EXE_actrader`) has no dynamic `libssl`/`libcrypto` dependency (`ldd` on Linux, `otool -L` on macOS); run `mise run test` and confirm it fails because the package does not exist yet
- [X] T003 [P] Create `crates/actrader/Cargo.toml`: one `[lib]` and exactly one `[[bin]] name = "actrader"` (`src/main.rs`), `[lints] workspace = true`, dependencies and dev-dependencies taken from the workspace table, no TLS or OpenSSL crate (research R1, R5); makes T002 pass once T006 and T007 are done
- [X] T004 [P] Create `deny.toml` at repo root: allowed licences, advisories check, and bans on `openssl`, `openssl-sys`, `native-tls` (research R19, Constitution V)
- [X] T005 [P] Create `.gitignore` at repo root ignoring `/target` (keep `Cargo.lock` tracked)
- [X] T006 Create `crates/actrader/src/lib.rs` (`#![forbid(unsafe_code)]`, `pub mod` for cli, output, error, clock, ids, paths, domain, config, store, instance, dashboard) and `crates/actrader/src/main.rs` (`#![forbid(unsafe_code)]`, empty `main`), plus empty stub files for every module in plan.md's source tree including `domain/mod.rs` (`pub mod pair, interval, mode, state`) and `config/mod.rs` (`pub mod file, limits, resolve`) so later tasks edit disjoint files
- [X] T007 Run `mise exec -- cargo generate-lockfile`, then `mise run fmt`, `mise run lint`, `mise run build`, and `mise run deny` until clean; commit `Cargo.lock` (Constitution: lockfile committed, `--locked` gates)

**Checkpoint**: `mise run check` and `mise run deny` pass on the empty skeleton.

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Pure, shared building blocks used by every story: errors, clock, ids, paths, value types, state machine, limits table, provenance types. Each task is test-first: write its unit tests, run `mise run test` and confirm they fail, then implement until they pass.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

- [X] T008 [P] Test first: write unit tests in `crates/actrader/src/error.rs` (`#[cfg(test)]`) for rendering and exit-code mapping, including that rendered text contains no ANSI escapes, and confirm they fail; then implement `AppError` (thiserror 2): every variant renders `error:` / `setting:` / `done:` / `fix:` per contracts/cli.md "Error message shape", supports multiple setting blocks, maps to exit codes 1 (runtime), 2 (invalid input), 3 (not found) (research R16) until the tests pass
- [X] T009 [P] Test first: write unit tests for RFC 3339 `Z` formatting in `crates/actrader/src/clock.rs` and confirm they fail; then implement `Clock` trait, `SystemClock`, and test `FixedClock`/`SteppingClock` returning UTC `OffsetDateTime` in `crates/actrader/src/clock.rs` (research R15) until they pass
- [X] T010 [P] Test first: write unit tests for `InstanceId` parse/display and the generators in `crates/actrader/src/ids.rs` and confirm they fail; then implement `InstanceId` (uuid v7, exact full-string parse, lower-case hyphenated display per `data-model.md` `InstanceId`), the `IdGenerator` trait, `UuidV7Generator`, and a deterministic sequence generator for tests in `crates/actrader/src/ids.rs` (research R7) until they pass
- [X] T011 [P] Test first: write unit tests on a tempdir in `crates/actrader/src/paths.rs` for the behaviour below and confirm they fail; then implement per-user path resolution: `ACTRADER_HOME` override (`<h>/config`, `<h>/state`), otherwise `directories::ProjectDirs::from("", "", "actrader")`; accessors for `config.toml`, `profiles/<name>.toml`, `instances/<id>.json|.lock|.stop`; helpers that create directories 0700 and files 0600 and tighten group/other bits using std `*Ext` traits only (research R8, FR-015, NFR-3.9) until they pass
- [X] T012 [P] Test first: write unit tests plus a `proptest` property in `crates/actrader/src/domain/pair.rs` that every accepted pair round-trips and every rejected shape from spec Edge Cases (`btc/usdt`, `BTC//USDT`, `BTC/BTC`, `BTCUSDT`, padded) is refused, and confirm they fail; then implement `Pair` per `data-model.md` `Pair` (error names `pair` and shows `BASE/QUOTE (e.g. BTC/USDT)`) until they pass
- [X] T013 [P] Test first: write unit tests in `crates/actrader/src/domain/interval.rs` including `1H`, ` 1h`, `2m` and confirm they fail; then implement `Interval` (`duration()`, exact case-sensitive parse, error lists `5m, 15m, 30m, 1h, 4h, 1d` in that order) per `data-model.md` `Interval` until they pass
- [X] T014 [P] Test first: write unit tests in `crates/actrader/src/domain/mode.rs` for the behaviour below and confirm they fail; then implement `Mode` and `Exchange` per `data-model.md` `Mode` and `Exchange`: `backtest`/`live` parse but `Mode::validate_available()` rejects with "only paper mode is available in this version"; unknown exchange error lists `binance`, until the tests pass
- [X] T015 [P] Test first: write unit tests in `crates/actrader/src/domain/state.rs` covering every allowed transition in the `data-model.md` §5 table and asserting every other pair is refused (Constitution VI, FR-016), and confirm they fail; then implement `InstanceState` (all seven states) and `can_transition_to` until they pass
- [X] T016 [P] Test first: write table-driven tests in `crates/actrader/src/config/limits.rs` with one in-bounds, one out-of-bounds, and both inclusive edge cases per row, plus a `proptest` for decimal bound validation, and confirm they fail; then implement the RP-9 `LIMITS: [LimitSpec; 13]` table, `LimitKey`, value-syntax parsers (percent, ratio, seconds, minutes, count; reject TOML floats and padded forms per contracts/config-file.md "Value syntax"), inclusive bounds check, and the effective `approval_expiry` default (shorter of 30 min and one interval), citing `data-model.md` §2 limits table and `data-model.md` `ResolvedConfig.limits`; module is pure (no I/O, no clock); done when the tests pass
- [X] T017 Test first: write unit tests in `crates/actrader/src/config/mod.rs` for source labels, `Sourced<T>`, and the `settings` list view and confirm they fail; then implement provenance and configuration types: `Source` (default / account config with path / profile with name and path / command line) with the label forms from contracts/cli.md, `Sourced<T>`, `Allocation` (`data-model.md` `Allocation`), `DashboardPort` (`data-model.md` `DashboardPort`), `ProfileName` (`data-model.md` `ProfileName`), `SettingsLayer`, and `ResolvedConfig` (`data-model.md` `ResolvedConfig.port`, `ResolvedConfig.limits`, `ResolvedConfig.allocation`) with its `settings` list view (`key`, `label`, `value`, `source`) until they pass (depends on T012–T016)

**Checkpoint**: Foundation ready — `mise run test` green; user story phases can start.

---

## Phase 3: User Story 1 - Start a paper Instance and see its dashboard (Priority: P1) 🎯 MVP

**Goal**: `actrader start BTC/USDT 1h` resolves defaults, binds a loopback port, records the Instance, serves the placeholder page, prints the startup summary, and reports Running.

**Independent Test**: Start `BTC/USDT 1h` in a temp `ACTRADER_HOME`; the summary lists every required value with source, the printed address serves a page showing id, pair, interval, mode, state Running and reason `startup complete`, and the listener is on 127.0.0.1 only.

### Tests for User Story 1 (write first, confirm failing)

- [X] T018 [P] [US1] Create integration helpers in `crates/actrader/tests/common/mod.rs`: temp `ACTRADER_HOME`, spawn `actrader start` as a child via `assert_cmd`/`std::process`, read the startup summary from child stdout, extract id and address, ~20-line raw `TcpStream` HTTP GET/HEAD client, kill-on-drop guard (research R17)
- [X] T019 [P] [US1] Write `crates/actrader/tests/start.rs` covering US1 acceptance scenarios 1–5: summary contains dashboard address, id, exchange, pair, interval, mode, allocation, and all 13 limits each with a source label (`default`); page shows `data-field` values for id, pair, interval, mode, state `Running`, `state-reason` `startup complete`; two Instances get distinct ids and ports and stopping one process leaves the other serving; two starts launched simultaneously never receive the same id or port (spec Edge Cases "Concurrent starts"); pinned free `--port` is served exactly; bound address is `127.0.0.1`; page and summary appear within 3 s (SC-002); with an unwritable `<state>` directory start exits 1 with stderr naming that location and what to do, and no Instance is reported started (spec Edge Cases "Instance lifecycle record cannot be read or written")
- [X] T020 [P] [US1] Write dashboard unit tests in `crates/actrader/src/dashboard.rs` (`#[cfg(test)]`): HTML escaping of every dynamic value, one `data-field` per row in contracts/dashboard.md including `limit-<key>`, required security headers, 405 for non-GET/HEAD on `/`, 404 elsewhere, HEAD has no body, no scripts or external resources, title format
- [X] T021 [P] [US1] Write store write-path unit tests in `crates/actrader/src/store.rs` (`#[cfg(test)]`): `create_new` reserves the id and a second reservation of the same id fails, atomic replace leaves no `.tmp`, record JSON contains `schema_version` 1 and `data-model.md` `Instance.id`, `Instance.state`, `Instance.state_reason`, `Instance.transitions`, `Instance.dashboard_address`, `Instance.pid`, `Instance.started_at`, `Instance.stopped_at`, `Instance.state_changed_at` updated on every transition, `Instance.exchange`, `Instance.pair`, `Instance.interval`, `Instance.mode`, `Instance.allocation`, and `Instance.settings` (each with `key`, `label`, `value`, `source`) present per `data-model.md` §4, files 0600 and dirs 0700, serialised record validates against `contracts/instance-record.schema.json` shape (field presence)

- [X] T022 [P] [US1] Write run-loop unit tests in `crates/actrader/src/instance.rs` (`#[cfg(test)]`) using an injected fault after the record exists (e.g. serve setup fails): the record ends Failed with reason `cannot start: <cause>`, transitions are Starting→Failed, `stopped_at` is set, the lock is released, and the error is returned to the caller (FR-024, `data-model.md` §5)

### Implementation for User Story 1

- [X] T023 [US1] Test first: write unit tests in `crates/actrader/src/config/resolve.rs` for precedence with synthetic layers (data-model.md §3) and confirm they fail; then implement `resolve()`: merge ordered `SettingsLayer`s (`default ← account ← profile ← command line`), last writer wins and stamps its `Source`, produce `ResolvedConfig` with `pair`/`interval` always command line, `port` `None` shown as `auto`; this task wires defaults and the command-line layer only (file layers arrive in US4), until the tests pass
- [X] T024 [US1] Implement the store write path in `crates/actrader/src/store.rs`: create state dirs, reserve id via `create_new`, create and exclusively lock `<id>.lock` before writing the first record (research R13), write the Starting record with every `data-model.md` §4 field (`Instance.schema_version`, `Instance.id`, `Instance.exchange`, `Instance.pair`, `Instance.interval`, `Instance.mode`, `Instance.allocation`, `Instance.settings`, `Instance.state`, `Instance.state_reason`, `Instance.state_changed_at`, `Instance.transitions`, `Instance.dashboard_address`, `Instance.pid`, `Instance.started_at`, `Instance.stopped_at`), fail with an exit-1 `AppError` naming the path and the fix when a state directory or record cannot be created or written, `persist_transition` (validated through `InstanceState::can_transition_to`, appended to `Instance.transitions`, updating `Instance.state`, `Instance.state_reason`, and `Instance.state_changed_at`, atomic tmp+fsync+rename, state persisted before its effect is reported), set `Instance.dashboard_address` per `data-model.md` `Instance.dashboard_address`, record `Instance.stopped_at` on terminal states; makes T021 pass (depends on T009–T011, T015, T017)
- [X] T025 [P] [US1] Implement the placeholder dashboard in `crates/actrader/src/dashboard.rs`: axum router for `GET`/`HEAD /` rendering from shared Instance state on every request, HTML escaping, mandatory headers, 405/404 plain text per contracts/dashboard.md, placeholder note, text-not-colour state; makes T020 pass
- [X] T026 [US1] Implement the foreground run in `crates/actrader/src/instance.rs`: bind `127.0.0.1:<port|0>` first, then create the record (Starting, reason `starting`), start serving, transition Running (`startup complete`), expose the bound address and shared state, and block until shutdown is requested (stop handling is added in US3); any failure after the record exists ends in Failed with `cannot start: <cause>` (FR-024); makes T022 pass (depends on T023–T025)
- [X] T027 [P] [US1] Implement the startup summary renderer in `crates/actrader/src/output.rs`: `Instance <id> is Running (startup complete)`, `Dashboard:` line, Setting and Limit tables with Value and Source columns exactly as in contracts/cli.md, closing hint lines, no colour or escapes
- [X] T028 [US1] Define the `start` subcommand in `crates/actrader/src/cli.rs` (clap derive): positional `PAIR`, `INTERVAL`, options `--mode`, `--exchange`, `--allocation`, `--port`; no option of any kind accepts a credential (FR-010); string-typed values so domain parsers produce the contract errors
- [X] T029 [US1] Wire `crates/actrader/src/main.rs`: init `tracing-subscriber` (stderr, `with_ansi(false)`, `ACTRADER_LOG`, default `warn`), parse CLI, run start (resolve → run → print summary and flush), map `AppError` to stderr text and exit code (research R16); makes T019 pass (depends on T026–T028)

**Checkpoint**: US1 fully functional and independently testable — the MVP.

---

## Phase 4: User Story 2 - Invalid input is refused with a clear message (Priority: P1)

**Goal**: Every invalid or inconsistent input is refused before anything is created, with an error naming the setting and its source, on stderr, with a non-zero exit.

**Independent Test**: Run start with interval `2m`, a busy pinned port, `BTCUSDT`, mode `live`, allocation `0`, and an out-of-bounds `--limit`; each exits non-zero (2, except port in use = 1), names the setting, and leaves no Instance record.

### Tests for User Story 2 (write first, confirm failing)

- [X] T030 [P] [US2] Write `crates/actrader/tests/validation.rs` covering US2 scenarios 1–6 and SC-003: interval `2m` (message lists supported intervals), pinned port held by another listener (exit 1, names the port), malformed pairs, `--mode backtest|live` (message "only paper mode"), unknown `--exchange`, allocation `0`/`-5`/`abc`/9 fractional digits, `--port 80` and `--port 70000`, `--limit risk_per_trade=3%` (names setting and allowed range), `--limit approval_expiry=20m` with interval `15m` (names `approval expiry` and `interval` and both sources), several errors at once are all reported, an unknown flag such as `--api-key` is a usage error (FR-010, exit 2); for each: stderr non-empty, stdout empty, exit code per contracts/cli.md, no escape codes, no file under `<state>/instances/` afterwards
- [X] T031 [P] [US2] Add validation unit tests in `crates/actrader/src/config/resolve.rs` (`#[cfg(test)]`): errors are collected not short-circuited, each carries setting label, source, problem, fix; allocation per `data-model.md` `Allocation`; port per `data-model.md` `DashboardPort`; the approval-expiry/interval cross-key rule and the effective default for `5m`, `15m`, and longer intervals per `data-model.md` §2 "Cross-key rule"

### Implementation for User Story 2

- [X] T032 [US2] Implement `validate()` in `crates/actrader/src/config/resolve.rs`: run all domain validators (`Pair`, `Interval`, `Mode`, `Exchange`, `Allocation`, `DashboardPort`, 13 limits with bounds from `config/limits.rs`) on the resolved set, collect every error with `(label, source, problem, fix)`, apply the `approval_expiry` vs interval rule, and return one `AppError` (exit 2) rendering all blocks; makes T031 pass
- [X] T033 [US2] Add repeatable `--limit <KEY>=<VALUE>` to the `start` subcommand in `crates/actrader/src/cli.rs` and feed it into the command-line `SettingsLayer`; unknown key names the key and lists the 13 valid keys (contracts/config-file.md "Value syntax")
- [X] T034 [US2] Order the start sequence in `crates/actrader/src/instance.rs` and `crates/actrader/src/main.rs` per contracts/cli.md: validate (exit 2, nothing created) → bind (port in use or none available → exit 1 with the port named, nothing created) → create record; map clap usage errors to exit 2 with the three-part shape; makes T030 pass
- [X] T035 [US2] Test first: extend T008's unit tests in `crates/actrader/src/error.rs` and `crates/actrader/src/output.rs` for multi-block rendering and for no secret value in any message, and confirm they fail; then add rendering of multi-block errors and the "no secret value in any message" guarantee in `crates/actrader/src/error.rs` and `crates/actrader/src/output.rs` (error text built only from setting labels and the offending non-secret value) until they pass

**Checkpoint**: US1 and US2 both work independently; all rejection scenarios pass.

---

## Phase 5: User Story 3 - List and stop Instances (Priority: P1)

**Goal**: `list`, `status`, and `stop` work from any terminal over per-Instance records, a held lock for liveness, and a stop-request file; crashed Instances show as Failed.

**Independent Test**: Start an Instance; `list --json` shows it Running with its address; `stop <id>` ends Stopped, the port is free, and a second stop reports "already stopped"; `kill -9` of a second Instance makes the next `list` show it Failed.

### Tests for User Story 3 (write first, confirm failing)

- [X] T036 [P] [US3] Write `crates/actrader/tests/lifecycle.rs`: list (human table with the header from contracts/cli.md, `No Instances.`, newest first, address `-` for terminal states) and `list --json` shape per `contracts/cli-output.schema.json` (`ListOutput` fields, `dashboard_address` null when not live, `errors` array); `status` human and `--json` (`StatusOutput`: state reason, timestamps, settings with sources); stop of a Running Instance (stdout line from contracts/cli.md, record Stopped with reason `stopped by operator`, transitions Running→Stopping→Stopped, port connectable-refused afterwards and rebindable immediately — SC-004); stop twice (idempotent, second prints `already stopped`, record bytes unchanged); stop of Failed (exit 0, shows reason); unknown id exit 3 on stderr; `kill -9` (`Child::kill`) → next `list` shows Failed with `process exited without a clean stop`, persisted and identical on later reads; SIGTERM via `kill -TERM` → Stopped with reason `stopped by signal`, exit 0; five concurrent Instances where stopping one and killing another leave three Running with working pages (SC-005); corrupt record reported on stderr/`errors` without failing list (exit 0); record with `schema_version` 2 rejected with a clear message; files 0600 and dirs 0700 (FR-015)
- [X] T037 [P] [US3] Write store read-path unit tests in `crates/actrader/src/store.rs` (`#[cfg(test)]`): list sorted by `started_at` descending, crash detection re-reads under the lock and appends Failed exactly once even with two concurrent detectors, missing lock file for a non-terminal record handled as dead, terminal records never touched, `schema_version` higher than 1 rejected, stop-marker create/poll/remove
- [X] T038 [P] [US3] Write output unit tests in `crates/actrader/src/output.rs` (`#[cfg(test)]`): list table, status view, and JSON views serialise to the shapes in `contracts/cli-output.schema.json`; decimals are exact strings; no escape codes

- [X] T039 [P] [US3] Add graceful-stop unit tests to `crates/actrader/src/instance.rs` (`#[cfg(test)]`): a stop request arriving while the Instance is Starting (injected startup pause) ends Stopped with transitions Starting→Stopping→Stopped, the port released, `stopped_at` set, the stop marker removed, and the lock released (spec Edge Cases "Stop requested … while Starting", `data-model.md` §5)

### Implementation for User Story 3

- [X] T040 [US3] Implement the store read path in `crates/actrader/src/store.rs`: read one/all records with `schema_version` check (`data-model.md` `Instance.schema_version`), unreadable-record collection, `try_lock`-based crash detection that persists Failed with reason `process exited without a clean stop` and detection time (research R13), `request_stop` writing `<id>.stop` (0600) only when the owner is alive, and `await_stopped` polling every 100 ms with a 10 s timeout (research R14); makes T037 pass
- [X] T041 [US3] Add graceful stop to `crates/actrader/src/instance.rs`: poll `<id>.stop` every 100 ms and listen for `ctrl_c` and SIGTERM (`tokio::signal::unix`); all paths run Stopping (persisted) → drop listener (port released) → Stopped (`stopped by operator` or `stopped by signal`) → set `stopped_at` → delete stop marker → release lock → exit 0; stop during Starting ends Stopped; print the stop line from contracts/cli.md; makes T039 pass
- [X] T042 [P] [US3] Implement list/status renderers and JSON views (`ListOutput`, `StatusOutput`, `InstanceSummary`, `InstanceStatus` from `data-model.md` §6) in `crates/actrader/src/output.rs`; stdout carries only the single JSON document with `--json`; makes T038 pass
- [X] T043 [US3] Add `list [--json]`, `status <ID> [--json]`, and `stop <ID>` subcommands to `crates/actrader/src/cli.rs` and dispatch them in `crates/actrader/src/main.rs` with the behaviour and exit codes from contracts/cli.md "stop" table (unknown id → 3, stop timeout → 1 with `actrader status <id>` hint, Failed/Stopped → 0); makes T036 pass (depends on T040–T042)

**Checkpoint**: US1–US3 work independently; the full Instance lifecycle is manageable from any terminal.

---

## Phase 6: User Story 4 - Layered configuration with visible provenance (Priority: P2)

**Goal**: Defaults → `config.toml` → profile → command line, with every printed value labelled by the layer that supplied it; unknown settings and profiles are refused.

**Independent Test**: With `config.toml` setting allocation, a profile overriding it, and `--allocation` overriding the profile, each start shows the winning value and its source; removing a layer reveals the previous layer's value.

### Tests for User Story 4 (write first, confirm failing)

- [X] T044 [P] [US4] Write `crates/actrader/tests/config_layers.rs` covering US4 scenarios 1–7 and SC-006: all-default labels; `config.toml` value labelled `account configuration (<path>)`; profile beats account and is labelled `profile <name> (<path>)`; command line beats profile; removing each layer reveals the earlier value; the same provenance appears in `status --json` `settings[].source` and on the dashboard `limit-<key>` fields; missing profile exits 2 naming it and listing found profiles (or "none found"); unknown key at top level and inside `[limits]` is refused naming key and file; `pair`/`interval` in a file refused as unknown; TOML float for `allocation` or a limit refused with "write decimal values in quotes"; out-of-bounds file limit names setting, range, and source file; `approval_expiry` in a profile longer than the interval names both settings and both sources; invalid TOML and unreadable file name the path; absent files are not an error
- [X] T045 [P] [US4] Write file-parsing unit tests in `crates/actrader/src/config/file.rs` (`#[cfg(test)]`): schema from contracts/config-file.md accepted, `deny_unknown_fields` at both levels, float rejection per field, integer and string forms for `allocation`, `port`, and every limit unit, `entries_per_day` integer only, error text names key and file

### Implementation for User Story 4

- [X] T046 [US4] Implement TOML layer parsing in `crates/actrader/src/config/file.rs`: serde structs with `#[serde(deny_unknown_fields)]`, float detection mapped to the quoted-decimal message, conversion into `SettingsLayer` using the `config/limits.rs` parsers and the `Allocation`/`DashboardPort` types (`data-model.md` `Allocation`, `DashboardPort`), error mapping from `toml` key paths to "setting `<key>` in `<file>`" (research R9); makes T045 pass
- [X] T047 [US4] Add layer discovery to `crates/actrader/src/config/resolve.rs`: load optional `config.toml` and, when `--profile` is given, `profiles/<name>.toml` via `crates/actrader/src/paths.rs`; validate `ProfileName` (`data-model.md` `ProfileName`); unknown profile error lists found profiles; unreadable or malformed file errors name the path; stamp `Source::AccountConfig`/`Source::Profile` with paths; layers feed the existing `resolve()` in order (depends on T046)
- [X] T048 [US4] Add `--profile <NAME>` to the `start` subcommand in `crates/actrader/src/cli.rs` and pass it through `crates/actrader/src/main.rs`; ensure the summary, `status`, JSON `settings[].source` objects (`kind`, `profile`, `path`), and dashboard `limit-<key>` cells render the correct source labels in `crates/actrader/src/output.rs` and `crates/actrader/src/dashboard.rs`; makes T044 pass

**Checkpoint**: All four user stories independently functional.

---

## Phase 7: Polish & Cross-Cutting Concerns

**Purpose**: Whole-feature verification and gates.

- [X] T049 [P] Add a cross-command test in `crates/actrader/tests/lifecycle.rs` asserting no output of `start`, `list`, `status`, `stop`, or any error contains ANSI escape bytes, and that `--json` stdout parses as exactly one JSON document (SC-007, FR-008)
- [X] T050 [P] Add a test in `crates/actrader/tests/start.rs` asserting files the product creates are owner-only (dirs `drwx------`, records and locks `-rw-------`) per quickstart.md §5 (FR-015, NFR-3.9)
- [X] T051 Run the scenarios in `specs/001-cli-walking-skeleton/quickstart.md` §§2–5 manually against `target/release/actrader` in a sandbox `ACTRADER_HOME` and fix any discrepancy found in code or in quickstart.md
- [X] T052 Run `mise run check` (fmt, clippy `-D warnings`, nextest, release build) and `mise run deny`; fix findings; confirm `Cargo.lock` is committed and the workspace has exactly one `[[bin]]`

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (Phase 1)**: no dependencies; T001 first, then T002 (test written and seen failing), T003–T005 parallel after it, T006 after T003, T007 last.
- **Foundational (Phase 2)**: depends on Phase 1; T008–T016 are mutually parallel; T017 depends on T012–T016. Blocks all stories.
- **US1 (Phase 3)**: depends on Phase 2. No dependency on other stories.
- **US2 (Phase 4)**: depends on Phase 2 and extends files created in US1 (`resolve.rs`, `cli.rs`, `instance.rs`, `main.rs`); do after US1.
- **US3 (Phase 5)**: depends on US1 (store write path, run loop, CLI/main skeleton); independent of US2 in behaviour.
- **US4 (Phase 6)**: depends on US1 (`resolve()`) and US2 (`validate()`, error source reporting); extends `resolve.rs`, `cli.rs`, `output.rs`, `dashboard.rs`.
- **Polish (Phase 7)**: depends on all stories.

### Story Completion Order

```text
Setup → Foundational → US1 (MVP) → { US2, US3 } → US4 → Polish
```

US2 and US3 touch overlapping files (`cli.rs`, `main.rs`, `instance.rs`); run them in parallel only with separate branches or sequentially in the order US2 → US3.

### Within Each Story and Each Task

- Tests first in every phase; run and confirm they fail; then implementation. A task that carries its own tests writes them and sees them fail before implementing.
- Types and store before run loop; run loop before CLI wiring; `main.rs` wiring last.
- Commit after each task or logical group.

### Parallel Opportunities

- Phase 1: T003, T004, T005.
- Phase 2: T008–T016 (nine different files).
- US1: tests T018, T019, T020, T021, T022 together; then T025 and T027 in parallel with the T023→T024 chain.
- US3: tests T036, T037, T038, T039 together; T042 parallel with T040.
- US4: tests T044, T045 together.
- Polish: T049, T050.

### Parallel Example: Foundational

```text
Task: "Implement AppError in crates/actrader/src/error.rs"            (T008)
Task: "Implement Clock in crates/actrader/src/clock.rs"               (T009)
Task: "Implement InstanceId/IdGenerator in crates/actrader/src/ids.rs" (T010)
Task: "Implement paths in crates/actrader/src/paths.rs"               (T011)
Task: "Implement Pair in crates/actrader/src/domain/pair.rs"          (T012)
Task: "Implement limits table in crates/actrader/src/config/limits.rs" (T016)
```

### Parallel Example: User Story 1 tests

```text
Task: "Integration helpers in crates/actrader/tests/common/mod.rs"    (T018)
Task: "Start scenarios in crates/actrader/tests/start.rs"             (T019)
Task: "Dashboard unit tests in crates/actrader/src/dashboard.rs"      (T020)
Task: "Store write unit tests in crates/actrader/src/store.rs"        (T021)
```

---

## Implementation Strategy

### MVP First (User Story 1 only)

1. Complete Phase 1 and Phase 2.
2. Complete Phase 3 (US1); stop and validate with `quickstart.md` start scenarios.
3. Demo: start an Instance, open the printed page, see state Running.

### Incremental Delivery

1. Setup + Foundational → skeleton and pure building blocks.
2. US1 → runnable Instance and dashboard (MVP).
3. US2 → safe input handling (needed before anyone relies on it).
4. US3 → manage Instances (list/status/stop, crash detection).
5. US4 → layered configuration and provenance.
6. Polish → cross-cutting tests, quickstart run, gates.

Nothing in this feature trades, places orders, or opens outbound connections; all tests are hermetic (loopback only).

---

## Notes

- `[P]` tasks touch different files and have no dependency on incomplete tasks.
- Do not introduce `unsafe`, floats for money, TLS crates, or extra binaries (Constitution V, IV).
- Cite requirement IDs (FR-xxx, RP-9, NFR-x) in commit messages and test names where a task maps to one.
