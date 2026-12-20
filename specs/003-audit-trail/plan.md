# Implementation Plan: Append-Only Audit Trail

**Branch**: `feature/003-audit-trail` | **Date**: 2026-12-20 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/003-audit-trail/spec.md`

## Summary

Every closed candle of a Running Instance's own interval produces exactly one Decision Record,
written durably to a per-Instance, append-only, SHA-256 hash-chained trail before the cycle is
treated as complete. The Operator checks the trail with a new `actrader verify <ID> [--json]`
action that streams the trail, compares it with a checkpoint kept beside the lifecycle record,
and names the first failing entry and failure kind. A trail write failure moves the Instance to
**Halted** (new reachable state) — no further cycles, dashboard keeps serving, `stop` still works.
Each Instance also gets a structured JSON operational log (separate file, never halts) with
per-cycle stage timings, and a raw market-data store whose bid/ask observations are compacted to
per-candle summaries after one year.

Technical approach (details in [research.md](./research.md)): new `audit` module in the existing
`actrader` crate — JSON Lines trail with envelope `{v, seq, kind, prev, entry, hash}` where the
hash covers the exact stored entry bytes (A1, A2); `fdatasync` per append then atomic checkpoint
replace (A4, A5); exclusive `File::try_lock` single writer, shared-lock probe for live-writer
detection in verify (A6); read-side format upgrades only, committed v1 fixture (A7); a cycle
runner driven by a new `MarketState` action `CandleClosed` (A8); state machine extended with
`Running→Halted`, `Halted→Stopping|Failed` (A9); a switchable `FailingSink` for hermetic halt
tests (A10); `jiff` for local-time display with zone names (A11); a second `tracing-subscriber`
JSON layer for the operational log (A12); day-segmented market-data files with idempotent
compaction (A15). New crates: `sha2`, `jiff` (both pure Rust).

Assumptions recorded (spec ambiguities resolved without a human):

- **Entry-missing vs inserted classification** uses `seq` continuity plus `prev` link (A3): a
  forward `seq` jump reports "entry before this one is missing"; a backward/duplicate `seq` or a
  broken `prev` at the expected `seq` reports "out of order or inserted". Rejected: classifying by
  hash mismatch alone (cannot distinguish the spec's kinds).
- **Verify may tighten permissions** (FR-036) although FR-016 says verify modifies no file: we
  read FR-016 as "no content change"; mode tightening is a metadata change the spec explicitly
  asks status and verify to perform. Rejected: warn-only in verify (contradicts FR-036).
- **Migration under a hash chain** is read-side only (A7): stored bytes are never rewritten,
  later versions decode old formats and upgrade in memory. Rejected: rewrite-and-rechain (would
  destroy tamper evidence).
- **Record store location** is `state/records/<id>/`, with the checkpoint at
  `state/instances/<id>.checkpoint.json` ("beside the lifecycle record") (A13). Rejected: all
  files under `instances/` (mixes large growing files with 001's small listed records).
- **Compaction granularity** is whole UTC days (intervals ≤ 1d never straddle days), so raw
  data is kept for at least one year and at most one year plus one day (A15).
- **Halt manual test** uses a full filesystem/quota rather than `chmod` (an open descriptor
  ignores later mode changes); hermetic tests use `FailingSink`.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing — `tokio`, `axum` 0.8, `clap` 4, `serde`/`serde_json`,
`rust_decimal`, `time`, `thiserror`, `tracing`, `tracing-subscriber`, `uuid` (v7), `reqwest`/
`tokio-tungstenite` (rustls, unchanged); new — `sha2` 0.10 (hash chain), `jiff` 0.2 (local time
zone display only); feature flags — `serde_json/raw_value`, `tracing-subscriber/json`; dev-only —
`jiff` with `tzdb-bundle-always` for zone tests. No OpenSSL, no C code (research A20).

**Storage**: Local files under the 001 state directory, all owner-only: `records/<id>/trail.jsonl`
(append-only hash-chained JSON Lines), `records/<id>/oplog.jsonl`, `records/<id>/market/`
(candles per interval + daily bid/ask segments and summaries), `instances/<id>.checkpoint.json`
(atomic replace). 001 record schema unchanged except new reachable state `Halted` (A13).

**Testing**: `cargo nextest` via `mise run test` — hermetic: `FakeExchange` (002), `ManualClock`,
fixed `IdGenerator`, `FailingSink` for unwritable store, tempdir `ACTRADER_HOME`; spawned-binary
tests with the 002 loopback Binance stub; committed fixture trail `tests/fixtures/audit/trail-v1/`;
`proptest` for chain verify (random tamper position/kind → correct first failing entry); release
`#[ignore]` 100 k-entry performance test; new `mise run fixtures-audit` regenerates fixtures.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64) — Unix permission modes
and `flock`-style std file locks (as 001).

