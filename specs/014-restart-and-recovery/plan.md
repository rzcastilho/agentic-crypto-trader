# Implementation Plan: Restart and Recovery

**Branch**: `feature/014-restart-and-recovery` | **Date**: 2026-12-30 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/014-restart-and-recovery/spec.md` (breakdown id 006,
restart-and-recovery, wave 002-operator-control).

## Summary

A crash, sleep, power loss or network loss no longer costs an Instance its history. `actrader
start` with the same `(exchange, pair, interval, mode)` now **resumes** the most recent
non-superseded, non-running Instance (same id, trail, simulated account, position, stop, target,
risk/spend state, halts, settings in force, alerts) instead of always creating a new one (001
FR-017 superseded for this case). Ownership stays the existing kernel lifecycle lock; a short
**key lock** makes two simultaneous starts yield one owner. `--fresh` creates a new Instance and
marks the prior one superseded; `--on-difference resume-previous|start-fresh` answers the
settings-difference question when no terminal is available.

Safety comes from three new durable records: an **order intent** (trail format 10) written before
every venue call and resolved after; a **simulated venue log** (`venue.jsonl`, fsynced before the
venue answers) that is the "account" reconciled against in paper mode; and a **liveness log**
(15 s ticks, daily hash-chained segments). A deterministic **`recovery`** module runs before any
cycle — at start and in-process after a wall-vs-monotonic liveness gap or connectivity loss — in
the fixed J-9 order: resolve intents by client id → replay offline candles against resting
orders under the 006 fill rules → place/amend protection (RP-3.1, else sell and halt RP-3.5) →
cancel orphaned entries → compare and correct. It never places an entry. Missed candle closes
become `skipped` Decision Records (288 individually, then one aggregate), approvals pending at
the stop are Expired/Cancelled, an interrupted cycle is `abandoned/interrupted`. Anything it
cannot explain becomes a new latched halt `Unreconciled{cause}` cleared only by `actrader
reconcile` (or dashboard button) with a consistent result, or by starting fresh. Every recovery
produces a summary whose first four printed lines are fixed (offline period, position, state,
action needed), shown on the dashboard until dismissed, appended to the trail and raised as a
013 Info alert; running siblings raise one 013 Warning for an Instance that stopped unexpectedly.
A torn final record is quarantined byte-for-byte instead of blocking the reopen.

**Recorded assumptions (headless; no Operator available)**:

1. **Liveness ticks live in their own append-only log, not the trail** (research R3). Rejected:
   ticks in the trail (≈ 5,760 entries/day bloats `verify`/folds, threatens SC-002); an
   atomically replaced `liveness.json` (violates FR-025 append-only).
2. **Option spelling**: `--fresh`, `--on-difference <resume-previous|start-fresh>`, new
   subcommand `actrader reconcile <ID>` (research R11). Rejected: `--resume` flag (duplicates the
   default), a separate `fresh` subcommand (splits start logic).
3. **Interactive = stdin and stderr are both terminals** (`std::io::IsTerminal`); tests inject
   the flag. Rejected: stdin only (prompt could be invisible when stderr is redirected).
4. **Re-run reconciliation requires the Instance to be running** (it normally sits Halted
   "unsure"); a stopped Instance is reconciled by starting it, which runs recovery anyway.
   Rejected: an offline reconcile that writes another Instance's trail without owning its lock.
5. **Key lock is held only around match + claim**, so `--fresh` may start a second Instance on a
   key while the first runs (001 allowed it). Rejected: a lifetime key lock.
6. **Legacy Instances without a venue log** get an initial venue log seeded from the trail fold
   (`paper_account.json`), lines marked `migrated: true`, then reconciled normally. Rejected:
   halting every pre-feature Instance as unsure.
7. **Full chain verification at start** stays on the recovery path (integrity check is an unsure
   cause); budget is measured by `recovery_budget.rs` on a 30-day fixture. Rejected: deferring
   verification to the background (would let a tampered trail resume trading).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing workspace crates only — `tokio 1` (liveness task, recovery
gate, `spawn_blocking` for fsync work), `serde`/`serde_json` (new log lines), `sha2` (hash
chains, client ids, key-lock names), `rust_decimal 1` (quantities, prices, fees), `time 0.3`
(UTC, candle closes), `uuid` v7 via the injected `ids::IdGenerator`, `clap 4` (new options and
subcommand), `axum 0.8` (two POST routes, panels), `tracing`. Locks via std `File::try_lock`;
terminal detection via `std::io::IsTerminal`. TLS stays rustls (`reqwest`/`tokio-tungstenite`
features unchanged). **No new crate**; `cargo deny` unaffected.

**Storage**: files under the existing data directory. Changed: trail record format 9 → **10**,
Instance record schema 1 → **2**, `risk_state.json` format 3 → **4**. New: `records/<id>/venue.jsonl`
(venue format 1), `records/<id>/liveness/<date>.jsonl` (liveness format 1),
`instances/keys/<hash>.lock`, `*.quarantine-<ts>`. All owner-only, append-only where they are
records, hash-chained. Details: [data-model.md](./data-model.md),
[contracts/record-formats.md](./contracts/record-formats.md).

**Testing**: `mise run test` (`cargo nextest run --workspace --all-features --locked`); unit tests
in `src/recovery/*` (pure: matcher, differences, missed closes, gap detector, reconcile compare,
summary layout), `src/execution/venue_log.rs`, `src/audit/quarantine.rs`; 28 integration files
`crates/actrader/tests/recovery_*.rs` plus extended `audit_fixture.rs` (listed in
[quickstart.md](./quickstart.md)); `FakeExchange`, fake provider, `ManualClock` (wall and
monotonic set independently), `FaultPlan::crash_at(boundary, purpose)`; `proptest` for
missed-close counting and client-id uniqueness. Hermetic.

**Target Platform**: Linux and macOS (x86_64/aarch64), single static binary, dashboard on loopback.

**Project Type**: CLI + embedded local web dashboard in one binary (Cargo workspace, one crate
`crates/actrader`).

**Performance Goals**: process start → Running/Halted/Killed with summary ≤ 60 s including 30 days
of history and a 7-day outage (SC-002; budget in research R13); "offline since" visible ≤ 15 s
after detection (SC-008); sibling Warning ≤ 30 s after the gap threshold (SC-009); liveness tick
adds < 1 ms and one small fsync every 15 s; zero added latency to a sibling's cycles.

**Constraints**: recovery is deterministic and model-free (FR-024); it places only protective
stops, cancellations and exposure-reducing orders; no venue call without a durable intent; fixed
values 15 s / 30 s / 288 / 60 s; reuse 004 `CANDLE_GRACE`, RP-3.1 placement window, RP-7.3 clock
tolerance; exact decimals; UTC; three-part Operator errors; CSRF on new POSTs; no credentials or
balances beyond the allocation in summaries/alerts.

**Scale/Scope**: a handful of Instances per data directory; ≤ 289 skipped records per recovery;
≤ 2,016 candles replayed (7 days at 5 m); 26 FRs, 12 SCs; one new module `src/recovery/` (~9
files), two new execution/audit helpers, changes in ~14 existing files, ~28 new test files.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

- [x] **I. Reasoning is separated from authority** — recovery is deterministic code with no model
  call before Running/Halted/Killed (FR-024); `recovery` imports nothing from `gateway`/`agents`
  (checked by `recovery_authority.rs`); it never places an entry nor replays an offline entry
  decision or approval; the Executor still accepts only Policy-bound actions.
- [x] **II. Safety survives the process** — this feature *is* this principle: intent persisted
  before and outcome after every order request; deterministic client ids from stored values;
  durable venue log; protection confirmed or the position sold and halted (RP-3.1/3.5) before any
  cycle; missing connectivity holds entries and keeps the resting stop; no withdrawal/transfer
  path added.
- [x] **III. Operator-owned hard limits, proven by tests** — no limit or rule value changes; the
  new `Unreconciled` halt is added to `policy::risk_state` with pass/fail tests (blocks entries,
  survives restart, not cleared by resume/daily reset, cleared by consistent reconcile); Policy
  Engine stays pure (recovery passes time in).
- [x] **IV. Exact money and exchange neutrality** — fills, fees, quantity-increment comparisons
  in `Decimal`; offline replay reuses the 006 fill model; backfill goes through the
  `ExchangeAdapter` trait (no Binance type in `recovery`); all stored times UTC.
- [x] **V. Single static Rust binary** — no new crate, rustls unchanged, panels server-rendered
  with embedded assets, `#![forbid(unsafe_code)]` kept (workspace lint); new options and
  `reconcile` follow NFR-8.4 (stderr errors, non-zero exits, `--json` on list/status).
- [x] **VI. Test-first, hermetic, deterministic** — every quickstart scenario written first and
  seen to fail; wall and monotonic clocks and crash boundaries injected (FR-026); fake exchange
  for connectivity loss; no real waiting (ManualClock), no network.
- [x] **VII. Secrets and least privilege** — summaries/alerts built from typed fields, no
  credentials and no balances beyond the allocation (FR-019); new files owner-only (0600/0700)
  including quarantine files; new dashboard POSTs CSRF-guarded on loopback; no telemetry.
- [x] **VIII. Append-only audit and observability** — every new record is appended and
  hash-chained (trail v10, venue log, liveness log); corrections are appended entries; a torn
  tail is quarantined unchanged with an appended pointer, never an edit of a valid record; prior
  Instances superseded but readable; migrations v9→v10, record 1→2, risk 3→4 with committed
  fixtures; Operator-facing texts three-part; `tracing` logs separate.
- [x] **IX. Simplicity and version-1 scope** — paper only; real-account reconciliation, account
  view, external heartbeat, process supervisor out of scope; no new trait (venue log wraps the
  existing `PaperVenue`); one new module; halts reuse the existing halt model.

**Post-design re-check (after Phase 1)**: all nine still pass. The design adds three file formats
(each append-only, versioned, fixture-covered), one halt rule, one subcommand, two options, two
POST routes, two alert types — no new crate, no new trait, no unsafe code, no deviation to track.

## Project Structure

### Documentation (this feature)

```text
specs/014-restart-and-recovery/
├── plan.md              # This file
├── research.md          # Phase 0: R1–R15 decisions
├── data-model.md        # Phase 1: entities, file formats, migrations
├── quickstart.md        # Phase 1: validation scenarios and test files
├── contracts/
│   ├── cli.md                     # start --fresh / --on-difference, reconcile, list/status
│   ├── dashboard-recovery-http.md # recovery panel, offline banner, POST routes, alerts
│   └── record-formats.md          # trail v10, venue log, liveness log, record v2, risk v4
├── checklists/          # (from specify)
└── tasks.md             # Phase 2 (/speckit-tasks, not created here)
```

### Source Code (repository root)

```text
crates/actrader/src/
├── recovery/                 # NEW — deterministic, model-free
│   ├── mod.rs                # Recovery::run, RecoveryInputs/Outcome, RecoveryGate
│   ├── matcher.rs            # resume-key match, key lock, running check (R1)
│   ├── choice.rs             # explicit-value differences, prompt, --on-difference (R11)
│   ├── liveness.rs           # liveness log writer/tail reader, gap detector (R3, R4)
│   ├── reconcile.rs          # 5-step reconciliation against the venue log (R8)
│   ├── missed.rs             # missed closes, skipped/aggregate records (R9)
│   ├── unsure.rs             # unsure causes → Unreconciled halt + alert (R10)
│   ├── fresh.rs              # superseded / abandoned-by-fresh-start (R14)
│   ├── siblings.rs           # stopped-unexpectedly detection (R12)
│   └── summary.rs            # summary model, four-line render, part 2
├── execution/
│   ├── venue_log.rs          # NEW — durable PaperVenue record (R5)
│   ├── executor.rs           # intent → venue → outcome; crash boundaries (R6)
│   ├── client_id.rs          # derive from stored cause + seq
│   ├── paper.rs              # PlaceOutcome::Existing for repeated client id
│   └── task.rs               # cycle trigger honours RecoveryGate
├── audit/
│   ├── quarantine.rs         # NEW — torn-tail quarantine shared by all logs (R7)
│   ├── trail.rs              # reopen via quarantine instead of refusing
│   ├── envelope.rs, record.rs, execution_entry.rs, operator_action.rs, mod.rs  # format 10
│   ├── verify.rs, formats.rs # accept v10, quarantine-aware
│   └── paper_account_file.rs # seed legacy venue log
├── policy/risk_state.rs      # HaltRule::Unreconciled, format 4
├── store.rs                  # Record v2, derived Failed, superseded filter
├── instance.rs               # start path: match → recover → Running/Halted/Killed; liveness task
├── cli.rs, main.rs, output.rs# --fresh, --on-difference, reconcile, summary, list/status
├── control/{request,desk,validate}.rs  # ControlAction::Reconcile; resume refusal text
├── approval/desk.rs          # expire/cancel pending at restart
├── alerts/{mod,sources}.rs   # instance_recovered, instance_stopped_unexpectedly
└── dashboard/{instance_page,control,health_panel,mod}.rs  # panel, banner, routes

crates/actrader/tests/
├── recovery_*.rs             # NEW — 28 scenario files (quickstart.md)
├── audit_fixture.rs          # extended: v10 fixtures
└── fixtures/audit/v10/       # NEW committed fixtures
```

**Structure Decision**: Single Cargo workspace, one binary crate `crates/actrader` (existing).
New code goes in a new module directory `crates/actrader/src/recovery/` plus two new files in the
existing `crates/actrader/src/execution/` and `crates/actrader/src/audit/` directories; tests go
in the existing `crates/actrader/tests/` directory as `recovery_*.rs`, fixtures under the existing
`crates/actrader/tests/fixtures/`. No new crate or workspace member.

## Complexity Tracking

No constitution violation requires justification. Design choices with a rejected simpler option
are recorded in **Summary → Recorded assumptions** (1–7) and in [research.md](./research.md).

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| None | — | — |
