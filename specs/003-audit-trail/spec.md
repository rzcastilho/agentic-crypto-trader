# Feature Specification: Append-Only Audit Trail

**Feature Branch**: `feature/003-audit-trail`

**Created**: 2026-12-20

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/003-audit-trail.md (id 003, audit-trail)": every decision the product makes is written down before it acts and cannot be quietly changed afterwards. Each Instance gets a local record store and writes a Decision Record at every closed candle; the Operator can verify the whole trail from the command line; each Instance keeps a structured operational log separate from the trail; an Instance that cannot write its records halts.

**Source requirements**: FR-4.7 (every cycle recorded, including no action), FR-8.1 (Market Snapshot, cycle outcome), FR-8.2 (append-only, corrections as new entries), FR-8.4 (configuration values and versions in force), DM-5 (Decision Record), DM-R6, DM-RT1, DM-RT2 (retention), NFR-3.9 (Operator-only files), NFR-5.1 (tamper-evident), NFR-5.4 (UTC storage, local display with zone), NFR-7.1 (structured operational log), NFR-7.3 (cycle timing), NFR-7.4 (error wording), NFR-10.5 (records readable across versions), EC-5.8 and RP-7.9 (records cannot be written), SM-4 (groundwork: every later order must trace to a complete Decision Record). Constitution principles IV, V, VI, VII, VIII, IX apply.

**Prerequisites**: 001-cli-walking-skeleton (Instance lifecycle, start/list/status/stop), 002-exchange-market-data (closed candles, Market Snapshot content, freshness).

## Clarifications

### Session 2026-12-20 (specify)

Assumed defaults (no source settles them; conventional choice taken):

