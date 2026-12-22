# Contract: `actrader` command line — changes in feature 003

Base contracts: [001 cli.md](../../001-cli-walking-skeleton/contracts/cli.md) and
[002 cli.md](../../002-exchange-market-data/contracts/cli.md). Everything there still holds
(global rules, exit codes 0/1/2/3, three-part error shape `error:` / `done:` / `fix:`, colour-free
human output). This file lists only additions. Requirements: FR-011–FR-017, FR-019, FR-021–FR-024,
FR-036, FR-037, NFR-7.4, NFR-8.4.

Time display rule (FR-019): every time shown to a human is local with the zone named, e.g.
`2026-12-20 16:05:00 -03 (America/Sao_Paulo)`; unknown zone → `2026-12-20 19:05:00 UTC (UTC)`.
Every time in JSON is UTC RFC 3339 with `Z`.

## New: `actrader verify <ID> [--json]`

- `<ID>`: exact Instance identifier (as status/stop). Works in any lifecycle state.
- Reads the checkpoint, then streams `records/<id>/trail.jsonl`. Never writes, truncates, or
  locks-for-write any Instance file (FR-016). May tighten over-permissive modes (warns; A14).

### Exit codes

| Code | When |
|---|---|
| 0 | pass (including empty trail; including note "checkpoint behind trail by k entries") |
| 1 | any verification failure kind (incl. `trail_not_found`, `checkpoint_missing`) |
| 2 | usage error (clap) |
| 3 | unknown Instance identifier |

### Pass — stdout (human)

```text
Audit trail intact
Instance:   0193f1d2-7c4e-7a10-9b55-2f1e3c4d5a6b
Entries:    1,204 checked
First:      2026-12-18 09:00:00 -03 (America/Sao_Paulo)
Last:       2026-12-20 16:00:00 -03 (America/Sao_Paulo)
Note:       checkpoint behind trail by 1 entry (an append was in progress)
```
Empty trail: `Entries: 0 checked`, `First: none`, `Last: none`.

### Failure — stderr (human), stdout empty

```text
error: audit trail check failed at entry 57 (record 0193f1d2-…; 2026-12-19 11:00:00 -03 (America/Sao_Paulo)): content altered
  done: nothing was changed; 56 earlier entries are intact
  fix: keep the files as they are, do not run this Instance further, and restore the trail from a backup
```

Kind → message phrase:

| kind | phrase |
|---|---|
| `content_altered` | content altered |
| `entry_missing` | the entry before this one is missing |
| `out_of_order_or_inserted` | entry out of order or inserted |
| `trail_truncated` | end of trail truncated (checkpoint expects N entries, trail has M) |
| `bad_correction_reference` | correction refers to an unknown or later entry |
| `unreadable_entry` | entry cannot be read |
| `unsupported_format_version` | written by a newer record-format version (v2) that this version cannot read — this is not tampering; `fix:` upgrade actrader |
| `interrupted_final_write` | final entry was only partly written (probable crash) — `fix:` keep the files; earlier entries are intact |
| `trail_not_found` | no audit trail found at <path> |
| `checkpoint_missing` | the trail has entries but its checkpoint <path> is missing |

Unknown id (exit 3): 001 wording `error: no Instance with id <ID>`.

### `--json`

stdout carries exactly one document matching
[verify-report.schema.json](./verify-report.schema.json) for pass **and** fail; the human failure
text still goes to stderr; exit code unchanged. Unknown id: no stdout document (001 rule for
errors before a result exists).

### Progress

Only when stderr is a terminal and not `--json`: `checked 40,000 entries…` on stderr at least
every 10 s. Never on stdout.

## `actrader start` — changes

After the exchange checks (002 steps 1–4) and port bind, before the Starting record:

- Create `records/<id>/` (0700), empty `trail.jsonl` (0600, exclusive lock), `oplog.jsonl`,
  `market/`, and `instances/<id>.checkpoint.json` (count 0). Failure → exit **1**, no record:
  ```text
  error: the record store could not be created at <path>: permission denied
    done: no Instance was started
    fix: make <dir> writable by your user (or set ACTRADER_HOME) and start again
  ```
- Trail already locked by another writer → exit 1, `error: the audit trail <path> is already being
  written by another process`.
- Startup summary gains: `Records:    <records dir>`.

While Running: on trail write failure the Instance moves to **Halted** (no exit). stderr line:
```text
error: the audit trail could not be written: No space left on device (os error 28) (<path>)
  done: the Instance is Halted; no further cycles ran and nothing was changed
  fix: no automatic resume in this version: stop this Instance, fix the cause, and start a new Instance
```
Process keeps serving the dashboard until `stop`/Ctrl-C/SIGTERM; exit code then 0 (clean stop).

## `actrader list` — changes

`Halted` rows show the dashboard address (extends 001 FR-021). JSON unchanged in shape.

## `actrader stop <ID>` — changes

Halted with live process → same as Running: Stopping → Stopped, exit 0, same stdout line.
Halted with dead process → crash detection persists Failed first (001 behaviour, now incl. Halted).

## `actrader status <ID> [--json]` — changes

Human output gains an **Audit** section after Market:
```text
Audit:
  Entries:      1,204
  Last entry:   2026-12-20 16:00:00 -03 (America/Sao_Paulo)
  Checkpoint:   ok            (or: behind trail by 1 entry · ahead of trail by 1 entry (run `actrader verify`) · missing)
  Location:     /home/op/.local/share/actrader/records/0193f1d2-…
  Log failures: 0
  warning: /home/op/.local/share/actrader/records/0193f1d2-…/trail.jsonl was readable by others; tightened to owner-only
```
Halted: the existing `Reason:` line shows the halt reason including the resume condition.
JSON: additive top-level `audit` object (sibling of `instance` and `market`; `null` when no store):
`{entries, last_entry_at, checkpoint: {state: "ok"|"behind"|"ahead"|"missing", behind_by}, location,
oplog_write_failures, permission_warnings: [path]}`. Existing fields unchanged.
