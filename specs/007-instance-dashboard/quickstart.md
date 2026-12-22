# Quickstart: validating the Instance dashboard (007)

Validation guide only; behaviour details live in [contracts/](./contracts/) and
[data-model.md](./data-model.md).

## Prerequisites

- Toolchain via mise: `mise install` (Rust 1.100.1, cargo-nextest, cargo-deny).
- No network needed for the hermetic suite. A desktop browser for the manual checks.
- Use a scratch data directory: `export ACTRADER_HOME=$(mktemp -d)`.

## 1. Quality gates

```bash
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

Expected: all pass; `cargo build --release --locked` produces the single `actrader` binary;
`Cargo.lock` gains no new package (the only manifest change is the `v4` feature on `uuid`).

## 2. Automated scenario map (hermetic)

Run a subset by filter, e.g. `mise exec -- cargo nextest run -p actrader dashboard_`.

| Scenario | Test file (planned) | Proves |
|---|---|---|
| Story 1 header/position/orders/capital equal `status` | `tests/dashboard_instance_view.rs` | FR-001, FR-007–FR-010, SC-009 |
| Fill appears within 2 s, no reload (SSE) | `tests/dashboard_live.rs` | FR-003, SC-002 |
| Stale feed indicator and last market data time | `tests/dashboard_live.rs` | FR-004 |
| Decision Record narrative order, max loss, failed rule first | `tests/dashboard_record.rs` | FR-014–FR-018, SC-004 |
| Markup in agent text rendered literally | `tests/dashboard_record.rs` | FR-020 |
| Risk panel 85 % → close, tripped, not measured | `src/dashboard/risk_panel.rs` unit tests | FR-012 |
| Halt banner on every page | `tests/dashboard_instance_view.rs` | FR-013 |
| First cycle at 10:15 UTC for a 15 m Instance started 10:07 | `tests/dashboard_states.rs` | FR-021, SC-006 |
| Guard refusal matrix (≥ 20 hostile requests) | `src/dashboard/guard.rs` unit tests + `tests/dashboard_security.rs` | FR-027–FR-029, SC-007 |
| No external URLs, no unsafe JS sinks, no forbidden imports | `tests/dashboard_boundaries.rs` | FR-005, FR-020, D12 |
| Reopen: address line, unknown id, running refusal, busy port, byte-for-byte data dir, zero outbound requests | `tests/dashboard_reopen.rs` | FR-030, SC-008 |
| Integrity warning after a tampered trail | `tests/dashboard_record.rs` | FR-032 |

## 3. Manual end-to-end (fake market data)

1. Start a paper Instance on the fake exchange (the 006 e2e harness, `mise run test-e2e` style)
   or live public data: `actrader start --pair BTC/USDT --interval 15m`. Note the printed address.
2. Open the address. Expect: header with `SIMULATED — paper trading`, chart, "first cycle at
   HH:MM UTC, in N minutes" with a ticking countdown, risk panel listing all 13 limits
   (per-action ones say "not measured yet — measured when a trade is proposed").
3. Compare with `actrader status <id>`: allocation, free cash, reserved cash, equity, result today
   must match character for character.
4. Wait for a cycle: the activity feed shows each agent "working" then its summary, the
   proposal, verdict, Policy result and outcome with a record link.
5. Click a marker (or a trades-list link): the Decision Record page shows summary → snapshot →
   agents → proposal → objections → Policy results → orders/fills → result. Tab through help
   terms; each shows its explanation on focus.
6. Stop the network (or the fake feed): within ~10 s the header shows `STALE: …`. Kill the
   Instance process (`kill -STOP <pid>`): within 6 s the page shows the disconnected banner and
   "last known" labels; `kill -CONT <pid>`: the banner clears without reload.
7. `actrader stop <id>`, then `actrader dashboard <id>`: one line `http://127.0.0.1:<port>/`.
   Open it: "final stored state, as of …", "Instance stopped — no live activity", remaining
   position statement if any. `Ctrl-C` exits 0.
8. Hostile requests (expect 421 / 403, no record content):

   ```bash
   P=<port>
   curl -si -H 'Host: evil.example' http://127.0.0.1:$P/ | head -1          # 421
   curl -si -X POST -H "Origin: http://evil.example" http://127.0.0.1:$P/ | head -1  # 403
   curl -si -X POST http://127.0.0.1:$P/ | head -1                           # 403 (no Origin/Referer)
   curl -si http://<LAN-IP>:$P/                                              # connection refused
   ```

9. Before/after byte check for reopen:

   ```bash
   (cd "$ACTRADER_HOME" && find . -type f -exec sha256sum {} + | sort) > /tmp/before
   actrader dashboard <id> & sleep 2; curl -s -H "Host: 127.0.0.1:$P" http://127.0.0.1:$P/ >/dev/null; kill -INT %1
   (cd "$ACTRADER_HOME" && find . -type f -exec sha256sum {} + | sort) > /tmp/after
   diff /tmp/before /tmp/after   # no output
   ```

## 4. SC-003 review (manual, non-automated)

Give five reviewers without trading background a Decision Record page of a completed trade.
Pass when at least four state why the trade was taken and the maximum loss within 3 minutes.