- Q: What does "restarted" mean when 001 says restart/resume of an Instance is out of scope? → A: The process is stopped (cleanly, by crash, or by machine restart) and the product is run again. The earlier Instance's trail stays on disk, is still listed, and verifies by its identifier. Appending to an existing trail after reopening it (chain continuity) is supported by the storage and tested at that level, but no Operator action resumes an Instance in this feature.
- Q: What is a "cycle" in this feature? → A: One closed candle of the Instance's own interval. Trigger is always "scheduled" (candle close). There are no event-triggered or Operator-requested cycles yet. One Decision Record is written per closed candle, exactly once: a repeated close notice for the same candle (live-feed reconnect or replay) never creates a second record.
- Q: What if a candle close is learned late (feed was down, then recovered)? → A: A record is still written for that candle when it is learned, marked as written late, with both the candle's close time and the time the record was written, and with outcome "skipped" (see clarify session: EC-2.8, EC-5.3). Candles that closed before the Instance started are not back-filled.
- Q: What does the Decision Record hold for the Market Snapshot? → A: The snapshot **by value**: for each required series, the latest closed candle and the identity of the candle range used; the computed indicator values (or "unavailable"); best bid, best ask, spread, recent volume; freshness and stale state with reason; warm-up state; trading rules in force; clock offset. It holds values, not a pointer to data that may later be compacted, so each record stays reproducible after raw data is compacted (DM-RT2).
- Q: What are the "configuration values and versions in force"? → A: The Instance's fully resolved configuration with the source of each value (as shown at start by 001), the active limit values, the product version, and the record-format version. Agent instruction versions and model identifiers are recorded as "none (no agents in this version)", so later features add content to a field that already exists.
- Q: What is the cycle outcome now? → A: "No action" for every on-time candle; "skipped" for a candle close learned late (clarify session). The outcome vocabulary is the DM-5 set (no action, entry proposed, position action, abandoned, skipped) so later features add values without changing existing records.
- Q: What kinds of entry does the trail hold? → A: Two: Decision Record and Correction. A Correction names the earlier entry it corrects and states the corrected content and a reason; the original is never altered. No Operator action creates a Correction yet; the capability exists, is tested, and is checked by verification (a Correction that names a missing or later entry fails verification).
- Q: What does "tamper-evident" promise, and what does it not? → A: Any after-the-fact change by someone editing the files outside the product is detectable by verification: edited content, a removed entry, an inserted entry, reordered entries, or a truncated end. Truncation is detected by comparing against a trail checkpoint (entry count and fingerprint of the last entry) that the running Instance keeps updated beside its lifecycle record. Not promised: defence against someone who rewrites the entire trail **and** its checkpoint consistently — that needs a secret or external anchor, which is out of scope for version 1.
- Q: How is verification run and what does it report? → A: A new command-line action, `verify`, takes an Instance identifier (exact match, as for status/stop). It works for an Instance in any state, including Running (it reads a consistent view and never reports an append in progress as tampering). On success it prints the Instance, the number of entries checked, and the first and last entry times, and exits zero. On failure it names the **first** failing entry (position in the trail, record identifier if readable, entry time) with the kind of failure, says what the product did (nothing was changed), and what the Operator should do (keep the files, do not run the Instance further, restore from a backup); it exits non-zero. A machine-readable (JSON) option emits one valid JSON document on stdout.
- Q: Which failure kinds does verification distinguish? → A: content altered; entry missing (named as "entry before this one is missing" at the first entry whose link fails); entry out of order or inserted; end of trail truncated (checkpoint ahead of trail); correction refers to an unknown or later entry; unreadable entry; written by a newer, unsupported record-format version (reported as that, never as tampering); interrupted final write (a partial last entry with no running Instance — reported distinctly as probable crash, still non-zero).
- Q: How do timestamps appear? → A: Stored in UTC everywhere. Every time shown to the Operator by this feature (verify output, status audit section, halt reasons) is in the Operator's local time zone with the zone named (e.g. `2026-12-20 16:05:00 -03`, `America/Sao_Paulo`). If the local zone cannot be determined, UTC is shown and named as `UTC`. Machine-readable output carries UTC with an explicit offset.
- Q: What happens when the trail cannot be written? → A: Applies to the first and every later record: the Instance moves to Halted with a reason that says the audit trail could not be written, the cause as reported by the system (e.g. no space left, permission denied, store unreadable), and what the Operator should do. No further cycles run and nothing that depends on the record proceeds. The process stays up so the Operator can see the state and use stop; the Halted Instance keeps serving its dashboard, so list shows its address while Halted (extends 001 FR-021). The Halted transition is persisted to the lifecycle record when that is itself writable; when it is not, the state is still shown by the live dashboard and printed to the error stream, and if the process then dies, 001 crash detection applies.
- Q: Does a failure of the operational log halt the Instance? → A: No. The log is not the audit trail. A failure to write it is reported once on the error stream, counted, and the Instance keeps running; the audit trail alone governs halting.
- Q: What is in the operational log and where does cycle timing go? → A: One structured log per Instance, separate from the trail files, one entry per event with time (UTC), severity (error, warning, info, debug), component, message, and Instance identifier. Default level is info. Per cycle it records the candle, the outcome, and the cycle's timing: decision duration (to record assembled), the duration of each stage (assembling the snapshot, writing the record), and the total. The decision duration is stored in the Decision Record (DM-5 "Cycle duration"; see clarify session). The log never contains credentials or secret material (Constitution VII). No rotation or size cap in this feature; the log is kept with the Instance's other files.
- Q: What raw market data is kept, and what is compaction? → A: Each Instance keeps the raw market data it received for its required series in a market-data store separate from the trail: every closed candle, plus best bid/ask observations (at most one per second). Bid/ask observations older than one year (default; DM-RT2) are compacted to one summary per candle (open, high, low, close of bid and of ask, observation count); see clarify session. Closed candles themselves are small and are never removed. Compaction runs at Instance start and every 24 hours while running, uses the injected clock, and never touches the audit trail. Compaction of one year is a built-in default, not Operator-configurable in this feature.
- Q: How does record-format compatibility work? → A: Every entry carries its record-format version. Later versions of the product read and verify all earlier versions; a change that alters stored data ships with a migration, and verification of an older trail still passes after the upgrade. A committed fixture trail from this feature's version is read by every later version in the test suite.
- Q: Where are records stored? → A: In a per-Instance directory under the per-user data location already used by 001. Directories and files are created readable and writable only by the Operator's user (Constitution VII, NFR-3.9). If an existing path has wider permissions, status and verify warn and the product tightens it where it can; failure to tighten is a warning, not a halt.
- Q: Is any export, search, or analytics included? → A: No (scope boundary). The Operator reads records only through verify's summary and status's audit section; searching, filtering, exporting, and analytics (FR-8.5–FR-8.12) are later features.
- Q: Is the real exchange used by default tests? → A: No. Tests use the in-process fake exchange from 002, an injected clock, and a fake store that can be made unwritable on demand (Constitution VI).

### Session 2026-12-20 (clarify)

Derived from sources (supersede any earlier wording above that conflicts):

