# Phase 5 report — User Story 3 (Agents and outside text cannot change any setting)

Status: complete. T048–T052 are marked `[X]` in tasks.md.

## Done

- `agents/containment.rs`: the control vocabulary is `FIXED_VOCABULARY` plus every `name` of the
  `LIMITS` table, built once in a `LazyLock<HashSet>`. New keys: `strategy_profile`, `profile`,
  `model_tier`, `tier`, `tiers`, `configuration_profile` (and `approval_expiry`, which the old
  hand-list lacked). `chosen_style` is deliberately not in it. Key-only matching is unchanged
  (free text is never scanned).
- T052 needed no code beyond T051: `strip_control` → `protocol.rs` sink → `audit/cycle.rs`
  already record each attempt in `ignored_control_attempts` and emit the `tracing` warning and the
  status-sidecar count; `settings_agents.rs` proves it for the new keys.
- Tests: `settings_agents.rs` (4: strategist output with setting/profile/tier keys → settings
  unchanged, attempts recorded and warned; every `LIMITS` name is a control key; `chosen_style` is
  a label; news-injection fixture changes nothing), `settings_security.rs` (1: no/wrong secret,
  foreign/null/missing Origin, foreign/look-alike Host on write and preview → 403/421, setting row
  and Operator Action count unchanged), `control_boundaries.rs` (+2: `config/settings.rs` and
  `control/consequence.rs` mention no gateway/provider; `agents` and `gateway` mention no `control`).

## Notes

- `chosen_style` is not yet a field of the Strategist output (phase 6), so AS5 is tested at the
  `strip_control` level, not through a full cycle.
- "Settings identical" is asserted on the `ResolvedConfig` the cycle runner was built from; the
  agent path has no handle to the desk by construction (boundary test).

## Verification

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --locked
  -- -D warnings`: clean.
- `cargo test --workspace --all-features --locked --no-fail-fast`: all passed.
