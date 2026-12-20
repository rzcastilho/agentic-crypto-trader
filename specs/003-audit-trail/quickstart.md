# Quickstart: validating the Append-Only Audit Trail (003)

Validation guide, not an implementation. Contracts: [contracts/cli.md](./contracts/cli.md),
[contracts/trail-entry.schema.json](./contracts/trail-entry.schema.json),
[contracts/verify-report.schema.json](./contracts/verify-report.schema.json),
[contracts/oplog.md](./contracts/oplog.md). Entities: [data-model.md](./data-model.md).

## Prerequisites

- mise installed; from the repository root: `mise install` (Rust 1.100.1, cargo-nextest, cargo-deny).
- No network needed for the default suite (fake exchange, `ManualClock`, `FailingSink`).

## 1. Quality gates (must all pass)

```sh
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

## 2. Hermetic scenarios (default suite)

| Story | Command | Expected |
|---|---|---|
| US1 records per candle | `mise exec -- cargo nextest run -p actrader --test audit_cycle` | 3 closes → 3 decision entries in order, `no_action`; replayed close → no new entry; late close (>10 s) → `skipped`, `written_late`; ≥100 closes → zero gaps/duplicates (SC-001) |
| US2 verify / tamper | `… --test audit_verify` | untouched pass; edited/removed/inserted/swapped/truncated at first/middle/last → exit 1 naming the correct first entry and kind (SC-003); correction ok/bad; partial tail with no writer → `interrupted_final_write`; partial tail with lock held → pass |
| US2 CLI | `… --test verify_cli` | exit codes 0/1/2/3; `--json` stdout parses as one document matching the schema; failure text on stderr |
| US3 halt | `… --test audit_halt` | `FailingSink` on → Instance Halted within the cycle, zero further writes (SC-004/005); stop → Stopped exit 0; kill Halted process → Failed with halt reason kept |
| US4 oplog | `… --test oplog` | per-cycle `cycle complete` with stage timings; `decision_ms == cycle_duration_ms`; log/trail disjoint; unwritable log → one stderr warning, Instance keeps running |
| US5 retention | `… --test retention` | 13 months of book data → >1 y days summarised, recent untouched, second run no-op, verify still passes (SC-010) |
| Compatibility | `… --test audit_fixture` | committed `tests/fixtures/audit/trail-v1/` verifies; a `v: 2` entry → `unsupported_format_version` (SC-009) |
| Time zones | `… --test audit_time` | display under `America/Sao_Paulo`, `Europe/London` (DST), `Asia/Kolkata` names the zone; stored times end in `Z` (SC-006) |
| Permissions | `… --test audit_perms` | store dirs 0700, files 0600 after start, writes, compaction (SC-007); widened mode → warning + tightened |

On-request performance (SC-002):

```sh
mise exec -- cargo test -p actrader --release --test audit_verify --locked -- --ignored verify_100k_entries
```
Expected: 100,000 entries verify in < 60 s.

Regenerate the compatibility fixture (only when intentionally adding a new format version —
never rewrite the v1 fixture):

```sh
mise run fixtures-audit
```

## 3. Manual end-to-end (real binary, public Binance data)

```sh
export ACTRADER_HOME=$(mktemp -d)
mise exec -- cargo run --release -- start BTC/USDT 5m      # wait for two 5m closes, then Ctrl-C
ID=$(mise exec -- cargo run -q -- list --json | jq -r '.instances[0].id')
mise exec -- cargo run -q -- verify "$ID"                   # exit 0, "Entries: 2 checked"
mise exec -- cargo run -q -- verify "$ID" --json | jq .result   # "pass"
ls -l "$ACTRADER_HOME/state/records/$ID"                    # -rw------- trail.jsonl oplog.jsonl
```

Tamper check:

```sh
cp -r "$ACTRADER_HOME/state" /tmp/backup
sed -i '1s/"no_action"/"skipped"/' "$ACTRADER_HOME/state/records/$ID/trail.jsonl"
mise exec -- cargo run -q -- verify "$ID"; echo "exit=$?"   # stderr: entry 1 … content altered; exit=1
```

Halt check (non-root user):

```sh
mise exec -- cargo run --release -- start BTC/USDT 5m &      # note the id
# chmod does not stop a writer that already has the file open: fill the disk, or point ACTRADER_HOME at a
# size-limited tmpfs, until the next close. (Making state/instances read-only does NOT halt: a failed
# checkpoint write is tolerated and shows as "behind trail by 1 entry".) The hermetic audit_halt test covers this path.
mise exec -- cargo run -q -- status <id>                     # after next close: State Halted, reason names the audit trail
mise exec -- cargo run -q -- stop <id>                       # exit 0
```

Expected outcomes are defined in [contracts/cli.md](./contracts/cli.md).