- Q: What outcome does a late-learned candle close get? → A: **"skipped"**, not "no action" (derived: EC-2.8 "beyond a grace period the cycle is skipped"; EC-5.3 "missed cycles are recorded as skipped, not replayed"). The grace period is 002's 10-second candle-missed grace: a closed candle confirmed by the injected clock no more than 10 seconds after its expected close time runs a normal cycle (outcome "no action"); one confirmed later (backfill after a feed outage, wake from machine sleep) gets exactly one Decision Record per missed candle, in close-time order, with outcome "skipped", a skip reason ("candle close learned late"), the written-late flag, the candle's close time and the write time, and the snapshot as known at write time. Candles that closed before the Instance started, or while it was Halted, get no record.
- Q: Does a Halted Instance resume when the store becomes writable again? → A: No automatic resume in this feature (DM-2 allows "condition clears or Operator resumes", but resume is out of scope and Constitution II favours failing safe). The halt reason states the condition for resuming as required by FR-7.6: "no automatic resume in this version: stop this Instance, fix the cause, and start a new Instance". Halted→Running is not reachable in this feature.
- Q: Does 001 crash detection cover a Halted Instance whose process dies? → A: Yes. 001 detects only Starting/Running/Stopping; this feature extends it to Halted (the Halted process holds its liveness lock). A Halted Instance whose process is gone is persisted as Failed with reason "process exited without a clean stop" and the earlier halt reason kept in its history.
- Q: What do `stop` and `list` show for a Halted Instance? → A: `stop` on a Halted Instance with a live process behaves as for Running (stop request, Stopping→Stopped, exit 0, same stdout line). `list` shows state `Halted` and its dashboard address. Exit codes follow 001's table: verify pass 0; verify finding (any failure kind, including "trail not found" for a listed Instance) 1; unknown identifier 3; usage error 2.

Assumed defaults (no source settles them; conventional choice taken):

- Q: What "cycle duration" goes into the Decision Record, given the record cannot time its own write? → A: The record stores the duration from the start of cycle handling (candle close confirmed) to the moment the record is assembled, i.e. everything except the write. The operational log reports that same figure as "decision duration" plus the write-stage duration and the total (decision + write). Test: record's duration equals the log's decision duration for the same cycle.
- Q: When exactly is the record written "before any other work"? → A: The record is written after the snapshot is assembled and the outcome determined, and before anything that depends on the outcome (none in this feature; orders later) and before the cycle is treated as complete. A cycle is complete only once the record is durable (FR-008).
- Q: What does verify do when the trail is longer than the checkpoint (crash between the trail append and the checkpoint update, or verify racing a live append)? → A: The trail is appended durably first, then the checkpoint updated. Verification passes when the checkpoint's fingerprint matches the entry at the checkpoint's count and every entry after it chains correctly; it reports "checkpoint behind trail by k entries" as an informational note (exit 0). Checkpoint count greater than trail length, or fingerprint mismatch at that position, is "trail truncated" / "content altered". The checkpoint is created (count 0) when the store is created at start, before the Instance record exists; a missing checkpoint for a trail that has entries is a failure kind "checkpoint missing" (exit 1).
- Q: What is compacted in the raw market-data store? → A: Only best bid/ask observations. Observations older than one year are replaced by one summary per candle of the Instance's interval (open, high, low, close of bid and of ask, observation count). Closed candles (OHLCV) are kept verbatim forever. Compaction is idempotent: running it twice gives the same result.
- Q: How does the operational log level relate to 001's `ACTRADER_LOG`? → A: `ACTRADER_LOG` (default `warn`) keeps governing only what goes to stderr. The per-Instance log file is always written at `info` and above in this feature; its level is not configurable yet. Log file entries are one JSON object per line.
- Q: Where does verify's output go with `--json`, and where does progress go? → A: Following 001's CLI contract: with `--json`, stdout is one JSON document for both pass and failure (with a `result` of pass/fail, the failure kind and first failing entry when failed) and nothing else; the exit code still signals failure; human-readable error text still goes to stderr. Without `--json`, the pass summary goes to stdout and the failure report to stderr. Progress lines go to stderr only when stderr is a terminal, never in `--json` mode on stdout.
- Q: What is "a typical laptop" for SC-002? → A: Measured with a release build on the CI runner class used by the quality gates; the 100,000-entry test is `#[ignore]`d from the default suite and run on request, while the default suite checks a 1,000-entry trail.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Every candle close leaves a Decision Record (Priority: P1)

An Operator starts a paper Instance. Each time a candle of the Instance's interval closes, the Instance writes one Decision Record to its own record store before anything that depends on the cycle's outcome proceeds. The record holds the market snapshot, the configuration in force, and the outcome "no action" (or "skipped" for a candle close learned late). Records survive stopping, crashing, and machine restarts.

