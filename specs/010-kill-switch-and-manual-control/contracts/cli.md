# Contract: Command Line (kill, resume, status, risk)

Constitution V / NFR-8.4: human output readable without colour; `--json` gives exactly one JSON
document on stdout; errors on stderr; exit 0 only on `done` (or `no_change` for an already-Killed
kill, which still reports status — exit 0); non-zero otherwise.

## `actrader kill <instance> (--keep-positions | --flatten) [--yes] [--json]`

| Situation | stdout | stderr | exit |
|-----------|--------|--------|------|
| neither / both choice flags | — | `error: exactly one of --keep-positions or --flatten is required; nothing was changed` | 2 |
| Instance not running (Stopped/Failed/unknown) | — | `<id> is not running (<state>: <reason>). Nothing was cancelled or sold. In paper mode an ended Instance's position cannot be changed.` | 1 |
| no TTY, no `--yes` | — | `error: confirmation required: re-run with --yes or from a terminal; nothing was changed` | 1 |
| TTY, typed anything but `yes` | restated effect | `not confirmed; nothing was changed` | 1 |
| confirmed, answer `done` | restated effect + outcome + status | — | 0 |
| answer `no_change` (already Killed) | `already Killed (<choice>, <time>, <origin>); …status` | — | 0 |
| answer `refused` | — | what happened / what the system did / what to do | 1 |
| no answer in 10 s | — | `no answer yet; the request stays queued and will be applied once when the Instance reads it; check 'actrader status <id>'` | 3 |

Restated effect texts are those of spec FR-027 / Clarifications ("Kill, keep positions" / "Kill,
flatten" / "No position is open; …"), with estimates labelled "estimate".

## `actrader resume <instance> --acknowledge [--reset-peak | --keep-peak] [--yes] [--json]`

| State | Flags | Result |
|-------|-------|--------|
| Killed | `--acknowledge` | prints restated position/orders/limits; applies `resume_killed` → Running or Halted |
| Killed | + peak flag | exit 2, stderr: `the Instance is Killed: resume from Killed first, then resume the drawdown halt with a peak choice` |
| Killed, flatten unconfirmed | `--acknowledge` | refused: `flatten still in progress — wait for it to be confirmed, or stop the Instance` (exit 1) |
| Halted (drawdown) | `--acknowledge` + exactly one peak flag | 005 contract; keep-peak refused when drawdown ≥ limit, stderr shows measured and limit (exit 1) |
| Halted (daily only) | any | refused with measured loss, limit, reset time (exit 1) |
| Halted (audit-write) | any | refused: trail unwritable; stop and start a new Instance (exit 1) |
| Running | any | error, nothing changed (exit 1) |

Applied as soon as the Instance reads the request (not at the next risk evaluation). Same 10 s wait.

## JSON document (kill and resume)

```json
{
  "request_id": "0194…",
  "outcome": "done | no_change | refused | pending",
  "reason": null,
  "status": {
    "state": "Killed",
    "kill": { "choice": "flatten", "at": "2026-12-28T10:15:03Z", "origin": "command_line",
              "flatten": "confirmed | unconfirmed | waiting_for_price", "unconfirmed": null,
              "residual": "0.00001" },
    "position": { "quantity": "0", "average_entry": null, "stop": null, "target": null },
    "open_orders": [],
    "halts": [ { "rule": "RP-5.2", "measured": "9.2", "limit": "8", "resume_condition": "needs_resume_peak_choice" } ]
  }
}
```

Decimals are strings. `reason` when refused: `{ "rule": "...", "measured": "...", "limit": "...", "what": "...", "did": "...", "next": "..." }`.

## `actrader status` / `actrader risk` (changed)

Human output gains, when Killed: `Killed — <choice> by <origin> at <time>; flatten <confirmed|unconfirmed: …>; residual <qty>`; and for each active halt: rule, measured, limit, resume condition. `--json` gains the `kill` and `halts` objects above.

## Request inbox (CLI ↔ Instance)

- CLI writes `<instances>/<id>.control/<request_id>.json` (0600; temp file + rename), body =
  `ControlRequest` ([data-model.md §3](../data-model.md)).
- Instance writes `<request_id>.answer.json` (`ControlAnswer`, §4), then removes the request.
- CLI removes the answer after reading it. Legacy `<id>.resume.json` is still honoured.
