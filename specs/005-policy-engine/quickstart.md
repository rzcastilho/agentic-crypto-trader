# Quickstart: validating the Policy Engine and Instance halts (005)

Validation guide only; implementation lives in tasks. Contracts:
[cli.md](./contracts/cli.md), [policy-evaluation.md](./contracts/policy-evaluation.md),
[trail-entries-v3.md](./contracts/trail-entries-v3.md). Entities: [data-model.md](./data-model.md).

## Prerequisites

- mise installed; from the repository root: `mise install` (pins Rust 1.100.1, nextest, cargo-deny).
- No network, exchange account, or AI credential needed for anything below (SC-009).

## 1. Quality gates

```sh
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

Expected: all pass; `target/release/actrader` is the single binary.

## 2. Rule-by-rule coverage (US1, US5, SC-001, SC-004, FR-037)

```sh
mise exec -- cargo nextest run -p actrader --locked policy::
```

Expected: for every rule id in data-model.md §7 a just-inside (pass), just-beyond (fail), and
missing-input (entry fail / reducing pass) case passes. Notable cases:

- stop at 0.3× ATR14 → rejected, `stop-distance` measured `0.3`, bound `0.5–4`;
  4.2× → rejected naming upper bound 4.
- spread exactly 0.2 % → pass; 0.21 % → fail.
- time-exit-only entry → `reward-to-risk` and `fee-viability` fail with
  "input unavailable: no profit target".
- market entry → `market-entry-slippage` fails "input unavailable: visible book depth — a limit entry is required".
- two failing rules → both listed, verdict rejected (no short-circuit).

## 3. Determinism and purity (FR-002, SC-005, Constitution I/III)

```sh
mise exec -- cargo nextest run -p actrader --locked --test policy_boundaries
mise exec -- cargo nextest run -p actrader --locked policy::proptests
```

Expected: the source scan finds no clock, I/O, randomness, `gateway`, or `agents` reference in
`src/policy/`; repeated evaluation yields byte-identical JSON.

## 4. Exits never blocked (US2, SC-002)

```sh
mise exec -- cargo nextest run -p actrader --locked --test policy_exits
```

Expected: full exit with stale data / wide spread / skewed clock / active halt / unwritable
records → approved with note "entry-only conditions do not apply"; exit below minimum order
size → rejected only for `exit-min-quantity`; loosening stop rejected, tightening passes,
equal stop passes with "unchanged".

## 5. Halts across the UTC day boundary (US3, SC-003, SC-007, SC-008)

```sh
mise exec -- cargo nextest run -p actrader --locked --test policy_halts
```

Drives `CycleRunner` with `ScriptedProvider`, `FakeExchange`, and a manual clock. Expected:

- fifth entry with 4 entries today → rejected (`entries-per-day`, measured 4, limit 4).
- daily loss 3 % at a candle close → Instance Halted, `risk_event halt_tripped`, pending entry
  cancelled, position stop unchanged; crossing 00:00 UTC → `halt_cleared` and Running.
- drawdown 8 % → Halted and stays Halted across 00:00 UTC; a resume request with
  `--keep-peak` clears it and it re-trips on the next lower equity; `--reset-peak` does not.
- Halted with no position → no cycles; with a position → cycles run, entries rejected by
  `no-active-halt`.

## 6. CLI end to end (US3, US6, FR-034, FR-035)

```sh
mise exec -- cargo nextest run -p actrader --locked --test policy_cli
```

Manual check against a paper Instance (loopback stubs as in 004's e2e test):

```sh
actrader risk <instance>            # limits, state, halts, latest evaluation, 3 "not covered" lines
actrader risk <instance> --json | jq .not_covered   # same three sentences
actrader resume <instance> --reset-peak             # exit 2, names --acknowledge
actrader resume <instance> --acknowledge            # exit 2, names the peak flags
actrader resume <instance> --acknowledge --keep-peak  # exit 1 when no drawdown halt
actrader status --json | jq '.[0].active_halts'
actrader record show <record-id>                    # rule-by-rule block (SC-006)
```

## 7. Trail compatibility (FR-036, Constitution VIII)

```sh
mise exec -- cargo nextest run -p actrader --locked --test trail_v3
actrader verify <instance>
```

Expected: the committed v1/v2/v3 mixed fixture verifies; v2 records read as v3 with empty
`policy_evaluations`.
