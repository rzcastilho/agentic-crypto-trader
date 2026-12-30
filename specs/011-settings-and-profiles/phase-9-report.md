# Phase 9 report — Polish & Cross-Cutting

Status: T080–T084 done (T084 walked on paper only for the offline steps; see below).

## Done

- T080: `generate_fixtures_v1_v2_v3_v4_v5_v6_v7_v8` in `crates/actrader/tests/audit_fixture.rs`
  (ignored, refuses to overwrite) wrote `tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8/`
  once: the v7 trail plus two format 8 decisions (`breakout@1`; `discretionary@1` with style
  `mean_reversion`), a `position_closed` carrying `strategy`, and `operator_action` body v2
  entries (`limit_change` pending, `settings_promoted`, `config_profile_saved`). New tests: the
  v8 fixture verifies unchanged and keeps the v7 bytes as a prefix; it holds the format 8 entries.
  `older_fixture_dirs` now includes the v7 fixture, so every earlier fixture is re-verified and
  its byte prefix checked. `mise.toml` task description says "through v8".
- T081: glossary terms `strategy-profile`, `model-tier`, `configuration-profile`,
  `pending-change`, `loosening` (one or two sentences each, unit test), used on the settings page
  (headings of the strategy profile and limit rows, first model tier row, Pending badge,
  "Save as profile"). Limit rows now carry the existing limit help text.
- T082: `deny.toml` still has `openssl`, `openssl-sys`, `native-tls` and `aws-lc-sys` in `deny`;
  `cargo tree -i openssl` / `-i openssl-sys` find no package; `git diff main` shows no change to
  any `Cargo.toml`, `Cargo.lock` or `deny.toml`, so no new crate.
- T083: `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets --all-features
  --locked -- -D warnings` clean.
- T083 (cont.): `cargo nextest run --workspace --all-features --locked` — 2063 run, 2062 passed,
  1 failed: `market_start::the_snapshot_file_is_private_and_keeps_beating` (4.5 s under full-suite
  load; passes alone 3/3 at 2.6 s — timing flake, not touched by this feature).
  `cargo build --release --locked` ok (2m14s). `cargo deny --locked check`: advisories, bans,
  licenses, sources ok (duplicate `winnow` is an existing warning).
  The gates were run as the underlying cargo commands (same flags as the `mise` tasks, plus
  `--offline` and a copied `CARGO_HOME`) because mise would try to install tools.

## T084 — quickstart manual smoke (for the PR description)

Not walked end to end: it needs live Binance market data, a real Anthropic key (one is set in
this session's environment, so a live Instance would make paid calls) and a browser for the
dashboard. What was done instead:

- Release binary, empty `HOME`, no AI key: `actrader start BTC/USDT 15m --allocation 500 --limit
  risk_per_trade=3` → refused, exit 2, "risk per trade 3% is outside the allowed range", source
  "command line", "no Instance was started", "use a value from 0.1% to 2%". (Exit 2, not 1: the
  existing mapping, see the phase 8 report.)
- `actrader profile list` with no profiles → "no profiles found in …/actrader/profiles", exit 0;
  `profile show cautious --json` → "there is no profile named "cautious"", nothing changed.
- Steps 1–3 of the smoke and the second start with `--profile cautious --limit
  risk_per_trade=0.3` are covered by the automated scenarios, all passing in the full run above:
  `settings_bounds` (3 % refused with the 2 % bound), `settings_loosen` (500 USDT, 3 → 5 %: 25 and
  15 USDT in the confirmation), `settings_pending`, `profile_save` (`cautious`, 15 keys, 0600),
  `settings_status` (`status` pending line and sources), `profile_cli` (`show --json`),
  `config_layers` (profile + command line labels, looser-than-default line).
- Still for the Operator to do by hand if wanted: the same flow against a real dashboard.
