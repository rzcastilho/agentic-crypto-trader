# Quickstart: validating Paper Execution (006)

Run guide proving the feature end to end. Shapes are defined in
[data-model.md](./data-model.md) and [contracts/](./contracts/); this guide only says how to
exercise them and what to expect.

## Prerequisites

- Repository root, toolchain via mise (`mise install` once). No network needed for the default
  suite; no exchange or AI credential needed.
- Features 001–005 merged into this branch (they are: `git log` shows 005 at `e17b9bf`).

## 1. Quality gates

```bash
mise run fmt
mise run lint
mise run test          # hermetic: FakeExchange, ScriptedProvider, manual clock
mise run build
mise run deny
```

Expected: all pass; `Cargo.lock` has no new crates compared with `main`.

## 2. Targeted test groups (map to spec stories)

```bash
mise exec -- cargo nextest run --locked -E 'test(/fill_model/)'          # FR-006/008/009/010 tables
mise exec -- cargo nextest run --locked --test execution_entry            # US1
mise exec -- cargo nextest run --locked --test execution_partial          # US2
mise exec -- cargo nextest run --locked --test execution_monitor          # US3, SC-005
mise exec -- cargo nextest run --locked --test execution_position_actions # US4
mise exec -- cargo nextest run --locked --test execution_event_cycle      # US5
mise exec -- cargo nextest run --locked --test execution_results          # US6, SC-004, SC-007
mise exec -- cargo nextest run --locked --test execution_invariants       # proptest, SC-002
mise exec -- cargo nextest run --locked --test execution_boundaries       # Constitution I, SC-001
mise exec -- cargo nextest run --locked --test execution_cli              # status/trades contract
mise exec -- cargo nextest run --locked --test trail_v4                   # v1–v4 read + verify
```

Expected outcomes (each is an assertion in those tests):

| Scenario | Expected |
|---|---|
| SC-003a: 40 % entry fill, window closes | remainder cancelled, position = 40 %, stop qty = 40 % |
| SC-003b: candle opens below stop | stop fills at the open, gap risk = (stop − open) × qty |
| SC-003c: bid +3.5 % with position | one event cycle, `allowed_outcomes = position_actions_only`; scripted entry discarded `entries_not_permitted_in_event_cycle` |
| SC-003d: partial exit 1.5 with 1.0 held | no order; Decision Record `discard.reason = exceeds_held`, requested 1.5, held 1.0, outcome `no_action` |
| SC-004: scripted entry 100 → exit 110 with 0.1 % fees | cash, fees, gross, net equal hand-computed decimals exactly |
| SC-005: provider unavailable 24 h (manual clock) | stop, target, time exits all fill at expected prices; 0 provider calls from execution |
| SC-007: three losing trades | next entry rejected by 005 `consecutive-loss-cooldown` using recorded results |
| SC-008: same approved action executed twice | one order; second returns `Duplicate`, `order_request` not re-applied |
| SC-001 | HTTP stub log contains no `/api/v3/order*`, `/api/v3/orderList*`, `/sapi/*`, or signed request |

## 3. Manual smoke run (optional, real public market data, paper only)

Needs network and an AI credential as set up in 004. No exchange credential is used.

```bash
mise exec -- cargo run --release --locked -- start BTC/USDT 5m --allocation 1000 \
  --slippage 0.1% --event-move 3%
# in another terminal
mise exec -- cargo run --release --locked -- status <instance>
mise exec -- cargo run --release --locked -- trades <instance>
mise exec -- cargo run --release --locked -- trades <instance> --json | jq .positions
mise exec -- cargo run --release --locked -- verify <instance>
mise exec -- cargo run --release --locked -- stop <instance>
```

Expected:

- `status` shows the "Paper account (simulated — internal simulator, no exchange orders)" block
  with cash 1000 USDT free before any trade (contracts/cli.md).
- After any fill, `trades` lists the order, fill price, quantity, fee, fee asset, slippage, and
  the Decision Record link; `--json` is a single document with decimals as strings.
- `verify` reports the chain intact, including `execution` entries and v4 records.
- `stop` with a position open says the simulated position remains open and is no longer
  monitored; a later `status` shows `Monitoring  not monitored`.
- Refusals: `start … --slippage 7%` exits 2 with an error naming `slippage`;
  `start … --event-move 0.5%` exits 2 naming `event_move`.

## 4. Audit cross-check

After any integration test or manual run, `trades --json` (rebuilt from the trail) and
`records/<id>/paper_account.json` (sidecar) agree on cash, position, and orders; tests assert
this equality at the end of each scenario.
