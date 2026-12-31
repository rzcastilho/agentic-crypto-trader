# Contract: CLI — `start` (resume / fresh), `reconcile`, `list`, `status`

Command contract of NFR-8.4: human output readable without colour, errors on stderr in three
parts (what happened / what the system did / what to do), `--json` for list and status, exit
codes from `AppError::exit_code` (1 runtime, 2 invalid input, 3 not found).

## `actrader start <PAIR> <INTERVAL> [existing options] [--fresh] [--on-difference <VALUE>]`

| Option | Values | Rule |
|--------|--------|------|
| `--fresh` | flag | paper mode only (backtest when it exists); any other mode → exit 2 "the fresh option is not available in live mode". Creates a new Instance even if one matches. |
| `--on-difference` | `resume-previous` \| `start-fresh` | exactly two values; used only when a difference exists; `start-fresh` behaves as `--fresh`. Invalid value → exit 2 naming both. |

Differences are computed only for explicitly passed `--allocation`, `--profile`,
`--strategy-profile`, against the settings in force at the prior stop.

### Decision table

| Situation | Behaviour | Exit |
|-----------|-----------|------|
| no matching Instance | create new Instance (001 behaviour) | 0 on normal stop |
| match, running (lifecycle lock held) | nothing changed; stderr names the running Instance id and dashboard address and says `--fresh` starts a separate Instance | 1 |
| match, not running, no difference | resume (recovery runs, summary printed) | 0 |
| match, difference, terminal (stdin+stderr TTY), no `--on-difference` | prompt (below), act on answer | 0 |
| match, difference, no terminal, no `--on-difference` | nothing written; stderr lists differences and both options | 2 |
| match, difference, `--on-difference resume-previous` | resume with previous settings; output lists requested values not applied | 0 |
| `--fresh` or `start-fresh` | new Instance; prior marked superseded; output states what was left behind | 0 |
| two simultaneous starts, same key | exactly one proceeds; the other gets the "running" row | 1 |

### Prompt (stderr, then reads one line from stdin)

```
An earlier Instance 01J…  (BTC/USDT 1h paper) can be resumed, but these settings differ:
  allocation        previous 1000 USDT    requested 500 USDT
Choose:
  1) resume with previous settings (requested values are not applied)
  2) start fresh (new Instance and simulated account; the earlier records stay readable)
Enter 1 or 2:
```

Any other answer re-asks; EOF → exit 2, nothing changed.

### Recovery summary (stdout, before the usual startup summary)

The first four lines are fixed and in this order (SC-012):

```
offline:        2026-12-30 09:00:15 UTC → 09:03:41 UTC (3m 26s), Instance was not running
position:       0.010 BTC open, stop 61,200 and target 64,800 confirmed (unchanged)
state:          Running — recovery complete, nothing blocks entries
action needed:  none
```

Then detail lines: how it stopped, fills/triggers found, protection, orders looked up or
cancelled with outcomes, approvals expired/cancelled, skipped cycles (times; total; aggregate
note beyond 288), settings resumed and requested values not applied, daily reset while down,
partial records discarded, unreconciled differences (records vs venue), pending items
("reconciliation pending, no connectivity — retrying every 15 s; entries held").

Fresh start adds: `Earlier Instance 01J… superseded; open simulated position 0.010 BTC left
behind (abandoned by fresh start, not closed, not counted).`

## `actrader reconcile <ID> [--json]` (new)

Re-runs reconciliation on a running Instance (normally one Halted "unsure"). Sent through the
existing control inbox as `ControlAction::Reconcile`; recorded as Operator Action
`rerun_reconciliation`.

| Result | Output | Exit |
|--------|--------|------|
| consistent / corrected | "Reconciliation consistent; unsure halt cleared; state Running" | 0 |
| still unexplained | differences listed; "still Halted"; what to do (fix cause, re-run, or `start --fresh`) | 1 |
| Instance not running | "start it: recovery reconciles on start" | 1 |
| unknown id | not found | 3 |

## `actrader resume <ID>` (010, changed refusal)

On an unsure halt: refused, exit 1: "This halt is an unreconciled-state halt; resume does not
clear it. Run `actrader reconcile <ID>` after fixing the cause, or stop and `start --fresh`."

## `actrader list [--json]` / `actrader status <ID> [--json]` (changed)

- Derived Failed: `Failed  stopped unexpectedly, offline since 2026-12-30 09:00:15 UTC`.
- Superseded: `Stopped  superseded by 01J… (fresh start)`.
- Running with open offline period: `Running  offline since 10:12:00 UTC (no connectivity), entries held`.

`status --json` adds:

```json
"liveness": {"last_at": "...", "derived_failed": false},
"offline": {"since": "...", "reason": "no_connectivity", "open": true} ,
"offline_periods": [{"since": "...", "until": "...", "duration_s": 206, "reason": "instance_not_running", "missed_cycles": 3}],
"recovery": {"summary_id": "...", "state_reached": "Running", "action_needed": null,
             "pending": [], "unreconciled": [], "dismissed": false},
"superseded_by": null
```

`list --json` rows add `superseded_by`, `offline_since`, `derived_failed`.
