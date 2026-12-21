# CLI Contract: risk, resume, status halts (005)

Extends 001/003/004 `contracts/cli.md`. Conventions unchanged: human output readable without
colour, `--json` emits exactly one JSON document on stdout, errors on stderr in the
`error:` / `done:` / `fix:` three-line form, exit codes `0` ok, `1` state error, `2` usage
error, `3` unknown Instance.

## `actrader risk <instance> [--json]`

Read-only. Works for any Instance state (reads `records/<id>/risk_state.json`, lifecycle file,
and the latest Decision Record with a policy evaluation).

Human output (order fixed):

```text
Instance 0193…  Halted
Limits in force
  risk per trade            1%
  position value cap        100%
  minimum reward-to-risk    1.5
  liquidity fraction        1%
  entries per day           4
  Instance daily loss       3%
  Instance drawdown         8%
  spread limit              0.2%
Risk state
  capital                   1000.00
  equity                    968.00   peak 1000.00   drawdown 3.2%
  result today              -31.00   (3.1% of 1000.00 at start of day)
  entries today             2 of 4
  consecutive losses        1
  cooldown                  none
Active halts
  instance-daily-loss  measured 3.1%  limit 3%  since 2026-12-21T14:05:00Z
    resumes: automatic at the daily reset, 00:00 universal time
Latest evaluation  2026-12-21T14:00:00Z  rejected
  FAIL stop-distance  measured 0.3× ATR14  bound 0.5×–4×
Not covered by these guardrails
  - A stop does not guarantee the exit price; a gap through the stop can cause a larger loss than planned.
  - Limits do not make a losing strategy profitable; a strategy can lose steadily inside every limit until a drawdown halt.
  - The exchange itself is a risk the product cannot limit.
```

The three "not covered" sentences are fixed strings and appear verbatim in human and JSON
output.

JSON (`--json`):

```json
{
  "instance_id": "…", "state": "Halted",
  "limits": {"risk_per_trade": "1", "position_value_cap": "100", "min_reward_to_risk": "1.5",
             "liquidity_fraction": "1", "entries_per_day": "4", "instance_daily_loss": "3",
             "instance_drawdown": "8", "spread_limit": "0.2"},
  "risk_state": {"capital": "1000", "equity": "968", "peak_equity": "1000",
                 "drawdown_pct": "3.2", "result_today": "-31", "capital_day_start": "1000",
                 "daily_loss_pct": "3.1", "entries_today": 2, "consecutive_losses": 1,
                 "cooldown_until": null, "position": null, "pending_entry": false},
  "active_halts": [{"rule": "instance-daily-loss", "measured": "3.1", "limit": "3",
                    "since": "2026-12-21T14:05:00Z", "resume": "daily_reset",
                    "resume_text": "automatic at the daily reset, 00:00 universal time"}],
  "latest_evaluation": { "...": "PolicyEvaluation, see policy-evaluation.md" },
  "not_covered": ["…", "…", "…"]
}
```

Errors: unknown Instance → exit 3. No risk state yet (Instance never ran) → human prints
defaults with "no risk evaluation yet"; JSON has `risk_state: null`; exit 0.

## `actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`

| Condition | Exit | stderr | Effect |
|---|---|---|---|
| `--acknowledge` missing | 2 | `error: --acknowledge is required to resume after a drawdown halt` | none |
| neither peak flag | 2 | `error: one of --reset-peak or --keep-peak is required` | none |
| both peak flags | 2 | `error: --reset-peak and --keep-peak cannot be used together` | none |
| unknown Instance | 3 | `error: no Instance …` | none |
| Instance not running (no foreground process) | 1 | `error: Instance … is not running` | none |
| no active drawdown halt | 1 | `error: Instance … has no drawdown halt to resume` + `fix:` naming daily reset / audit halt as applicable | none |
| ok | 0 | stdout: `resume requested for …; applied at the next risk evaluation` | writes `resume.request` |

`resume.request` (owner-only, atomic): `{"format":1,"peak":"reset"|"keep","acknowledged":true,"requested_at":"…Z"}`.
The running Instance applies it at the next risk evaluation, appends a `risk_event`
(`operator_resume`, origin `command_line`) and removes the file. If on application no
drawdown halt is active any more, it appends `resume_refused` and changes nothing.
Resume never clears a daily-loss halt or the 003 audit-write halt.

## `actrader status [<instance>] [--json]` (extended)

Adds, for each Instance with active halts, one line per halt under the state:

```text
  halt instance-drawdown  measured 8.4%  limit 8%  since …Z  resumes: Operator resume with acknowledgement (actrader resume <id> --acknowledge --reset-peak|--keep-peak)
```

JSON adds `"active_halts": [...]` (same objects as `risk --json`) per Instance; existing
fields unchanged. The 003 audit-write halt keeps its existing presentation.

## `actrader record show <ID> [--json]` (extended)

Human output adds a "Policy evaluation" block: verdict, then one line per rule
(`PASS`/`FAIL`, rule id, measured, bound, explanation; `input unavailable: …` where
applicable). For non-evaluated outcomes prints `no policy evaluation: nothing to act on`.
JSON adds `policy_evaluations`, `policy_note`, `risk_state` (trail-entries-v3.md).

## `actrader start … --limit key=value` (unchanged surface)

The eight engine keys are read by the Policy Engine; bounds errors exactly as 001.
No runtime limit command exists.
