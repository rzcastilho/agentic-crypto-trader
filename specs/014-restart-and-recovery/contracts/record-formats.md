# Contract: Stored formats — trail v10, venue log v1, liveness log v1, record v2

Field-level definitions are in [data-model.md](../data-model.md); this file fixes the
compatibility promises other features and later versions rely on.

## Trail (`records/<id>/trail.jsonl`), record format 10

- New envelope `kind = "recovery"` with `event ∈ {offline_period, reconciliation, summary,
  skipped_aggregate, partial_record_discarded, superseded, abandoned_by_fresh_start}`.
- New `execution` events `order_intent`, `intent_resolved`.
- Decision Record `skip_reason` gains `instance_not_running | asleep_or_suspended |
  no_connectivity | recovery_in_progress`; `outcome = abandoned` gains reason `interrupted`.
- Operator Action entry version 4: `start_choice`, `start_fresh`, `rerun_reconciliation`,
  `dismiss_recovery_summary`.
- Approval events gain cancel reason `instance_restarted`.
- Readers: accept formats 1..=10; unknown `kind`/`event` in a v ≤ 10 line → `verify` reports
  `UnreadableEntry`; a line with v > 10 → `UnsupportedFormatVersion` and, at start, an unsure
  halt `unknown_record_kind` (Edge Case "newer version").
- `verify`: a `partial_record_discarded` entry whose quarantine file exists and whose
  `byte_len` matches is reported as information, not failure.

## Venue log (`records/<id>/venue.jsonl`), format 1

- One line per venue mutation, fsynced before the venue answers.
- Idempotency: `client_id` is unique among `accepted` lines; a repeated place returns the
  existing order and writes nothing.
- Hash chain as the trail; torn tail handled by the shared quarantine rule.
- Later live reconciliation (004-live-trading/005) replaces this source with the exchange
  account; the reconciliation steps and summary format do not change.

## Liveness log (`records/<id>/liveness/<YYYY-MM-DD>.jsonl`), format 1

- Tick every 15 s and at every state change; daily segment chained to the previous one.
- Only the tail is read on the hot path (recovery, sibling checks, status).

## Instance record (`instances/<id>.json`), schema 2

- Adds `superseded_by`, `orderly_stop`, `last_liveness_at`, `recovery`; v1 readable (fields
  default to none); writers write v2; replaced atomically, owner-only (0600).

## Risk state (`records/<id>/risk_state.json`), format 4

- Adds halt rule `unreconciled` with `cause`; 1..=3 readable.

## Permissions

All new files and quarantine files are owner-only (0600; directories 0700), via
`paths::create_new_private_file` / `write_private_file_atomic`.
