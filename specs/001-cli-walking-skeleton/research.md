# Phase 0 Research: CLI Walking Skeleton

Feature: `001-cli-walking-skeleton` · Spec: [spec.md](./spec.md) · Plan: [plan.md](./plan.md)

Every Technical Context unknown is resolved below. Format per item: **Decision / Rationale /
Alternatives considered**. Crate versions are pinned exactly in `Cargo.lock` when first added
(constitution: Technology Stack); the major versions named here are the intended lines.

---

## R1. Toolchain and workspace shape

- **Decision**: Rust 1.100.1 stable, edition 2024, pinned in the existing `mise.toml`. A Cargo
  workspace at the repository root (`Cargo.toml` with `[workspace] members = ["crates/actrader"]`,
  `resolver = "3"`) containing one package `actrader` that has a library target (`src/lib.rs`) and
  exactly one binary target (`src/main.rs`, binary name `actrader`). Workspace-level
  `[workspace.lints.rust] unsafe_code = "forbid"` plus `#![forbid(unsafe_code)]` in `lib.rs` and
  `main.rs`. `Cargo.lock` committed; all gates run with `--locked` via the existing mise tasks.
- **Rationale**: Constitution V requires one workspace and one binary target. A lib + bin split
  inside the single package lets integration tests and later features call the library without
  adding a second binary. One crate keeps feature 001 minimal (Principle IX); later features may
  add library crates under `crates/` without changing the binary count.
- **Alternatives considered**: several crates now (`actrader-config`, `actrader-store`, …) —
  rejected as speculative structure; a binary-only package — rejected because integration tests
  could then only drive the process, not unit-test modules from `tests/`.

## R2. Program name

- **Decision**: Executable named `actrader` ("agentic crypto trader").
- **Rationale**: The macro-spec never names the program. `act` collides with the widely installed
  `nektos/act` GitHub Actions runner; `actrader` is short, unique, and descriptive.
- **Alternatives considered**: `act` (collision), `agentic-crypto-trader` (too long to type).

## R3. Command-line parsing

- **Decision**: `clap` 4 (derive API). Subcommands `start`, `list`, `status`, `stop`. Pair and
  interval are required positional arguments of `start`. Colour forced off
  (`ColorChoice::Never`). `--json` switch on `list` and `status`. Repeatable
  `--limit <key>=<value>` for limit overrides. No argument accepts a secret (FR-010).
- **Rationale**: De-facto standard, already present in the build cache, generates `--help`, and
  usage errors go to stderr with a non-zero exit. Forcing colour off guarantees escape-free
  output regardless of terminal (FR-008, SC-007).
