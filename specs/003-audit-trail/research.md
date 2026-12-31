# Research: Append-Only Audit Trail (003)

Phase 0 output. Each item: **Decision**, **Rationale**, **Alternatives considered**. Item ids
(A1…A20) are referenced from plan.md, data-model.md, and contracts/. All Technical Context
unknowns are resolved here; nothing remains NEEDS CLARIFICATION.

Baseline facts read from the repository (001/002): one package `crates/actrader` (lib + one bin);
state under `Paths::state_dir()` with `instances/<id>.json` (record), `<id>.lock` (lifecycle
lock, `File::try_lock`), `<id>.stop`, `<id>.market.json`; injected `Clock` (`now()` UTC +
`monotonic()`, `ManualClock`), injected `IdGenerator` (UUID v7); `InstanceState` already names
`Halted` but no transition reaches it; `MarketState` is a pure state machine emitting `Action`s;
intervals stop at `1d`; `Cargo.lock` has no SHA-2 or time-zone crate.

---

## A1. Trail storage format

- **Decision**: One append-only **JSON Lines** file per Instance, `trail.jsonl`. Each line is one
  *envelope*: `{"v":<format>,"seq":<n>,"kind":"decision"|"correction","prev":"<hex>","entry":{…},"hash":"<hex>"}`
  terminated by `\n`. `seq` starts at 1. Entries are never rewritten.
- **Rationale**: Append-only matches the file's access pattern exactly; line framing makes
  "interrupted final write" detectable (last line lacks `\n` or does not parse); streaming
  verification is a `BufRead::read_until(b'\n')` loop with O(1) memory (FR-017); human
  inspectable with standard tools; `serde_json` is already a dependency.
- **Alternatives considered**: SQLite via `rusqlite` (bundled C library — needs a Constitution V
  justification, row updates are possible so append-only is a convention not a property);
  a binary length-prefixed log (not inspectable, needs its own tooling); one file per record
  (directory listing order is not a chain, thousands of inodes, harder atomic view).

## A2. Tamper evidence: hash chain

- **Decision**: SHA-256 hash chain. `hash = SHA256("actrader-trail\n" ‖ v ‖ "\n" ‖ seq ‖ "\n" ‖ kind ‖ "\n" ‖ prev ‖ "\n" ‖ entry_bytes)`
  where `entry_bytes` are the **exact stored bytes** of the `entry` value (captured with
  `serde_json::value::RawValue`), `prev` is the previous envelope's `hash` (64 hex zeros for
  `seq` 1). Hex lower-case. New crate: `sha2` (RustCrypto, MIT/Apache-2.0, pure Rust).
- **Rationale**: Hashing stored bytes avoids any canonical-JSON scheme (re-serialisation could
  differ across serde versions → false tamper reports, violating NFR-10.5). Including `seq`,
  `kind`, and `prev` in the digest makes edits, removals, insertions, reorderings detectable at
  the first broken entry (FR-007, SC-003). Domain prefix prevents cross-file confusion.
- **Alternatives considered**: HMAC with a local key (the key sits on the same disk — no real gain;
  spec explicitly scopes out secret anchoring); Merkle tree (O(log n) proofs not needed; linear
  verify meets SC-002); BLAKE3 (faster but a second hash family with no requirement; SHA-256 is
  ample: 100 k × ~4 KiB ≈ 400 MiB hashes in a few seconds).

## A3. Failure classification during verification

- **Decision**: Stream entries in file order, tracking `expected_seq` and `prev_hash`. For each
  line, in this order:
  1. line not terminated by `\n` and it is the last line → if a live writer holds the trail lock,
     stop the view before it (in-progress append, FR-014); otherwise **interrupted final write**.
  2. JSON does not parse, or envelope fields missing → **unreadable entry** (or interrupted
     final write if it is the last line and unterminated, per 1).
  3. `v` > newest supported → **unsupported newer record-format version** (reported before any
     hash check, never as tampering; SC-009).
  4. recomputed hash ≠ stored `hash` → **content altered**.
  5. `seq` == expected and `prev` == previous hash → ok.
  6. `seq` > expected (gap) → **entry missing** ("the entry before this one is missing").
  7. `seq` < expected, duplicate, or `prev` ≠ previous hash with `seq` == expected →
     **entry out of order or inserted**.
  8. `kind = correction` whose `corrects_seq` ≥ own `seq` or not yet seen (or its
     `corrects_record_id` mismatches the entry at that seq) → **correction refers to unknown or
     later entry**.
  After the stream: checkpoint checks (A5). First failure stops verification.