**Project Type**: Single-binary CLI with an embedded loopback dashboard (one Cargo workspace,
package `actrader`, lib + one bin).

**Performance Goals**: 100,000-entry trail verifies in < 60 s (release, CI runner class; SC-002);
record write (serialise + `fdatasync` + checkpoint replace) well under 100 ms on SSD so a cycle
never overlaps the next close of a 5 m interval; status audit section O(1) (checkpoint + tail).

**Constraints**: verify memory independent of trail length (streaming, FR-017); no in-place edits
ever (FR-006); durable before complete (FR-008); verify never writes content (FR-016); all times
UTC stored, local+zone displayed (FR-018/019); injected clock and id generator (FR-020); log
failures never halt (FR-025); owner-only modes 0700/0600 (FR-036).

**Scale/Scope**: one trail per Instance, one record per candle (5 m interval ≈ 105 k records/year,
~3–6 KiB each); a handful of Instances per machine; 5 user stories, 37 FRs, 11 SCs.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-design evaluation (Phase 0 entry) — all gates pass; no violations.

- [x] **I. Reasoning separated from authority** — N/A for agent code: no AI model call, agent, or
  order path is added; records carry "none (no agents in this version)". Stored JSON is read back
  into typed `serde` structs with `deny_unknown_fields`; nothing is executed.
- [x] **II. Safety survives the process** — strengthened: a cycle is complete only after the
  record is durable (`fdatasync`), and a write failure halts the Instance so nothing dependent
  proceeds (A4, A9); no order, withdrawal, transfer, or account path exists.
- [x] **III. Operator-owned hard limits, proven by tests** — N/A: Policy Engine not built or
  changed; active limit values are only *recorded* in each Decision Record.
- [x] **IV. Exact money and exchange neutrality** — snapshot decimals stored as strings from
  `rust_decimal` (no floats); the audit module consumes 002's neutral `MarketView`, never Binance
  types (neutrality test extended to `src/audit/`); every stored timestamp is UTC.
- [x] **V. Single static Rust binary** — same workspace, one package, one `[[bin]]`; new crates
  `sha2` and `jiff` are pure Rust (no OpenSSL/C); `#![forbid(unsafe_code)]` stays; `verify` has
  colour-free human output, `--json`, stderr errors, non-zero exits per 001 table.
- [x] **VI. Test-first, hermetic, deterministic** — tests written first per story; default suite
  uses `FakeExchange`, `ManualClock`, fixed id generator, `FailingSink` (A10); no real network;
  100 k performance test `#[ignore]`d; new lifecycle transitions covered by state-machine tests.
- [x] **VII. Secrets and least privilege** — no credential exists or is stored; a test scans
  trail, log, and market store for credential-like content (FR-029); all new dirs 0700, files
  0600 with warn-and-tighten (A14); dashboard stays loopback and read-only; no telemetry.
- [x] **VIII. Append-only audit and observability** — this feature implements it: hash-chained,
  append-only trail, corrections as new entries, checkpoint-based truncation detection,
  record-format version per entry with committed fixture and read-side migration (A2, A5, A7);
  operational log via `tracing`, levelled, separate file (A12); errors use what/done/fix wording.
- [x] **IX. Simplicity and version-1 scope** — no new crate in the workspace, no database, no
  export/search/analytics, no resume; the only new internal seam (`TrailSink`) is required by the
  spec's "fake store unwritable on demand" test (A10).
- [x] **Technology stack & toolchain** — tools via mise only; new task `fixtures-audit` in
  `mise.toml`; `sha2`/`jiff` added to `Cargo.toml` + `Cargo.lock` in the PR that uses them;
  `deny.toml` licence allow-list covers them (jiff via `MIT` of `Unlicense OR MIT`); `--locked`.
- [x] **Quality gates** — fmt, clippy `-D warnings`, nextest (hermetic), release build, cargo-deny
  remain PR gates; record-storage change ships tests proving append-only, durability-before-
  complete, and halt-on-failure (governance rule for record storage).

Post-design re-check (after Phase 1): re-evaluated against [data-model.md](./data-model.md) and
[contracts/](./contracts/) — still passing. Design points touching principles: hashing exact
stored bytes instead of canonical JSON (VIII/NFR-10.5 — no false tamper after serde upgrades);
checkpoint in its own file rather than in the 001 record (VIII — no 001 schema migration);
`jiff` used only at the display edge, `time` remains the storage type (IV, IX); `FailingSink`
compiled into the library but unreachable from the CLI (VI — no test hook in operator surface).

## Project Structure

### Documentation (this feature)