**Why this priority**: Without the trail there is nothing to verify, halt on, or build agents on. It delivers the core promise: the product writes down what it did, even when it did nothing.

**Independent Test**: With a fake exchange and an injected clock, start an Instance, close three candles, and confirm three Decision Records exist in order with the snapshot and "no action"; stop the Instance, run the product again, and confirm the earlier Instance's records are still present.

**Acceptance Scenarios**:

1. **Given** a Running Instance, **When** a candle closes, **Then** one new Decision Record appears holding the Market Snapshot, the configuration values and versions in force, the trigger "scheduled", the cycle's UTC time, the cycle duration, and the outcome "no action".
2. **Given** three consecutive candle closes, **When** the trail is read, **Then** it holds exactly three Decision Records in close-time order, each with a unique identifier.
3. **Given** the live feed replays the close of a candle already recorded, **When** the duplicate arrives, **Then** no second record is written for that candle.
4. **Given** warm-up is incomplete or data is stale at a candle close, **When** the cycle runs, **Then** a Decision Record is still written and its snapshot shows the warm-up or stale state with its reason.
5. **Given** a stopped, failed, or crashed Instance, **When** the product is run again, **Then** that Instance's records are still present, unchanged, and verify passes.
6. **Given** a candle close learned more than 10 seconds after its expected close (feed outage, machine sleep), **When** the Instance recovers, **Then** one record per missed candle is written in close-time order with outcome "skipped", reason "candle close learned late", marked as written late, with both the candle close time and the write time.
7. **Given** the record store directory is created by the product, **When** its permissions are inspected, **Then** only the Operator's user can read or write it and its files.

---

### User Story 2 - Operator verifies the trail and finds tampering (Priority: P1)

The Operator runs a verification action for an Instance. It checks the whole trail and either confirms it is intact or names the first entry that fails and why.

**Why this priority**: An audit trail nobody can check is only a log. Verification turns "append-only" from a promise into something the Operator can test, and it is how later features' trust is established.

**Independent Test**: Write a trail of ten records, verify (passes), then edit one stored record by hand, delete another, and truncate the end in separate copies; each verification names the right first failing entry and exits non-zero.

**Acceptance Scenarios**:

1. **Given** an untouched trail of N entries, **When** the Operator runs verify with the Instance identifier, **Then** it reports the number of entries checked and the first and last entry times (local time zone named), and exits zero.
2. **Given** a stored record whose content was edited by hand, **When** verify runs, **Then** it names that entry (position, record identifier, time) as altered and exits non-zero.
3. **Given** an entry removed from the middle of the trail, **When** verify runs, **Then** it names the first entry whose link fails and says the entry before it is missing.
4. **Given** entries swapped or one inserted, **When** verify runs, **Then** it names the first entry out of order or unexpected.
5. **Given** the last entries cut off the end, **When** verify runs, **Then** it reports a truncated trail by comparing with the Instance's checkpoint and exits non-zero.
6. **Given** a Correction entry that references an earlier Decision Record, **When** verify runs, **Then** it passes and the original record is unchanged; a Correction referencing a missing or later entry fails.
7. **Given** a Running Instance writing records, **When** verify runs at the same time, **Then** it checks a consistent view and never reports an in-progress append as tampering.
8. **Given** an unknown Instance identifier or an Instance with no trail yet, **When** verify runs, **Then** unknown identifiers exit non-zero naming the identifier, and an empty trail passes with zero entries.
9. **Given** the machine-readable option, **When** verify runs, **Then** exactly one valid JSON document is written to stdout, with times in UTC with offset.

---

### User Story 3 - Instance halts when it cannot write its records (Priority: P1)

If a record cannot be written, nothing that depends on it proceeds. The Instance moves to Halted and says why.

**Why this priority**: "Written before it acts" only means something if the product refuses to act when the write fails. Later order placement relies on this behaviour already being in place and proven.

**Independent Test**: With a fake store made unwritable, close a candle; the Instance ends Halted with a reason naming the audit trail and the cause, runs no further cycles, and `list` and `status` show Halted.

**Acceptance Scenarios**:

1. **Given** a Running Instance whose record store becomes unwritable, **When** the next candle closes, **Then** the Instance moves to Halted with a reason stating the audit trail could not be written, the cause, and what to do, including that there is no automatic resume in this version.
7. **Given** a Halted Instance whose process then dies, **When** list, status, or stop runs, **Then** 001 crash detection persists Failed ("process exited without a clean stop") and the halt reason remains in the Instance's history.
2. **Given** a Halted Instance, **When** further candles close, **Then** no cycle runs and no record is attempted or written.
3. **Given** a Halted Instance, **When** the Operator runs list and status, **Then** the state is Halted, the reason is shown, and the dashboard address is still listed and serving the reason.
4. **Given** a Halted Instance, **When** the Operator runs stop, **Then** it moves through Stopping to Stopped and the exit is zero.
5. **Given** the record store cannot be opened at start, **When** an Instance starts, **Then** the start fails before an Instance record exists, naming the location and cause, and exits non-zero.
6. **Given** the store is unwritable and the lifecycle record is also unwritable, **When** the Instance halts, **Then** the reason is printed to the error stream and shown on the live dashboard, and nothing is silently lost.

---

### User Story 4 - Operational log, separate from the trail, with cycle timing (Priority: P2)

Each Instance writes a structured, levelled operational log of what the process is doing, including how long each cycle took. It is a different file from the audit trail and a failure to write it never halts the Instance.

**Why this priority**: Operators need to understand slow or odd behaviour without opening the audit trail, and later features need per-role timing. It ranks below the trail because losing it harms diagnosis, not trust.

**Independent Test**: Run three cycles with the fake exchange and read the Instance's log: each cycle has an entry with outcome and per-stage timing; entries carry severity; the trail files contain no log entries and the log contains no trail content.

**Acceptance Scenarios**:

1. **Given** a Running Instance, **When** a cycle completes, **Then** the log has an info entry with the candle, outcome, total duration, and the duration of each stage.
2. **Given** a halt, a warning, and normal operation, **When** the log is read, **Then** each entry carries a severity of error, warning, info, or debug and the Instance identifier.
3. **Given** the log and the audit trail, **When** their locations are compared, **Then** they are different files and neither contains the other's entries.
4. **Given** the log file cannot be written, **When** a cycle runs, **Then** one warning goes to the error stream, the Instance keeps running, and the Decision Record is still written.
5. **Given** any run, **When** the log, trail, and market-data store are searched for credential-like content, **Then** none is found.

---

### User Story 5 - Raw market data retention and long-term readability (Priority: P3)

Raw market data an Instance has received is kept in full for one year and compacted afterwards, without affecting any Decision Record. Records written by one version of the product stay readable and verifiable by later versions.

**Why this priority**: These are long-horizon guarantees. They cost nothing to the Operator on day one but are cheap to get right now and expensive to retrofit.

**Independent Test**: With an injected clock, store market data for 13 months, run compaction, and confirm data older than one year is reduced to per-candle summaries while recent data and every Decision Record are untouched and verification still passes; load a fixture trail written by this version and confirm it verifies.

**Acceptance Scenarios**:

1. **Given** raw market data younger than one year, **When** compaction runs, **Then** nothing is changed.
2. **Given** raw market data older than one year, **When** compaction runs, **Then** bid/ask observations are replaced by one summary per candle (open, high, low, close of bid and of ask, observation count); closed candles remain verbatim; running compaction again changes nothing.
3. **Given** compaction has run, **When** the audit trail is verified, **Then** it passes and every Decision Record still holds its full snapshot.
4. **Given** a trail written by an earlier record-format version, **When** a later version reads and verifies it, **Then** it passes with no manual step.
5. **Given** a trail containing an entry from a newer, unsupported record-format version, **When** verify runs, **Then** it reports that version mismatch (not tampering) and names the entry.

---

### Edge Cases

- **Storage full or permission removed mid-run**: the next write fails; the Instance halts as in Story 3. A partial final entry from that failed write is never left looking valid; verification treats an interrupted write as its own finding.
- **Crash during an append**: the trail may end with a partial entry. Verify reports "interrupted final write (probable crash)" and exits non-zero; it does not report tampering, and all earlier entries are checked normally.
- **Machine clock jumps backward**: entry order is defined by position in the trail, not time; times stay non-decreasing only by the injected clock's guarantees, and a backward wall-clock jump is logged as a warning and does not break verification.
- **Two writers to one trail** (same Instance somehow started twice): the second is refused with a message naming the store and the first writer; a trail never has two concurrent writers.
- **Very large trail**: verification streams the trail and reports progress at least every 10 seconds when run in a terminal; memory use does not grow with trail length.
- **Verify on an Instance still Starting**: reports the trail as it exists (possibly empty); it does not wait.
- **Instance that never reached the first candle close**: trail is empty and verifies with zero entries.
- **Local time zone unknown**: times are shown in UTC and labelled `UTC`.
- **Files present but with wider permissions than allowed**: status and verify warn naming the path; the product tightens them where it can.
- **Operator deletes the entire Instance directory**: the Instance is reported as Failed by 001 crash detection if it was running; a missing trail for a listed Instance is reported by verify as "trail not found", non-zero. Deliberate deletion of an Instance's history as an Operator action is out of scope (DM-RT1).
- **Stale or missing market data at candle close**: a record is still written, never omitted (FR-4.7: cycles that end in no action are recorded); an on-time candle with stale data still gets outcome "no action"; only a late-learned candle close gets "skipped".
- **Credentials**: none are needed or stored; the redaction rule applies to anything later features add.