- **Rationale**: A hand edit that keeps `seq` but changes content trips step 4 at the edited
  entry; a removal makes the next entry's `seq` jump (step 6) — exactly the spec's wording; an
  attacker who renumbers and re-hashes everything after an edit is caught by the checkpoint
  fingerprint (A5) unless they also rewrite the checkpoint (out of scope per spec).
- **Alternatives considered**: report all failures (spec asks for the first; later ones are
  usually consequences); classify by hash only (cannot tell missing from inserted).

## A4. Durability and append protocol

- **Decision**: Writer holds the trail open with `O_APPEND`. Append = serialise envelope to one
  buffer, single `write_all`, then `File::sync_data()`. Only after `sync_data` returns is the
  record durable and the cycle complete (FR-008). Then the checkpoint is replaced atomically
  (A5). On any error the cycle stops and the Instance halts (A9). A write error after a partial
  write is not repaired in place (append-only); the partial tail is reported by verify as
  interrupted final write.
- **Rationale**: Single buffered write minimises partial lines; `fdatasync` is the portable
  durability barrier on Linux and macOS (macOS `F_FULLFSYNC` is not needed for process-crash
  durability; noted as a known limit for power loss on macOS).
- **Alternatives considered**: write to temp + rename whole trail (O(n) per append); `fsync`
  of the directory per append (only needed on file creation — done once at store creation).

## A5. Checkpoint

- **Decision**: `instances/<id>.checkpoint.json` beside the lifecycle record:
  `{"schema_version":1,"count":n,"last_hash":"<hex>"|null,"updated_at":"<UTC>"}`; written with
  the existing atomic write helper (temp file 0600 + `sync_all` + `rename` + dir fsync). Created
  with `count 0` when the store is created (before the Starting record). Verification:
  read the checkpoint **first**, then the trail. `count > entries` → **trail truncated**;
  hash of entry `count` ≠ `last_hash` → **content altered** (at that position); `entries > count`
  with a valid chain → pass with note "checkpoint behind trail by k entries"; checkpoint file
  missing while trail has ≥ 1 entry → **checkpoint missing**; both absent for a listed Instance →
  **trail not found**.
- **Rationale**: Reading the checkpoint before the trail plus "trail first, checkpoint second"
  on the writer side guarantees the reader's view never has checkpoint > trail except by
  truncation (FR-010, FR-014).
- **Alternatives considered**: trailing footer in the trail (breaks append-only); checkpoint
  inside the lifecycle record (couples two writers' schemas and would change the 001 record
  schema, requiring a migration).

## A6. Single writer and live-writer detection

- **Decision**: The writer takes an exclusive `File::try_lock()` on `trail.jsonl` when opening
  the store; `WouldBlock` → refuse with "the audit trail <path> is already being written by
  another process" (FR-009). Verify opens the trail read-only and probes liveness with
  `try_lock_shared()` (released immediately) — `WouldBlock` = live writer, so an unterminated
  tail is treated as in-progress rather than a crash. Verify never creates, truncates, or
  locks-for-write any file (FR-016).
- **Rationale**: Same std file-lock mechanism 001 uses for lifecycle (stable since Rust 1.89);
  no new crate; advisory locks are released by the kernel on process death.
- **Alternatives considered**: rely only on the lifecycle lock (does not cover a future second
  writer path and FR-009 names the trail); PID files (stale on crash).

## A7. Record-format versioning and compatibility

- **Decision**: `v` = 1 in every envelope (record-format version, `RECORD_FORMAT_VERSION`).
  Reader keeps one decoder per supported version (`entry_v1` module); later versions add
  `entry_v2` and an upgrade function `v1 → current` used when *reading*; stored bytes are never
  rewritten (the chain covers them), so "migration" means read-side upgrade, recorded in the
  `formats` module. Committed fixture `tests/fixtures/audit/trail-v1/` (trail + checkpoint,
  generated by an `#[ignore]` generator test via new `mise run fixtures-audit`) is verified by
  the default suite on every later version (FR-034, FR-035, SC-009). Unknown fields: decoders
  use `deny_unknown_fields` per version so a mismatch surfaces as unreadable rather than silently
  dropped; envelope `v` is checked first.
- **Rationale**: Hash chains forbid in-place migration; read-side upgrade satisfies NFR-10.5
  without touching evidence.
- **Alternatives considered**: rewrite-and-rechain migration (destroys tamper evidence); untyped
  `serde_json::Value` reading (loses type safety, Constitution I spirit).