```text
specs/003-audit-trail/
├── plan.md              # This file
├── research.md          # Phase 0 output (A1–A20)
├── data-model.md        # Phase 1 output
├── quickstart.md        # Phase 1 output (validation guide)
├── contracts/           # Phase 1 output
│   ├── cli.md                      # verify action; start/list/stop/status changes
│   ├── verify-report.schema.json   # verify --json document
│   ├── trail-entry.schema.json     # one trail line (record-format v1)
│   ├── checkpoint.schema.json      # instances/<id>.checkpoint.json
│   ├── oplog.md                    # operational log line format and events
│   └── dashboard.md                # Halted dashboard + audit line
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 output (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
Cargo.toml                          # workspace deps: + sha2, jiff; serde_json "raw_value"; tracing-subscriber "json"
deny.toml                           # verify licences of sha2/jiff deps accepted (no widening expected)
mise.toml                           # + task fixtures-audit
crates/actrader/
├── Cargo.toml                      # + sha2, jiff; dev: jiff (tzdb-bundle-always)
├── src/
│   ├── lib.rs                      # + pub mod audit;
│   ├── main.rs                     # + verify dispatch; per-Instance oplog layer wiring
│   ├── cli.rs                      # + Command::Verify(VerifyArgs { id, json })
│   ├── clock.rs                    # + local-time display helper (jiff TimeZone injected)
│   ├── paths.rs                    # + records_dir(id), trail_file, oplog_file, market_store_dir, checkpoint_file
│   ├── store.rs                    # crash detection covers Halted; list shows address for Halted
│   ├── instance.rs                 # create record store before Starting record; spawn cycle runner + compaction; halt handling
│   ├── output.rs                   # verify human/JSON rendering; status Audit section + JSON `audit`
│   ├── dashboard.rs                # Halted reason + audit line
│   ├── error.rs                    # store-creation, trail-locked, verify-finding (exit 1) constructors
│   ├── domain/state.rs             # + Running→Halted, Halted→Stopping, Halted→Failed
│   ├── market/state.rs             # + Action::CandleClosed { close_time } for own interval
│   ├── market/driver.rs            # forwards CandleClosed + book/candle observations to audit
│   └── audit/
│       ├── mod.rs                  # RECORD_FORMAT_VERSION, public API
│       ├── envelope.rs             # Envelope, hash computation (sha2, RawValue)
│       ├── record.rs               # DecisionRecord, Correction, MarketSnapshot, Outcome (v1 types)
│       ├── formats.rs              # per-version decoders + read-side upgrade
│       ├── trail.rs                # TrailWriter (lock, append, fdatasync), TrailSink, FileSink, FailingSink
│       ├── checkpoint.rs           # Checkpoint read / atomic write
│       ├── verify.rs               # streaming verifier, FailureKind, VerificationReport
│       ├── cycle.rs                # cycle runner: dedup, lateness, snapshot by value, halt on error
│       ├── oplog.rs                # JSON tracing layer, failure-counting MakeWriter
│       ├── market_store.rs         # raw candles + throttled book observations
│       ├── retention.rs            # day-segment compaction (idempotent)
│       └── perms.rs                # owner-only inspect + tighten
└── tests/
    ├── audit_cycle.rs              # US1
    ├── audit_verify.rs             # US2 library-level tamper matrix + proptest + #[ignore] 100k
    ├── verify_cli.rs               # US2 CLI exit codes / JSON / stderr
    ├── audit_halt.rs               # US3
    ├── oplog.rs                    # US4
    ├── retention.rs                # US5 compaction
    ├── audit_fixture.rs            # compatibility fixture + unsupported version
    ├── audit_time.rs               # zone display (3 zones incl. DST)
    ├── audit_perms.rs              # modes 0700/0600, tighten
    └── fixtures/audit/trail-v1/    # committed trail.jsonl + checkpoint.json
```

**Structure Decision**: Keep the single existing package `crates/actrader` (lib + one bin) and
add one module directory `crates/actrader/src/audit/` beside the existing `src/exchange/` and
`src/market/`; integration tests go in the existing `crates/actrader/tests/` with fixtures under
`crates/actrader/tests/fixtures/`. No new workspace member — the audit code shares the clock, id,
paths, and market types and must ship in the same static binary (Constitution V, IX).

## Complexity Tracking

No constitution violations. Recorded decisions with rejected simpler alternatives (Constitution IX):

| Decision | Why Needed | Simpler Alternative Rejected Because |
|---|---|---|
| New crate `jiff` for display time zones | FR-019/SC-006 require IANA zone names and correct DST in a multi-threaded process | `time` local offset is refused in multi-threaded Unix processes and has no zone names; offset-only display fails the spec |
| New crate `sha2` | FR-007 tamper evidence needs a cryptographic hash chain | direct `ring` use would couple audit to the TLS provider and its crate-scoped licence exception; a non-cryptographic hash is forgeable trivially |
| Internal `TrailSink` trait | Spec/Constitution VI require a store that can be made unwritable on demand in hermetic tests | permission-based tests are unreliable as root in CI containers; a whole-store trait would bypass the real chaining code under test |
| Separate checkpoint file | Truncation detection (FR-010) without altering the 001 record schema | storing it in the 001 record would require a record-schema migration and couple two writers |
