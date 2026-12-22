# Manual end-to-end results (T065)

Run 2026-12-20 on linux, release binary, public Binance data, `ACTRADER_HOME` in a temp dir.
Quickstart §3 uses `5m`; `1m` is not a supported interval, so each run waited for real 5-minute closes.

## Verify pass — OK

`actrader start BTC/USDT 5m`, stopped with SIGINT after two closes (22:20 and 22:25 UTC).

- `verify <id>`: exit 0, `Entries: 2 checked`, first/last times shown with zone (`UTC (Etc/UTC)`).
- `verify <id> --json`: `result: "pass"`, 2 entries.
- `records/<id>/`: `trail.jsonl` and `oplog.jsonl` are `-rw-------`, `market/` is `drwx------`.
- `oplog.jsonl` has one `cycle complete` line per close (`decision_ms`, `snapshot_ms`, `write_ms`, `total_ms`, `seq`).
- `status <id>`: Audit section with 2 entries, `Checkpoint: ok`, 0 log failures.

## Tamper — OK

`sed -i '1s/"no_action"/"skipped"/'` on `trail.jsonl`:

- exit 1; stderr `error: audit trail check failed at entry 1 (record …; 2026-12-20 22:20:00 UTC (Etc/UTC)): content altered`
  with `done:` and `fix:` lines; stdout empty.
- `--json`: `result: "fail"`, `kind: content_altered`, `position: 1`.
- Restoring the backed-up state: exit 0 again.

## Halt — not reproduced manually

A real trail write failure could not be induced in this sandbox (no full disk or quota; an open
file descriptor ignores `chmod`; `ulimit -f` blocks the lifecycle record before the trail). Two
attempts gave no usable signal:

- Making `state/instances` read-only: the Instance stayed Running, wrote its entry for the 22:30
  close, and `status` reported `Checkpoint: behind trail by 1 entry`. A failed checkpoint write
  does not halt the Instance; `verify` still passes (the documented "checkpoint behind" note).
  `stop` after restoring the mode: exit 0, state Stopped.
- `ulimit -f 3`: `start` failed writing the lifecycle record (`File too large`), exit 1, no Instance.

The halt path (zero further writes, stop → exit 0, kill → Failed) is covered by the hermetic
`audit_halt` test using `FailingSink`, which passes. A manual halt check still needs a full disk
or a size-limited filesystem.