## Requirements *(mandatory)*

### Functional Requirements

**Record store and Decision Records**

- **FR-001**: Each Instance MUST have its own local record store, created at start in a per-Instance location, holding the audit trail, the operational log, and the raw market data store as separate files or areas (NFR-7.1, DM-RT2).
- **FR-002**: When a candle of the Instance's interval closes, the Instance MUST write exactly one Decision Record for it after assembling the snapshot and determining the outcome, and before anything that depends on the outcome proceeds or the cycle is treated as complete; it MUST NOT write a second record for the same candle (FR-4.7, FR-8.1).
- **FR-003**: A Decision Record MUST contain: a unique record identifier, the Instance identifier, the cycle time in UTC and trigger (always "scheduled"), the Market Snapshot by value (as defined in the clarifications), the resolved configuration with sources, active limit values, product version and record-format version, agent instruction versions and models ("none" for now), the outcome (with skip reason when "skipped"), the written-late flag with candle close time and write time, and the cycle duration measured from cycle start to record assembled, excluding the write (DM-5, FR-8.4).
- **FR-004**: The cycle outcome MUST be "no action" for a candle confirmed no more than 10 seconds after its expected close, and "skipped" (reason "candle close learned late") otherwise (EC-2.8, EC-5.3); values come from the DM-5 outcome set so later features add values without changing stored records.
- **FR-005**: A record MUST be written even when warm-up is incomplete, data is stale, the feed is down, or the clock offset is flagged; the snapshot MUST show these conditions. A candle close learned late MUST be recorded with outcome "skipped", marked written late with both times; one record per missed candle, in close-time order. Candles that closed before the Instance started or while it was Halted MUST get no record.
- **FR-006**: The trail MUST be append-only: the product MUST NOT edit, overwrite, reorder, or delete any entry through normal operation. A correction MUST be a new Correction entry naming the earlier entry, the corrected content, and a reason (FR-8.2, DM-R6).
- **FR-007**: The trail MUST be tamper-evident: any edit, removal, insertion, reordering, or truncation made outside the product MUST be detectable by verification (NFR-5.1, Constitution VIII).
- **FR-008**: Each entry MUST be durably written before the cycle that produced it is treated as complete; a write is complete only when the entry can be read back after the process exits.
- **FR-009**: A trail MUST allow only one writer at a time; a second writer for the same trail MUST be refused with a message naming the trail.
- **FR-010**: The Instance MUST create a checkpoint (count 0) when the store is created at start and keep it (entry count and fingerprint of the last entry) beside its lifecycle record, updated after every durable append, so truncation of the end of the trail is detectable. Verification MUST pass when the checkpoint matches the entry at its count and later entries chain correctly, reporting "checkpoint behind trail by k entries" as a note.

**Verification**

- **FR-011**: The product MUST provide a `verify` action taking an Instance identifier (exact match) that checks the whole trail from the first entry and works for an Instance in any state.
- **FR-012**: On success verify MUST print the Instance identifier, number of entries checked, and first and last entry times, and exit zero. On failure it MUST name the first failing entry (position, record identifier when readable, entry time) with the failure kind, say what the product did (nothing was changed), say what the Operator should do, write to the error stream, and exit non-zero (NFR-7.4).
- **FR-013**: Verify MUST distinguish at least these failure kinds: content altered; entry missing; entry out of order or inserted; trail truncated; correction refers to an unknown or later entry; unreadable entry; unsupported newer record-format version; interrupted final write; trail not found; checkpoint missing (trail has entries but no checkpoint).
- **FR-014**: Verify MUST read a consistent view of a trail that is being written and MUST NOT report an in-progress append as a failure.
- **FR-015**: Verify MUST offer a machine-readable option (`--json`) emitting a single valid JSON document on stdout and nothing else, for both pass and failure (with `result` pass/fail, failure kind, and first failing entry); human-readable error text still goes to stderr. Human output MUST be readable without colour (Constitution V, NFR-8.4). Exit codes: 0 pass, 1 any verification failure (including trail not found), 2 usage error, 3 unknown identifier (001 contract).
- **FR-016**: Verify MUST NOT modify the trail, the checkpoint, or any other file of the Instance.
- **FR-017**: Verify MUST stream the trail so memory use does not grow with its length, and MUST show progress on stderr at least every 10 seconds when stderr is a terminal; progress never appears on stdout.

