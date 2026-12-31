# Quickstart: validating the kill switch, resume, and manual controls

Validation guide for [plan.md](./plan.md). Contracts: [cli](./contracts/cli.md),
[dashboard](./contracts/dashboard-control-http.md), [trail v7](./contracts/trail-entries-v7.md).
Entities: [data-model.md](./data-model.md).

## Prerequisites

- mise installed; toolchain from `mise.toml` (Rust 1.100.1, cargo-nextest, cargo-deny).
- If `CARGO_HOME` is read-only in the sandbox, copy the registry to `/tmp` and set `CARGO_HOME`
  there before building.

## Quality gates

```bash
mise run check     # fmt, clippy -D warnings, nextest (hermetic), release build
mise run deny      # licences and advisories
```

Expected: all pass; no new crate in `Cargo.lock`.

## Per-story hermetic tests (all use exchange::fake, gateway::fake, fake clock)

| Story | Command | Proves |
|-------|---------|--------|
| US1 kill | `mise exec -- cargo nextest run -p actrader --test control_kill --test control_flatten --locked` | keep/flatten end states, partial entry, threshold 0, second kill no-change, other Instance untouched, cycle abandoned |
| US2 killed/resume | `… --test control_killed_quiet --test control_resume_killed` | no cycle/entry/order across 10 candle closes; resume restates and → Running/Halted |
| US3 halts | `… --test control_resume_drawdown --test control_banner` | keep-peak refused at/over limit, reset-peak sets peak, daily refused, daily reset clears only daily, audit halt refused |
| US4 manual | `… --test control_manual_close --test control_tighten_stop --test control_cancel_entry --test control_request_cycle` | Operator-initiated Decision Records, RP-3.4 refusal, increment refusal, stale page disables controls |
| US5 halt on partial | `… --test control_halt_partial` | remainder cancelled, stop = filled qty |
| US6 CLI | `… --test control_cli` | flags, no-TTY refusal, `--json`, not-running, 10 s timeout |
| Security | `… --test control_security` | 20 hostile requests change nothing |
| Records | `… --test trail_v7 --test control_boundaries` | v1–v7 readable; `control/` has no `gateway` import |
| Concurrency | `… --test control_concurrency` | 20 concurrent kills → exactly one applied |

Full suite: `mise run test`. Expected: green, no network access.

## Fixture (once)

```bash
mise run fixtures-audit   # writes tests/fixtures/audit/trail-v1-…-v7/; refuses to overwrite
```

## Manual paper run (end-to-end)

1. `actrader start BTC/USDT 5m --mode paper --allocation 1000` (terminal A). Wait until a position opens or use
   the dashboard "Request a decision cycle now".
2. Dashboard → **Tighten stop** above current stop → confirm → stop replaced; try a lower price →
   refusal names RP-3.4 with measured values.
3. Terminal B: `actrader kill <id> --keep-positions` → type `yes` → outcome `done`, state Killed,
   stop and target still listed in `actrader status <id>`.
4. Run the same kill again with `--flatten --yes` → `already Killed …`, exit 0, nothing sold.
5. `actrader resume <id> --acknowledge --keep-peak` → exit 2 (peak flag on Killed).
6. `actrader resume <id> --acknowledge --yes` → Running (or Halted with banner).
7. `actrader kill <id> --flatten --yes --json` → JSON `outcome: done`, `kill.flatten: confirmed`,
   `position.quantity: "0"` (or residual shown).
8. `actrader stop <id>`; `actrader dashboard <id>` → read-only view shows banner history and all
   Operator Actions, no controls. `actrader verify <id>` → chain intact.