## A8. Cycle engine: one record per closed candle

- **Decision**: `MarketState` gains `Action::CandleClosed { close_time }` emitted exactly once when
  a candle of the Instance's **own** interval is appended to its series for the first time (the
  series already de-duplicates by open time — replayed closes produce no action). A new
  `audit::cycle` runner consumes it: keeps `last_recorded_close`; ignores closes ≤ it
  (belt-and-braces dedup, FR-002) and closes earlier than the Instance's Running time or arrived
  while Halted (FR-005). Lateness: `confirmed_at = clock.now()`; `confirmed_at − close_time ≤ 10 s`
  → outcome `no_action`, else `skipped` with reason `candle_close_learned_late`, `written_late =
  true`. Backfilled candles arrive in close-time order, so missed candles get one record each,
  in order. Cycle duration = monotonic delta from handling start to record assembled.
- **Amendment (longer candle)**: some closes are shared with the next longer interval (a 1h and a
  4h candle both close at 00:00 UTC), and the exchange sends the two candles as separate messages.
  `CandleClosed` still reaches the execution task at once, but the cycle runner now consumes
  `Action::StartCycle { close_time }`, which waits until the longer candle is in the series. A
  candle still missing after 2 s is requested, and the wait ends 8 s after the close, inside the
  10 s grace. A cycle that starts without it is recorded as `no_action` with reason
  `market_data_stale` and runs no agents (004 FR-008).
- **Rationale**: Reuses 002's single source of truth for candle closes; keeps the record writer
  out of the pure market state; the 10 s grace is 002's candle-missed grace (one constant shared).
- **Alternatives considered**: own timer at expected close (duplicates 002 logic, races the
  feed); recording longer-interval closes (spec Assumption excludes).

## A9. Halting on write failure

- **Decision**: `InstanceState` transitions extended: `Running → Halted`, `Halted → Stopping`,
  `Halted → Failed`. `Halted → Running` stays unreachable. On any trail append or checkpoint error
  the runner: (1) sets an in-memory `halted` flag (no further cycles/writes), (2) tries
  `persist_transition(Halted, reason)`; if that fails, prints the reason to stderr and keeps it
  in the shared record shown by the dashboard (FR-024), (3) logs at error. Reason text (NFR-7.4):
  "the audit trail could not be written: <cause> (<path>). No further cycles ran and nothing was
  changed. No automatic resume in this version: stop this Instance, fix the cause, and start a
  new Instance." The process keeps serving the dashboard and waits for stop. 001 crash detection
  (`Store::detect_crash`) treats `Halted` like Running (lock-held = alive) and persists Failed with
  "process exited without a clean stop", keeping history. `list` shows the address for Halted.
- **Rationale**: Fail-safe (Constitution II); preserves 001 contract (exit codes, stop flow).
- **Alternatives considered**: exit the process on halt (Operator loses dashboard/state; spec
  forbids); retry writes (would let a later cycle proceed after a lost record).

## A10. Testability of write failures

- **Decision**: The trail writer is behind a narrow internal trait `TrailSink` (`append(&[u8])
  -> io::Result<()>`, `sync()`), with `FileSink` in production and `FailingSink` (switchable
  via `Arc<AtomicBool>`, chosen error kind: `StorageFull`, `PermissionDenied`) in tests. Process
  level tests additionally use `chmod 0500` on the store directory / a full tmpfs is **not**
  used (non-hermetic). Checkpoint writer gets the same switch.
- **Rationale**: Spec requires "a fake store that can be made unwritable on demand"
  (Constitution VI). A trait over the byte sink, not over the whole store, keeps the real
  chaining/serialisation under test.
- **Alternatives considered**: fault-injecting filesystem (FUSE — not hermetic/portable);
  only permission-based tests (root in CI containers ignores mode bits).

## A11. Local time display with zone name

- **Decision**: Add `jiff` (pure Rust, MIT/Unlicense) used **only** at the display edge:
  `jiff::tz::TimeZone::system()` honours `TZ` and `/etc/localtime`/macOS settings; display as
  `2026-12-20 16:05:00 -03 (America/Sao_Paulo)`. If the system zone is unknown (jiff returns
  UTC fallback / no IANA name) show `… UTC (UTC)`. Storage and JSON stay `time::OffsetDateTime`
  UTC RFC 3339 `Z` (existing `format_rfc3339`). A `Display` helper `clock::local::format(at,
  &TimeZone)` takes the zone injected so tests pin `America/Sao_Paulo`, `Europe/London` (DST),
  `Asia/Kolkata` (SC-006). jiff built without its bundled tzdb on Unix (system zoneinfo); tests
  use `TimeZone::get` with the `tzdb-bundle-always` feature **in dev-dependencies only** so
  CI images without zoneinfo still pass.