**Time**

- **FR-018**: Every timestamp stored by this feature MUST be in UTC (NFR-5.4, Constitution IV).
- **FR-019**: Every time shown to the Operator by this feature MUST be in the Operator's local time zone with the zone named; if the zone cannot be determined, UTC MUST be shown and named. Machine-readable output MUST carry UTC with an explicit offset.
- **FR-020**: Time and the generation of record identifiers MUST come from injected sources so tests are deterministic (Constitution VI).

**Halting on write failure**

- **FR-021**: If a record cannot be written, nothing that depends on it MAY proceed. The Instance MUST move to Halted with a human-readable reason stating that the audit trail could not be written, the cause, what the product did, and what the Operator should do (EC-5.8, RP-7.9, NFR-7.4).
- **FR-022**: A Halted Instance MUST run no further cycles and attempt no further record writes, MUST NOT resume automatically (Halted→Running is not reachable in this feature), MUST remain stoppable by the stop action (Halted→Stopping→Stopped, exit 0), and MUST keep serving its dashboard; the list action MUST show its address while Halted. 001 crash detection MUST also cover Halted: a Halted Instance whose process is gone is persisted as Failed.
- **FR-023**: If the record store cannot be opened or created at start, start MUST fail before an Instance record exists, naming the location and cause, with a non-zero exit (extends 001 FR-024).
- **FR-024**: The Halted transition MUST be persisted to the lifecycle record when possible; when not possible the reason MUST still be printed to the error stream and shown by the live dashboard.
- **FR-025**: Failure to write the operational log or the raw market data store MUST NOT halt the Instance; it MUST be reported once on the error stream and counted. Only the audit trail governs halting.

**Operational log**

- **FR-026**: Each Instance MUST write a structured operational log, separate from the audit trail, whose every entry (one JSON object per line) has a UTC time, severity (error, warning, info, debug), component, message, and Instance identifier (NFR-7.1). The file is written at info and above; `ACTRADER_LOG` continues to govern only stderr output (001).
- **FR-027**: For every cycle the log MUST record the candle, the outcome, the decision duration (cycle start to record assembled), the duration of each stage (snapshot assembly, record write), and the total; the decision duration MUST equal the cycle duration stored in the Decision Record (NFR-7.3, DM-5).
- **FR-028**: Lifecycle transitions, halts, warnings from market data, and storage warnings MUST be logged at the matching severity.
- **FR-029**: Credentials and secret material MUST NEVER appear in the log, the trail, the market-data store, or any error shown to the Operator (FR-2.1, Constitution VII).

**Raw market data retention and compaction**

- **FR-030**: Each Instance MUST keep the raw market data it receives for its required series (closed candles and best bid/ask observations, at most one per second) in a market-data store separate from the trail.
- **FR-031**: Raw market data MUST be kept in full for one year (built-in default). Bid/ask observations older than one year MUST be compacted to one summary per candle (open, high, low, close of bid and of ask, observation count); closed candles MUST be kept verbatim and never removed; compaction MUST be idempotent (DM-RT2).
- **FR-032**: Compaction MUST run at Instance start and every 24 hours while running, MUST use the injected clock, and MUST NOT read or modify the audit trail. Each Decision Record MUST remain complete after compaction because it holds its snapshot by value.
- **FR-033**: Trading records and Decision Records MUST be kept indefinitely; no action in this feature deletes them (DM-RT1).

**Compatibility and permissions**

- **FR-034**: Every entry MUST carry its record-format version. Later versions of the product MUST read and verify entries written by every earlier version; a change to stored data MUST ship with a migration (NFR-10.5, Constitution VIII).
- **FR-035**: The test suite MUST include a committed fixture trail written by this feature's version that later versions read and verify.
- **FR-036**: All directories and files created by this feature MUST be readable and writable only by the Operator's user (NFR-3.9, Constitution VII). Where an existing path is more permissive, the product MUST warn naming the path and tighten it where it can.

**Status**