- **Alternatives considered**: `argh`/`lexopt` (smaller but hand-rolled help and validation
  messages); flags `--pair/--interval` instead of positionals (FR-1.1 calls them "the two required
  parameters"; positionals keep the common path short: `actrader start BTC/USDT 1h`).

## R4. Async runtime and placeholder HTTP server

- **Decision**: `tokio` 1 (features `rt-multi-thread`, `macros`, `net`, `signal`, `time`, `sync`,
  `fs`) and `axum` 0.8 for the dashboard. Listener bound to `127.0.0.1` only. One route
  `GET /` rendering HTML from the current shared state (`Arc<RwLock<InstanceView>>`); everything
  else 404, non-GET on `/` → 405. HTML built with `format!` and an in-crate HTML escaper, no
  template engine and no asset files (FR-026).
- **Rationale**: Every later feature (exchange websockets, agent calls, real dashboard) needs
  async I/O; choosing tokio + axum now avoids a rewrite. axum pulls hyper only — no TLS and no
  native libraries. Loopback-only bind satisfies NFR-3.2 / Constitution VII.
- **Alternatives considered**: `tiny_http` on std threads (lighter, but a second HTTP stack would
  be needed once the real dashboard lands); `hyper` directly (more boilerplate, no gain);
  binding `localhost` (may resolve to `::1` or both — explicit `127.0.0.1` is unambiguous).

## R5. TLS

- **Decision**: No TLS client or server is linked in this feature (no outbound connections, no
  remote dashboard). `deny.toml` bans `openssl`, `openssl-sys`, and `native-tls` now so later
  features must use `rustls` (Constitution V).
- **Rationale**: Adding `rustls` without a use would violate Principle IX; the ban enforces the
  stack choice mechanically from day one.
- **Alternatives considered**: pre-adding `rustls` — rejected as speculative.

## R6. Port selection

- **Decision**: Validate the full configuration, then bind the listener **before** creating the
  Instance record. Unpinned → bind `127.0.0.1:0` and read the OS-assigned port. Pinned →
  bind exactly that port (1024–65535 validated earlier); `AddrInUse` → error "port N is already
  in use", exit 1, no record written. `AddrNotAvailable`/other bind errors → "no free local port
  is available", exit 1.
- **Rationale**: OS assignment is collision-free across concurrent starts (edge case "Concurrent
  starts") and satisfies "free port at random" (FR-018). Binding before the record exists means a
  port failure never leaves a Starting record (edge case "Pinned port in use").
- **Alternatives considered**: pick a random number and probe — racy between probe and bind;
  write the record first then mark Failed on bind error — leaves visible Failed clutter for a
  pure input problem.

## R7. Instance identifier

- **Decision**: UUID version 7 (`uuid` 1, features `v7`, `serde`), rendered lower-case hyphenated
  (36 chars). Generation goes through an injected `IdGenerator` trait (tests use a deterministic
  sequence). The record file is created with `OpenOptions::create_new(true)`, so an identifier
  that already exists on disk is never reused: on the (practically impossible) collision a new id
  is drawn.
- **Rationale**: Time-ordered, globally unique without coordination between processes, and
  `create_new` makes "never reused on the machine" (FR-017) a filesystem guarantee. Injection
  satisfies Constitution VI (randomness injected).
- **Alternatives considered**: ULID (equivalent, extra crate); sequential counter file (needs a
  global lock and breaks if the counter file is lost); short random ids (collision risk).

## R8. Per-user locations and overrides

- **Decision**: One root directory, `ACTRADER_HOME` if set, otherwise the platform per-user data
  location from the `directories` crate (`ProjectDirs::from("", "", "actrader")`):
  configuration in `config_dir()` (Linux `~/.config/actrader`, macOS
  `~/Library/Application Support/actrader`) and state in `data_local_dir()`. With
  `ACTRADER_HOME=<dir>`, configuration is `<dir>/config` and state is `<dir>/state`. Layout:
  - `<config>/config.toml` — account-level configuration (optional)
  - `<config>/profiles/<name>.toml` — named profiles (optional)
  - `<state>/instances/<id>.json` — Instance record
  - `<state>/instances/<id>.lock` — liveness lock
  - `<state>/instances/<id>.stop` — stop request marker (transient)
  Directories created with mode `0700`, files with `0600` (`std::os::unix::fs::OpenOptionsExt` /
  `DirBuilderExt`, no unsafe). Existing directories/files with group/other bits are tightened to
  owner-only when the product creates or rewrites them.
- **Rationale**: XDG/Apple conventions via a maintained crate; one override variable makes the
  test suite hermetic (each test uses its own temp `ACTRADER_HOME`). Owner-only permissions meet
  NFR-3.9 / FR-015.
- **Alternatives considered**: `dirs`/`etcetera` (equivalent; `directories` gives the
  project-scoped helper directly); hard-coded `~/.actrader` (ignores platform conventions).

## R9. Configuration file format and parsing

- **Decision**: TOML (`toml` crate, `serde` derive with `#[serde(deny_unknown_fields)]`). Both
  account configuration and profiles share one schema (see
  [contracts/config-file.md](./contracts/config-file.md)). Decimal values (allocation, percentages,
  ratio) are written as TOML **strings** (`"1.5"`, `"1%"`) or integers; TOML floats are rejected
  with "write decimal values in quotes, e.g. \"1.5\"" naming the setting and file. Durations are
  strings with unit (`"60s"`, `"30m"`). `pair` and `interval` are not valid keys in files
  (FR-011a) and are reported as unknown settings.
- **Rationale**: TOML is the Rust ecosystem's configuration norm, human-editable, and has a
  strict serde mapping. Rejecting floats keeps Constitution IV (no binary floating point near
  money) and avoids silent precision loss. `deny_unknown_fields` satisfies US4-AS6. Parse errors
  from `toml` include the key path, which is mapped to "setting `<key>` in `<file>`".
- **Alternatives considered**: YAML (implicit typing pitfalls, unmaintained `serde_yaml`); JSON
  (no comments, unfriendly for operators); accepting floats and converting (precision loss, e.g.
  `0.1`).

## R10. Layered resolution and provenance

- **Decision**: Each settable key resolves independently: start from the built-in default, then
  apply account config, then the profile, then command-line values; the last layer that sets
  the key wins and its `Source` is recorded: `Default`, `AccountConfig { path }`,
  `Profile { name, path }`, `CommandLine`. `pair`/`interval` always have source `CommandLine`.
  Validation runs on the fully resolved set (types and bounds per key, then cross-key checks such
  as approval expiry ≤ interval) and **collects all errors** before reporting, each naming the
  setting and source. The derived approval-expiry default (min(30 min, interval)) is labelled
  `default`.
- **Rationale**: Mirrors FR-14.1 exactly and gives SC-006 its testable provenance. Reporting all
  errors at once saves the Operator repeated attempts.
- **Alternatives considered**: `figment`/`config` crates — they merge layers well but lose
  per-key source metadata in a form we need to print, and add weight; fail-fast on first error
  (worse UX).

## R11. Exact decimals and limit values

- **Decision**: `rust_decimal` 1 (feature `serde-str`) for allocation and every percentage and
  ratio. Limits are a typed table of 13 `LimitSpec { key, label, unit, default, tightest,
  loosest }` with units `Percent`, `Ratio`, `Seconds`, `Minutes`, `Count`. Bounds are inclusive
  and checked as `min(tightest, loosest) ≤ v ≤ max(tightest, loosest)` because "tightest" is
  numerically larger for reward-to-risk (3.0 vs 1.0). Allocation: `> 0`, scale ≤ 8.
- **Rationale**: Constitution IV forbids floats for money; using the same type for percentages
  keeps the policy engine (later) float-free. Table-driven limits make RP-9 a single source and
  give one pass/one fail test per row cheaply (sets the Principle III pattern).
- **Alternatives considered**: `bigdecimal` (heavier, arbitrary precision unnecessary); storing
  basis points as integers (awkward for user-facing values like `0.05%`).

## R12. Instance record storage and atomicity

- **Decision**: One JSON document per Instance (`serde_json`), carrying `schema_version: 1`.
  Every write is atomic: write `<id>.json.tmp` (mode 0600), `fsync`, `rename` over the target.
  The first write uses `create_new` on the final name to reserve the identifier. The record keeps
  an append-only `transitions` list (state, reason, at) plus the current state for quick reads.
  Unreadable/corrupt records are reported by `list` as an entry with state `unreadable` on stderr
  (human: warning line on stderr; JSON: listed under an `errors` array) and never abort the list.
- **Rationale**: Separate invocations must see each other's Instances (Assumption "Instance
  records"); per-file records avoid a global write lock and keep one Instance's corruption from
  affecting another (FR-020). `schema_version` sets up the Constitution VIII migration rule.
  Atomic rename prevents torn reads by concurrent `list`.
- **Alternatives considered**: SQLite (`rusqlite` bundles C — native code and heavier than this
  feature needs; may come with the audit-trail feature); a single `instances.json` (global lock,
  shared corruption blast radius).

## R13. Detecting a dead Instance process

- **Decision**: Advisory file lock using the standard library (`File::try_lock`, stable since
  Rust 1.89). The Instance process creates `<id>.lock` and holds an **exclusive** lock for its
  whole life, acquired **before** the record is written as Starting. A reader (list/status/stop)
  that finds a record in Starting/Running/Stopping calls `try_lock` on the lock file:
  `WouldBlock` → alive; acquired → owner is gone, so it re-reads the record **while holding the
  lock** and, if still non-terminal, appends the transition to Failed with reason
  "process exited without a clean stop" and the detection time (UTC), persists it, then releases.
  A missing lock file for a non-terminal record is treated the same way. The owning process
  releases its lock only after persisting Stopped/Failed.
- **Rationale**: The OS drops the lock when the process dies for any reason (kill -9, crash,
  power loss followed by reboot), so detection is exact and immune to PID reuse; it needs no
  `unsafe`, no `libc`, and no extra crate. Re-reading under the lock serialises concurrent
  detectors so the Failed transition is written once.
- **Alternatives considered**: PID file + `kill(pid, 0)` (PID reuse false-positives, needs
  `libc`/`rustix`); heartbeat timestamps (latency and clock dependence); a supervisor daemon
  (out of scope, foreground was chosen in clarification).

## R14. Stop mechanism and signals

- **Decision**: `actrader stop <id>` creates `<id>.stop` (mode 0600, content = requested reason
  and time) after checking the Instance is alive, then polls the record every 100 ms until it is
  Stopped (timeout 10 s → error explaining the Instance did not confirm, exit 1, record left as
  is so the next list re-evaluates liveness). The Instance's run loop watches for the stop file
  with a 100 ms `tokio::time::interval`, and also listens for `tokio::signal::ctrl_c()` and
  SIGTERM (`tokio::signal::unix`). All three paths run the same graceful stop: transition to
  Stopping (persisted), stop accepting HTTP connections and drop the listener (port released),
  transition to Stopped with reason "stopped by operator" (stop action) or "stopped by signal"
  (signal), record `stopped_at`, delete the stop marker, release the lock, exit 0. Output on
  stop states "no open positions or orders" (FR-023).
- **Rationale**: File-based request needs no IPC endpoint, keeps the dashboard read-only
  (FR-027), works across processes without sending signals (which would need `libc`/`rustix`),
  and distinguishes operator stops from signal stops in the reason. 100 ms polling keeps the
  stop well under SC-004 expectations.
- **Alternatives considered**: Unix domain control socket (works, but path-length limits on macOS
  temp dirs and more code); sending SIGTERM to a stored PID (PID reuse risk, needs extra crate,
  loses the reason distinction); a `POST /stop` on the dashboard (violates FR-027).

## R15. Injected clock

- **Decision**: `trait Clock: Send + Sync { fn now(&self) -> OffsetDateTime }` with
  `SystemClock` and a test `FixedClock`/`SteppingClock`. Timestamps use the `time` crate
  (`OffsetDateTime` in UTC, serialised RFC 3339 with `Z`).
- **Rationale**: Constitution VI requires an injected clock; NFR-5.4 requires UTC. `time` is
  smaller than `chrono` and has first-class RFC 3339 serde.
- **Alternatives considered**: `chrono` (larger API, historic soundness advisories);
  `std::time::SystemTime` (no calendar formatting).

## R16. Errors, exit codes, and logging

- **Decision**: Library errors as a `thiserror` 2 enum (`AppError`) where every variant renders
  three parts: what happened, what the program did, what the Operator should do (NFR-7.4).
  `main` maps errors to exit codes: `0` success, `1` runtime failure (port in use, storage,
  timeout), `2` invalid input/configuration (including clap usage errors), `3` Instance not
  found. All errors print to stderr; stdout carries only results. Operational logs via
  `tracing` + `tracing-subscriber` (fmt, `with_ansi(false)`, `env-filter`), written to stderr,
  default level `warn`, overridable with `ACTRADER_LOG`.
- **Rationale**: Distinct codes let scripts tell bad input from environment problems.
  Constitution VIII mandates `tracing` and separation from records. No `anyhow` in the library so
  error variants stay typed and testable.
- **Alternatives considered**: single exit code 1 for all failures (less scriptable); `anyhow`
  everywhere (loses typed matching in tests).

## R17. Testing strategy

- **Decision**: `cargo nextest` via `mise run test`. Unit tests inside modules (pair/interval
  parsing, limit table — one pass + one fail per RP-9 row, layer resolution with all four
  sources, state machine transitions, HTML escaping, JSON rendering). Integration tests in
  `crates/actrader/tests/` drive the built binary (`assert_cmd`, `predicates`, `tempfile`) with an
  isolated `ACTRADER_HOME` per test; a helper spawns `actrader start` as a child, reads the
  summary from its stdout, and performs HTTP GETs with a ~20-line raw `TcpStream` client (no HTTP
  client dependency). Crash = `Child::kill()`; signal = `kill -TERM <pid>` through
  `std::process::Command`. Property tests (`proptest`) for pair parsing and decimal-bound
  validation. All tests hermetic: loopback only, no external network.
- **Rationale**: Constitution VI (test-first, hermetic, deterministic). Real-process tests are
  the only honest way to prove cross-process list/stop/crash detection.
- **Alternatives considered**: `insta` snapshots for human output (useful, but adds review
  churn; plain assertions suffice for this size); `reqwest` as a dev-dependency (pulls TLS
  stacks for no reason).

## R18. Static, self-contained binary

- **Decision**: The dependency set is pure Rust (no C libraries besides the platform C runtime),
  so `cargo build --release --locked` yields one self-contained executable with no runtime,
  interpreter, or asset directory (SC-008). Fully static linking (Linux
  `x86_64-unknown-linux-musl`) is supported by this dependency set but adding the musl target to
  `mise.toml` and the release recipe is deferred to the release-packaging feature; feature 001's
  gate is the standard `mise run build`.
- **Rationale**: Meets Constitution V's "self-contained executable"; macOS cannot link libSystem
  statically anyway, so a host build is the portable baseline.
- **Alternatives considered**: adding the musl target now — extra toolchain download in every
  session for no feature-001 requirement.

## R19. Supply-chain policy

- **Decision**: Add `deny.toml`: licences allow-list (MIT, Apache-2.0, Apache-2.0 WITH
  LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib), bans
  `openssl`/`openssl-sys`/`native-tls`, advisories deny, sources restricted to crates.io.
  `mise run deny` runs it.
- **Rationale**: Constitution "Dependencies" asks for licence/advisory gating; the existing mise
  task needs a config to be meaningful.
- **Alternatives considered**: none worth recording.

## R20. Supported platforms

- **Decision**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64). Windows is not a target in
  this feature (file-permission and signal code uses Unix APIs, gated with `#[cfg(unix)]`).
- **Rationale**: The product runs on an always-on personal machine; the build container is
  Linux and the operator's workstation is macOS. Unix permissions are how NFR-3.9 is met.
- **Alternatives considered**: Windows support now — needs ACL handling for NFR-3.9; deferred.