- **Rationale**: `time`'s `local-offset` is refused in multi-threaded processes on Unix and has no
  zone names; jiff gives IANA names + DST correctly without C code.
- **Alternatives considered**: `chrono-tz` + `iana-time-zone` (two crates, compiled-in tzdb
  ~bloat, `iana-time-zone` uses CoreFoundation FFI on macOS); show offset only (spec demands
  zone named).

## A12. Operational log

- **Decision**: Per-Instance file `records/<id>/oplog.jsonl` written by a second
  `tracing-subscriber` `fmt` layer with a custom `FormatEvent` (the built-in `json()` formatter
  emits `target`, uppercase `INFO`/`WARN` and nested `fields.message`, which the contract
  forbids), filtered at `info` fixed. The formatter writes one flat JSON object per line with
  top-level `timestamp`, `level` (`ERROR|WARN|INFO|DEBUG` mapped to error/warning/info/debug),
  `component` (from target), `message`, event fields, and `instance_id` (span field on the
  Instance root span). `timestamp` comes from a `FormatTime` implementation backed by the
  injected `Clock` (UTC RFC 3339 `Z`), never the system clock, so backtest/paper logs carry
  injected time (FR-020, Constitution VI). The stderr layer keeps `ACTRADER_LOG`
  (default `warn`). The file writer is a `MakeWriter` wrapping the file that on first I/O error
  prints one warning to stderr, increments an `AtomicU64` failure counter (shown in status audit
  section), and drops later lines silently — never halts (FR-025). Cycle log event fields:
  `candle_close`, `outcome`, `decision_ms`, `snapshot_ms`, `write_ms`, `total_ms`. Secrets: no
  credential exists; a test greps all files for credential-like patterns (FR-029).
- **Rationale**: Constitution VIII mandates `tracing`; reuses the existing subscriber stack.
- **Alternatives considered**: hand-rolled JSON writer (duplicates tracing); `tracing-appender`
  (non-blocking worker hides write errors — conflicts with "report once and count").

## A13. Per-Instance record store layout

- **Decision**: `state/records/<id>/` (dir 0700) containing `trail.jsonl` (0600),
  `oplog.jsonl` (0600), `market/` (0700) with `candles-<interval>.jsonl` and `book/` daily
  segments. Checkpoint lives at `state/instances/<id>.checkpoint.json` (beside lifecycle record,
  per spec). Store creation order in `start`: reserve id (lock) → create store dir + empty trail +
  checkpoint(count 0) → write Starting record. Failure before the record: remove the lock and any
  half-created store dir, exit non-zero naming path and cause (FR-023).
- **Rationale**: Keeps 001's `instances/` directory flat and its schema unchanged; groups the
  feature's growing files in one per-Instance directory.
- **Alternatives considered**: put everything under `instances/` (mixing large growing files with
  small lifecycle files listed by `list`).

## A14. Permissions check and tightening

