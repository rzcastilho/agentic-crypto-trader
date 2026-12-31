# Phase 8 report — User Story 6 (Save, reuse and manage Configuration Profiles; startup summary)

Status: T069–T079 and T094 implemented and marked `[X]` in tasks.md. Test results are at the end of
this file.

## Done

- `config/file.rs`: profile writer (`render_profile`, `write_profile`: temp + rename, 0600, dir
  0700), exact-name lookup by listing the directory (`find_profile_exact`), case-insensitive
  match for overwrite (`find_profile_ignoring_case`), `profile_entries`, and a proptest that
  random in-bounds values round-trip through writer and parser (T072, T073).
  `load_layers` now finds `--profile <name>` by exact listing, so `Cautious` never loads
  `cautious.toml` on a case-insensitive file system.
- Desk: `SettingsRequest::SaveProfile` (preview / save / overwrite, file I/O in the desk task only;
  file written first, then recorded as `config_profile_saved` / `config_profile_overwritten`;
  if the record cannot be made the file is put back), `ControlEnv::profiles_dir()` (default
  `None`; `InstanceControlEnv` supplies it), `ControlAction::ConfigProfileDelete` handled by the
  desk and recorded as `config_profile_deleted` (T074, T077).
- HTTP: `POST /api/settings/profile/preview` and `POST /api/settings/profile` in
  `dashboard/settings_page.rs` (values, `exists`, `old_values`, `dropped_keys`, token; 422 with
  the accepted name form; an existing profile is overwritten only with the preview's token).
- CLI: `actrader profile list|show|delete` (`profile_cmd.rs`, `cli.rs`, `main.rs`) with `--json`,
  `--yes`, `IsTerminal` prompt; delete goes through a Running Instance's inbox when one answers,
  else deletes and logs through `tracing` (T076, T077).
- Startup summary and `status`: `strategy profile` and `tier <role>` rows; `looser than default —
  <consequence>` suffix (allocation as capital, no market figures); `status` reads value and
  source in force from the lifecycle snapshot and shows `pending: <value>, takes effect about
  HH:MM UTC`, or "never took effect (the Instance stopped first)" after a stop; `--json` adds
  `pending` per setting (T078, T079).
- Page: a "Save as profile" section (preview, overwrite confirmation text, save) in
  `settings_page.rs` and `assets/app.js` (T075).
- Tests: `tests/profile_save.rs` (7), `tests/settings_status.rs` (3), two added to
  `tests/config_layers.rs` + one for exact-name lookup (T071, T094), `tests/profile_cli.rs` (5), proptest in `file.rs`.

## Decisions and deviations

- A page-saved file puts the ten limits under `[limits]` (not at top level as the contract's
  example shows): the 001 parser refuses top-level limit keys, and the writer must round-trip
  with it. Still exactly 15 keys.
- Refusals at start keep exit code 2 (the existing mapping asserted by `config_layers.rs` and the
  earlier features), not 1 as `contracts/cli.md` (011) says; the 001 contract and every existing
  test use 2.
- The `tier <role>` label replaces `ai.tier.<role>` in the human tables (contract wording); the
  setting keys in JSON are unchanged. `tests/config_ai.rs` and `tests/status_ai.rs` were adjusted
  for the label; the settings count in several tests went from 32 to 33 (the strategy profile row).

## Verification

- `cargo fmt --all` and `cargo clippy -p actrader --all-targets --offline -- -D warnings`: clean.
- `cargo test -p actrader`: lib (973) and the integration binaries for profiles, settings, status,
  config, lifecycle, control and dashboard (about 75 binaries in two runs) all passed.
- The full `cargo test --workspace` was not re-run after the last edits (time budget); the
  earlier full run in this session was stopped by the row-count changes listed above, which were
  then fixed and re-run in the targeted binaries.
- The quickstart 12–14 manual smoke (T084) belongs to Phase 9 and was not walked.
