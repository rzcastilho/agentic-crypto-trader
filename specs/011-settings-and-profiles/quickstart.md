# Quickstart: validating Settings, Limits, and Strategy Profiles (011)

Validation guide, not implementation. Contracts:
[dashboard-settings-http](./contracts/dashboard-settings-http.md),
[cli](./contracts/cli.md), [config-profile-file](./contracts/config-profile-file.md),
[trail-entries-v8](./contracts/trail-entries-v8.md). Types: [data-model.md](./data-model.md).

## Prerequisites

- Toolchain through mise only (`mise.toml`: Rust 1.100.1, cargo-nextest 0.9.154, cargo-deny 0.22.3).
- If `~/.cargo` is read-only in the sandbox, copy the registry to `/tmp` and set `CARGO_HOME`
  (see project memory); one pre-existing `market_start` test is known to fail and is not caused
  by this feature.
- Hermetic: every scenario below uses in-process fakes (`tests/common/fake_binance.rs`,
  `fake_anthropic.rs`, `dashboard.rs`, `control.rs`); no network.

## Quality gates

```bash
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

Expected: all pass; one binary `target/release/actrader`, no OpenSSL in `cargo tree`.

## Scenario checks (automated, `crates/actrader/tests/settings_*.rs`)

| # | Story | Run | Expected |
|---|---|---|---|
| 1 | US1 | `cargo nextest run -E 'test(settings_page)'` | `/settings` and `/api/settings` list 10 limits + strategy + 4 tiers + threshold with value/default/bounds/source/explanation; read-only reopen has no controls |
| 2 | US1 | `-E 'test(settings_bounds)'` | each limit: tightest & loosest accepted, one step beyond refused and recorded `refused`; malformed (`""`, `abc`, `-1`, `0.123`) → 422, nothing recorded |
| 3 | US1 | `-E 'test(settings_pending)'` | risk 1 → 0.5: outcome `pending`; cycle running at change uses 1 %; next cycle's Decision Record `config.risk_per_trade = 0.5` |
| 4 | US1/FR-011 | `-E 'test(settings_promotion)'` | Killed Instance: pending promoted at next candle close (fake clock), `settings_promoted` entry; tighten daily loss below today's loss → no halt before promotion, halt at first evaluation after |
| 5 | US2 | `-E 'test(settings_loosen)'` | 500 USDT, daily loss 3 → 5: preview text contains `25 USDT` and `15 USDT`; apply without token → 409; dismissed → nothing recorded; with token → record holds exact text and `confirmation_given: true` |
| 6 | US2 | `-E 'test(settings_stale)'` | confirmation from screen A, change from screen B, confirm on A → 409 `stale`; second loosening judged vs in-force value |
| 7 | US2 | `-E 'test(consequence)'` (unit) | one passing case per limit formula; reward-to-risk 1.5 → 1.2 is `loosen`, → 2.0 is `tighten`; no-price fallback text |
| 8 | US3 | `-E 'test(settings_agents)'` | fake Strategist output with `risk_per_trade`, `strategy_profile`, `tier` keys → settings identical, `ignored_control_attempts` recorded, warning logged; news injection fixture changes nothing |
| 9 | US3 | `-E 'test(settings_security)'` | POST without secret / foreign Origin / foreign Host → 007 refusal, nothing changed |
| 10 | US4 | `-E 'test(strategy_profile)'` | switch to breakout → next Decision Record `strategy_choice.profile = breakout`, version 1; Strategist prior part contains breakout text; discretionary with no `chosen_style` → invalid output, no order; open position stop/target untouched |
| 11 | US5 | `-E 'test(settings_tiers)'` | news analyst → advanced: next cycle usage record for that role shows advanced model, others unchanged; `premium` → 422 with available tiers; policy evaluation identical across tiers |
| 12 | US6 | `-E 'test(profile_save)'` | save `cautious` → file 0600 with exactly 15 keys; overwrite requires confirmation listing dropped keys; name `bad/name` or 41 chars refused |
| 13 | US6 | `-E 'test(profile_cli)'` | `profile list/show --json` valid JSON; `delete` without TTY and `--yes` exits 1; with `--yes` deletes |
| 14 | US6 | `-E 'test(config_layers)'` | start `--profile cautious --limit risk_per_trade=0.3`: summary labels `profile cautious` and `command line`; out-of-bounds profile value → exit 1, stderr names setting, bound, profile; looser-than-default line shows quote amount |
| 15 | FR-039 | `-E 'test(audit_fixture)'` | fixtures v1…v7 and new v8 verify; v7 Decision Records read with `strategy_choice = trend_following@1` |
| 16 | FR-016 | `-E 'test(settings_trail_unwritable)'` | trail write fails 3× → 503, value unchanged, nothing pending |
| 17 | FR-013 | `-E 'test(settings_idempotent)'` | same `request_id` twice → same answer, one trail entry |

## Manual smoke (optional, paper mode, real dashboard on loopback)

```bash
mise exec -- cargo run --release --locked -- start BTC/USDT 15m --allocation 500
# open the printed dashboard URL, go to /settings
# 1. set risk per trade to 3   → refusal message with the 2 % bound, value stays 1 %
# 2. set daily loss to 5       → confirmation mentions 25 USDT (previously 15 USDT); confirm
#                                → row shows "pending, takes effect at about HH:MM UTC"
# 3. choose breakout, save as "cautious"
mise exec -- cargo run --release --locked -- status <instance-id>
mise exec -- cargo run --release --locked -- profile show cautious --json
mise exec -- cargo run --release --locked -- start BTC/USDT 15m --profile cautious --limit risk_per_trade=0.3
```

Expected: `status` shows `Operator, dashboard (<UTC>)` sources; summary of the second start labels
`profile cautious` and `command line`, and marks daily loss "looser than default — 25 USDT".