- **Decision**: Reuse `paths` owner-only helpers (`DirBuilderExt::mode(0o700)`,
  `OpenOptionsExt::mode(0o600)`). `status` and `verify` call `audit::perms::inspect(store)`:
  any path with group/other bits → warning naming the path, then `set_permissions` to 0700/0600;
  failure to tighten → warning only. (Verify's tightening is a permission change, not content —
  FR-016 forbids modifying files' content; recorded as an interpretation in plan.md.)
- **Rationale**: FR-036 asks status/verify to warn and tighten.
- **Alternatives considered**: warn only (spec says tighten where it can).

## A15. Raw market-data store and compaction

- **Decision**: `market/candles-<interval>.jsonl` — every closed candle for each required series,
  appended once (dedup by open time), never removed. `market/book/YYYY-MM-DD.jsonl` — best
  bid/ask observations, throttled to ≤ 1 per second (keep first per UTC second). Compaction
  (`audit::retention::compact(dir, now, interval)`) at start and every 24 h (tokio interval on
  the injected clock's monotonic time; tests call the function directly with `ManualClock`):
  cutoff = `now − 365 days`; for each day segment whose end ≤ cutoff, group observations by
  candle (Instance interval; intervals ≤ 1d so candles never straddle days), write
  `book/YYYY-MM-DD.summary.jsonl` atomically (temp + rename), then delete the raw segment.
  Idempotent: a day with a summary and no raw file is skipped; a day with both (crash between
  rename and delete) regenerates the summary from raw and replaces it, then deletes raw.
  Market-store write errors are reported once and counted (FR-025). Compaction never opens the
  trail (FR-032).
- **Rationale**: Day segments make "older than one year" a file-level operation with atomic
  replace; whole-day granularity is ≤ 1 day stricter than "one year", always keeping ≥ 1 year.
- **Alternatives considered**: single book file rewritten on compaction (O(total) rewrite, crash
  risk); per-observation cutoff mid-day (needs partial-segment rewrite, no benefit).

## A16. Decision Record content (snapshot by value, config in force)

- **Decision**: The record embeds a `MarketSnapshot` built from 002's `MarketView` at cycle time
  (copy of fields: per-series latest closed candle + `range {first_open, last_open, count}`,
  indicators map of decimal strings or `"unavailable"`, bid/ask/spread/recent volume, freshness
  and stale reasons, warm-up, trading rules, clock offset). `config` = 001's resolved config with
  per-value sources (same structure as the start summary), `limits` = active limit values,
  `versions = {product: env!("CARGO_PKG_VERSION"), record_format: 1, agents: "none (no agents in
  this version)", models: "none (no agents in this version)"}`. Decimals serialised as strings
  (002 snapshot convention) — no floats.
- **Rationale**: By-value keeps records reproducible after compaction (DM-RT2); same JSON
  conventions as 002 so serde types can be shared (`#[serde(deny_unknown_fields)]` on readers).
- **Alternatives considered**: reference by candle range only (not reproducible after book
  compaction).

## A17. Verify CLI and exit codes

- **Decision**: `actrader verify <ID> [--json]`. Exit 0 pass (with optional notes); 1 any
  verification finding (including trail not found / checkpoint missing); 2 usage; 3 unknown id
  (001 `AppError` kinds). Human pass summary → stdout; failure report → stderr (three-part
  NFR-7.4 wording); `--json` → exactly one JSON document on stdout for both outcomes and the
  human failure text still on stderr. Progress (`checked N entries…`) to stderr every ≤ 10 s
  only when stderr is a TTY (`std::io::IsTerminal`) — and never in `--json` mode on stdout.
- **Rationale**: Mirrors 001 CLI contract.
- **Alternatives considered**: `audit verify` sub-command group (spec says single top-level action).

## A18. Status audit section

- **Decision**: `status` reads the checkpoint and the trail tail (last complete line, read
  backwards ≤ 64 KiB) — no full verify — to show `entries`, `last_entry_at` (local + zone),
  `checkpoint` (`ok` | `behind by k` | `missing`), `location`, `permission_warnings`,
  `oplog_write_failures`. JSON: additive top-level `audit` object sibling of `instance` and
  `market` (002 convention). Halted reason shown in the existing reason line.
- **Rationale**: Cheap O(1) status; full integrity is verify's job.
- **Alternatives considered**: run full verify inside status (O(n), surprising latency).

## A19. Performance target (SC-002)

- **Decision**: Verify uses a 256 KiB `BufReader`, `RawValue` borrow-parsing, and one `Sha256`
  per entry. Estimated record size 3–6 KiB → 100 k entries ≈ 0.5 GiB: SHA-256 at ≥ 400 MiB/s
  plus JSON scan well under 60 s. Release-mode `#[ignore]` test generates 100 k entries in a
  tempdir and asserts < 60 s; default suite checks 1,000 entries.
- **Alternatives considered**: parallel hashing (chain is sequential by design; not needed).

## A20. New dependencies and policy

- **Decision**: Add `sha2 = "0.10"` and `jiff = "0.2"` (default features minus bundled tzdb on
  Unix) to `[workspace.dependencies]`; dev-only `jiff` with `tzdb-bundle-always` for zone tests;
  enable `serde_json` feature `raw_value` and `tracing-subscriber` feature `json`. All pure Rust,
  MIT/Apache/Unlicense — check `deny.toml` allow-list accepts `Unlicense` (jiff is dual
  `Unlicense OR MIT`, so MIT suffices). No OpenSSL, no C.
- **Rationale**: Minimum set that satisfies FR-007 and FR-019 (Constitution V, IX).
- **Alternatives considered**: `ring::digest` (already transitively present via rustls — but its
  licence exception is crate-scoped in deny.toml and direct use couples audit to the TLS
  provider); hand-written SHA-256 (no).
