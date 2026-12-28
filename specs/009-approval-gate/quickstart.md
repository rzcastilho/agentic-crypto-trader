# Quickstart: validating the Approval Gate (009)

Validation guide only; types are in [data-model.md](./data-model.md), wire formats in
[contracts/](./contracts/).

## Prerequisites

- `mise install` at the repository root (Rust 1.100.1, cargo-nextest, cargo-deny pinned in
  `mise.toml`). If `~/.cargo` is read-only in the sandbox, use a writable `CARGO_HOME` copy.
- No network needed: every scenario below uses the in-process fakes (`exchange::fake`,
  `gateway::fake`, scripted Strategist) and the injected clock.

## 1. Quality gates

```bash
mise run check      # fmt, clippy -D warnings, nextest, release build
mise run deny
```

Expected: all pass; no new crate in `Cargo.lock`.

## 2. Hermetic scenario tests (new test files under `crates/actrader/tests/`)

| Command | Proves |
|---|---|
| `mise exec -- cargo nextest run -p actrader --test approval_gate` | US1: 120 USDT vs threshold 50 → one pending request, no order; 50.00 executes, 50.01 parks; zero and unlimited; SC-002 table of ≥ 50 proposals |
| `mise exec -- cargo nextest run -p actrader --test approval_approve` | US1/US3: approve → re-check `re_check_on_approval` `<cycle>:1`, one entry bound to it, stop after fill; reduced 4 of 6; invalid quantities refused; first-pass approval refused by Executor |
| `mise exec -- cargo nextest run -p actrader --test approval_threshold` | US2: default unlimited; lower applies; raise → `409 confirmation_required` with exact text; token flow; invalid values; pending request untouched |
| `mise exec -- cargo nextest run -p actrader --test approval_expiry` | US4: 15m Instance 10:15:20 → expired at 10:30 (≤ 2 s); 4h → 08:30:20; late approve refused; expire-before-gate at a close |
| `mise exec -- cargo nextest run -p actrader --test approval_recheck_fail` | US4: tolerance, limit, halt, stale data → cancelled with rule, measured, limit; append order |
| `mise exec -- cargo nextest run -p actrader --test approval_exits` | US5: threshold zero, tighten stop / partial / full exit / cancel entry run without request; loosened stop rejected |
| `mise exec -- cargo nextest run -p actrader --test approval_concurrency` | US6, SC-006: ≥ 100 scripted pairs → one resolution, ≤ 1 order, loser gets `already_resolved` |
| `mise exec -- cargo nextest run -p actrader --test approval_security` | SC-008: ≥ 20 hostile requests (no token, foreign origin/host, unknown fields, oversize quantity, agent text) change nothing |
| `mise exec -- cargo nextest run -p actrader --test approval_reopen` | FR-022/SC-010: kill with pending → read-only shows "ended without a decision", nothing appended; `actrader stop` → cancelled "Instance stopped" |
| `mise exec -- cargo nextest run -p actrader --test trail_v6` | v6 decision + `approval` entries verify; v1–v5 fixtures unchanged |

Unit tests inside `src/approval/*` cover threshold parse/order, expiry arithmetic, rationale
truncation, quantity validation, and the gate routing table (including the injected-pending
defensive guard).

## 3. Manual run (paper, real public market data)

```bash
mise exec -- cargo run --release -- start BTC/USDT 15m   # prints the Instance id and dashboard URL
```

1. Open the URL. The Instance view shows **Autonomy threshold: unlimited** with inline help.
2. Set it to `0` → applies at once. Set it to `500` → confirmation text appears; dismiss → still 0.
3. Wait for a proposal: an Approval Request appears at the top with all figures and a countdown.
4. Approve (or reject with a note). The Decision Record page shows the Approval section after the
   Policy Engine results.
5. In another terminal: `actrader status <id>` shows `Autonomy threshold: 0 USDT (dashboard, <UTC>)`.
6. `actrader stop <id>`; `actrader dashboard <id>` shows the history read-only with no controls.

Expected: no order is placed for a request until approve and a passing re-check; every change
appears in `actrader verify <id>` as appended entries.
