# Quickstart: validating Restart and Recovery (feature 014)

## Prerequisites

- Toolchain through mise only (`mise.toml`: Rust 1.100.1, cargo-nextest, cargo-deny).
- If `~/.cargo` is read-only in the sandbox, copy the registry to `/tmp` and set `CARGO_HOME`
  (see the auto-memory note); otherwise no setup.
- All scenarios are hermetic: `FakeExchange` (`src/exchange/fake.rs`), fake provider,
  `ManualClock` (`src/clock.rs`), and the crash-boundary `FaultPlan` (research R6).

## Gates

```bash
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

Expected: all pass; no new crate in `Cargo.lock`.

## Scenario suite (`crates/actrader/tests/`)

Run one file: `mise exec -- cargo nextest run -p actrader --test <name> --locked`.

| Test file | Proves | Spec |
|-----------|--------|------|
| `recovery_resume.rs` | kill with open position, 3 closes pass, restart → same id/position/stop/target/risk; 3 `skipped` "instance_not_running"; Running + summary; next close runs one cycle, no replay, no series gap | US1 1,3; SC-001, SC-004 |
| `recovery_offline_fills.rs` | stop (and target, and both-in-one-candle tie-break) triggered while down → fill at simulated time/price/fee identical to an uninterrupted control run | US1 2; SC-005 |
| `recovery_normal_stop.rs` | normal stop then start → resumed, summary "stopped normally" | US1 4 |
| `recovery_halts_survive.rs` | Halted/Killed/daily-loss/spend/audit halts survive; daily reset across downtime clears daily halts and counters only | US1 5; FR-013; SC-010 |
| `recovery_approvals.rs` | pending approval → Expired (expiry passed) or Cancelled "Instance restarted"; approve refused | US1 6; FR-014 |
| `recovery_boundaries.rs` | 7 operation types × 4 boundaries (B0–B3): venue holds 0 or 1 order, records agree | US2; SC-003 |
| `recovery_store_unwritable.rs` | intent write fails → no request, Halted, stop kept | US2 4; EC-5.8 |
| `recovery_flatten_interrupted.rs` | interrupted kill flatten → exit looked up not repeated; "kill not confirmed" stays until verified | US2 5 |
| `recovery_unsure.rs` | corrupt state; unsettled intent; venue qty mismatch; clock backwards; unknown record kind → Halted, 0 entries, stop kept, Action-required alert, three-part message | US3 1,2; SC-006 |
| `recovery_unsure_clear.rs` | 010 resume and daily reset refuse; `reconcile` clears only when consistent | US3 3,4; FR-022 |
| `recovery_protection_window.rs` | stop not confirmed within RP-3.1 window during recovery → market exit + halt | US3 5 |
| `recovery_sleep.rs` | `ManualClock` wall +10 min, monotonic +15 s → one offline period "asleep_or_suspended", skipped cycles, none late | US4 1; FR-017 |
| `recovery_network.rs` | fake exchange unreachable → skipped "no_connectivity", "offline since" ≤ 15 s, no entry; restore → reconcile before first cycle | US4 2,3; SC-008 |
| `recovery_start_offline.rs` | start with no connectivity → Running within budget, entries held, summary "reconciliation pending", part 2 appended on success | US4 4; FR-010 |
| `recovery_feed_fallback.rs` | stream drops, polling works → backfill, no offline period claimed | US4 5; EC-5.1 |
| `recovery_start_choice.rs` | allocation 1000 → 500: TTY prompt (pty-free: injected terminal flag), non-TTY exit 2 nothing written, `--on-difference` both values, omitted value → no question, not-applied values listed | US5 1–3,6; SC-007 |
| `recovery_fresh.rs` | `--fresh` → new id/account; prior trail readable, `superseded`, `abandoned_by_fresh_start`; later start matches the new one; live mode rejects | US5 4; FR-003 |
| `recovery_running_conflict.rs` | matching Instance running → exit 1 with address; two simultaneous starts → one owner | US5 5; FR-002 |
| `recovery_siblings.rs` | two Instances: kill one → other's cycle times/orders unchanged; exactly 1 Warning ≤ 30 s after gap threshold; clears on restart | US6; SC-009 |
| `recovery_isolation.rs` | one Instance with unreadable state → only it Halted; account stores unchanged | US6 2; FR-023 |
| `recovery_restartable.rs` | interrupt recovery at each step, restart → same end state, 0 duplicates | FR-015; SC-011 |
| `recovery_partial_record.rs` | torn tail on trail/venue/liveness → quarantine file holds exact bytes, chain verifies, next append chains to last complete | FR-009 |
| `recovery_long_outage.rs` | 7-day outage on 5 m → 288 individual + 1 aggregate, exact total in summary | FR-016 |
| `recovery_budget.rs` | 30-day history + 7-day outage → Running/Halted with summary ≤ 60 s | SC-002 |
| `recovery_summary_layout.rs` | first four printed lines in fixed order for every scenario; no credentials | SC-012; FR-019 |
| `recovery_no_ai.rs` | provider/news/notification fakes down → recovery unaffected, no model call before Running | FR-024 |
| `recovery_authority.rs` | static check: every `recovery` module (choice, fresh, liveness, matcher, missed, reconcile, siblings, summary, unsure) imports no `gateway`/`agents`; `policy`/`execution`/`approval`/`domain`/`exchange` import no `recovery::summary` UI code | Constitution I |
| `recovery_texts.rs` | every unsure halt cause, the live-mode `--fresh` refusal and every control refusal give three non-empty, distinct parts; the halt names `actrader reconcile` | NFR-7.4 |
| `audit_fixture.rs` (extended) | v9 → v10 fixtures readable; v1 record → v2 | FR-025 |

Each file is written first and seen to fail (Constitution VI).

## Manual smoke (optional, paper, real public data)

```bash
mise exec -- cargo run --release -- start BTC/USDT 5m --allocation 1000
# Ctrl-\ (SIGQUIT) or kill -9 the process while a position is open, wait > 5 minutes
mise exec -- cargo run --release -- list          # shows Failed, offline since …
mise exec -- cargo run --release -- start BTC/USDT 5m
# Expect: same Instance id, four-line summary, skipped cycles listed, Running.
# After stopping that Instance (`actrader stop <ID>`), with no terminal on stdin:
mise exec -- cargo run --release -- start BTC/USDT 5m --allocation 500 </dev/null
# Expect: exit 2, nothing changed, stderr names resume-previous / start-fresh.
```
