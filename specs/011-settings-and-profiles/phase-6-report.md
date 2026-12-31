# Phase 6 report — User Story 4 (Choose a strategy profile per Instance)

Status: T053–T064 implemented and marked `[X]` in tasks.md. Full-workspace test result is at the
end of this file.

## Done

- `agents/strategy_profiles/`: four embedded Markdown files with TOML front-matter
  (`trend_following`, `mean_reversion`, `breakout`, `discretionary`, all version 1);
  `StrategyProfile::content()` parses them once (`StrategyProfileContent`: label, summary,
  description, read-only parameters). `parse_named` gives the refusal that names the four.
- `agents/instructions/strategist.md` no longer carries profile text (now `strategist@1.1.0`);
  the selected profile's text is the Strategist's `strategy_profile` prior part
  (`protocol::run_bounded_under`; `run_bounded` keeps the default profile for older callers).
- `chosen_style: Option<Style>` on the Strategist output and its schema;
  `StrategistOutput::parse_for(raw, profile)` requires it under discretionary and refuses it
  elsewhere (invalid output → the existing one-retry path). The last valid style travels in the
  protocol ledger (`Ledger::chosen_style`).
- `CycleRunner` takes the profile from the settings snapshot each cycle, runs the protocol under
  it, stamps `strategy_choice` / `versions.strategy_profile` on the Decision Record (format 8) and
  tells the Executor the cycle's choice (`ExecutionHandle::cycle_strategy`). The Executor stamps
  `order_request` (place) and `position_closed` entries with the choice of the cycle that decided
  the entry; a trade keeps its entry's profile when the profile changes before it closes.
- `--strategy-profile` flag and `RawSettings.strategy_profile`; the file key was already there.
- Dashboard: `POST /api/settings/strategy_profile` (+ `/preview`) with no confirmation, `422`
  naming the four on an unknown name; the page shows version, summary, description, parameters,
  the open-position note, and a select form.

## Notes

- The desk already recorded `strategy_profile_change` as a neutral change; no change was needed
  there beyond the HTTP path.
- Executor stamping is in memory (cycle → entry → position). After a restart a position that was
  open keeps `trend_following@1` on its closing entry unless the profile of its entry is told again.
- `clippy::large_enum_variant` fired on `cli::Command` once `StartArgs` grew; allowed with a note.
- Tests: `tests/strategy_profile.rs` (8) plus unit tests in `strategy_profiles/mod.rs` and
  `agents/outputs.rs`.

## Verification

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --all-features --locked
  -- -D warnings`: clean.
- `cargo test --workspace --all-features --locked --no-fail-fast`: all 136 test binaries passed.