- **FR-037**: The status action MUST show an audit section: number of entries, time of the last entry (local zone named), checkpoint state, trail location, and any permission warning; machine-readable output adds one `audit` object without changing existing fields. For a Halted Instance it MUST show the reason, including the condition for resuming (FR-7.6).

**Out of scope for this feature**: agent content in records, order, fill, proposal, or approval records, analytics, search and filter, export, Operator-created corrections, Operator deletion of Instance history, resuming an Instance, backup and restore commands, log rotation, Operator-configurable retention, external anchoring of the trail, remote access to records.

### Key Entities

- **Decision Record**: The account of one cycle (one closed candle). Attributes: record identifier, Instance, cycle time (UTC) and trigger, Market Snapshot (by value), configuration values and versions in force, outcome (no action or skipped in this feature) with skip reason, cycle duration (excluding the write), written-late flag with candle close time and write time, record-format version (DM-5).
- **Correction**: A new entry that names an earlier entry, gives the corrected content and a reason; the original is never changed.
- **Audit Trail**: The ordered, append-only, tamper-evident sequence of entries for one Instance, with a checkpoint kept beside the lifecycle record.
- **Market Snapshot**: The market view used for one cycle, stored by value: latest closed candles for the required series, indicator values, bid, ask, spread, recent volume, freshness and stale state, warm-up state, trading rules, clock offset.
- **Verification Report**: The result of verify: Instance, entries checked, first and last entry times, and either pass or the first failing entry with failure kind.
- **Operational Log**: The per-Instance structured, levelled log of process events and cycle timing, separate from the trail.
- **Raw Market Data Store**: The per-Instance store of closed candles and best bid/ask observations, compacted after one year.
- **Trail Checkpoint**: Entry count and fingerprint of the last entry, kept current by the running Instance, used to detect truncation.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: For every candle that closes while an Instance is Running, exactly one Decision Record exists afterwards: 100% coverage and zero duplicates over a test run of at least 100 candle closes, including repeated close notices.
- **SC-002**: A trail of 100,000 entries verifies in under 60 seconds with a release build on the CI runner class (on-request `#[ignore]`d test; the default suite checks 1,000 entries), and verification of an untouched trail passes in 100% of runs, including after the Instance is stopped, crashed, or the machine is restarted.
- **SC-003**: In 100% of tamper tests (edited entry, removed entry, inserted entry, reordered entries, truncated end, wrong correction reference) at every position in the trail (first, middle, last), verify exits non-zero and names the correct first failing entry.
- **SC-004**: When the record store becomes unwritable, the Instance is Halted within one cycle (before the next candle's work begins) in 100% of tests, with a reason an Operator can act on without reading logs.
- **SC-005**: With the store unwritable, zero cycles complete and zero records are reported as written after the halt.
- **SC-006**: Every time shown to the Operator names its time zone, and every stored time is UTC, verified by tests with the machine zone set to at least three different zones including one with a daylight-saving change.
- **SC-007**: All files and directories created by the feature are accessible only to the Operator's user in 100% of runs (checked after start, after records are written, and after compaction).
- **SC-008**: An Operator can find out whether an Instance's history is intact with one command and one identifier, and read the result in under 30 seconds without opening any file.
- **SC-009**: A fixture trail written by this feature's version verifies unchanged under every later version in the test suite; an entry from an unsupported newer version is reported as a version problem in 100% of tests, never as tampering.
- **SC-010**: Data older than one year is compacted and data younger than one year is untouched in 100% of retention tests, and verification of the trail passes before and after compaction.
- **SC-011**: The operational log and the audit trail never contain each other's entries, and a log write failure never halts an Instance, in 100% of tests.

## Assumptions

- The Operator is a single person on one machine; the product's files are protected by the machine's own access controls (NFR-3.9). Protection against an attacker who can rewrite the trail and its checkpoint together is out of scope for version 1.
- 001's rules still hold: each Instance is its own foreground process, every start creates a new Instance, resume is out of scope, and the placeholder dashboard is read-only.
- 002 supplies closed candles, snapshot content, freshness, and the injected clock; the fake exchange from 002 is used for hermetic tests.
- Only one record per closed candle of the Instance's own interval is written; the longer interval's candle closes do not produce records.
- Record identifiers are unique within the machine and never reused.
- Retention is one year (DM-RT2 default) and is not Operator-configurable here.
- Operational log growth is not bounded in this feature; rotation is a later concern.
- The product's own version string is available at build time and recorded in each Decision Record.
- The `verify` action name follows the existing command style (start, list, status, stop) and is a single new top-level action.
