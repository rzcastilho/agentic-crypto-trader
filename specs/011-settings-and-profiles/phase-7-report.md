# Phase 7 report — User Story 5 (Model tier per agent role)

Status: T065–T068 implemented and marked `[X]` in tasks.md. Full-workspace test result is at the
end of this file.

## Done

- `tests/settings_tiers.rs` (8 tests): defaults and sources with a role note per row; a tier
  change is pending, needs no confirmation and is recorded as `model_tier_change`; `premium` →
  `422 unknown_tier` with role and available tiers, recorded as a refusal; the next cycle's usage
  records show the new tier and model for that role only, a cycle begun before the close keeps its
  tiers; Policy results identical under every tier assignment; `--tier role=tier` layering and
  its error text; the page renders a row, note and select per role.
- Gateway/usage path: `Gateway::invoke_as(role, tier, …)`; `Gateway::invoke` keeps the
  configured tier and delegates. `protocol::run_bounded_under` takes the cycle's `Tiers`
  (a role it does not name runs on the gateway's own tier); each `Request` carries its tier, so
  the model, price, report and usage line all follow it.
- `CycleRunner` holds `tiers`: from `config.ai` at build time, replaced from the settings snapshot
  at the start of each cycle (`take_settings`), never re-read during the cycle (FR-011, FR-028).
- Desk: tier changes were already judged neutral (no confirmation) and recorded as
  `model_tier_change`. New `SettingsRequest::UnknownTier` / `ControlDeskHandle::refuse_unknown_tier`
  records the refusal (`SettingsRefusal::UnknownTier { role }`, reason `unknown_tier`) and answers
  it; repeats of a recorded request id get the first answer.
- HTTP: `POST /api/settings/tier.<role>` and `/preview` (a tier name outside `standard`/`advanced`
  → 422 with `role` and `available`); `role_note` in each tier row of `/api/settings`.
- Page: tier rows show the role note and a select form (the JS is generic over `data-key`).
- CLI: repeatable `--tier ROLE=TIER` → command-line layer in `RawSettings.tiers` → `AiLayer.tiers`;
  errors name the setting, source and the roles/tiers there are. `config/ai.rs` tier-unknown
  message now names the role and the available tiers.

## Notes

- `strategy_profile.rs` `StartArgs` literals gained `tier: Vec::new()` (new field).
- The unknown-tier refusal passes a placeholder `SettingChange` (value = tier in force) to the
  existing `refuse` path, because `SettingValue` is `Copy` and cannot carry the rejected text.
- `control` may not name `crate::agents` (`tests/control_boundaries.rs`), so the desk and request
  types take `AgentRole`/`ModelTier` through a `pub use` in `config/settings.rs`.

## Verification

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --all-features --locked
  -- -D warnings`: clean.
- `cargo test --workspace --all-features --locked --no-fail-fast`: all 137 test binaries passed
  (the known `market_start` failure did not occur in this run).
