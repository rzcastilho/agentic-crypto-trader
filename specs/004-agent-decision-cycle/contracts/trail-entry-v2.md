# Contract: Audit trail entry format v2 (feature 004)

Base: [003 trail-entry.schema.json](../../003-audit-trail/contracts/trail-entry.schema.json).
Requirements: FR-035, FR-036, Constitution VIII, NFR-10.5. Research B16. Field list:
[data-model.md §10](../data-model.md).

- Envelope unchanged: `{v, seq, kind, prev, entry, hash}`; `hash` covers the exact stored entry
  bytes; `prev` links to the previous entry's hash. New writes set `v = 2`.
- `kind = "decision"` with `v = 2` → body is `DecisionRecordV2`. `kind = "correction"` body is
  unchanged (v1 shape) and may be written with `v = 2`.
- A trail may contain v1 entries followed by v2 entries; never v2 followed by v1.
- Readers (`verify`, `status`, `record show`, cycle runner tail for `recent_decisions`) accept
  `v ∈ {1, 2}`; `v > 2` → `unsupported_format_version` failure (003 behaviour).
- `verify` checks for v2 decisions, in addition to 003 rules: `DecisionRecordV2::validate`
  (data-model §10 rules), `invocations ≤ 6`, `skip_reason` in the closed set.
- Upgrade is read-side only: stored v1 bytes are never rewritten (would break the chain).
- Fixtures: `tests/fixtures/audit/trail-v1/` (existing, must still verify — SC-011) and new
  `tests/fixtures/audit/trail-v1-v2/` (v1 entries then v2 entries covering every outcome),
  produced by the refuse-to-overwrite generator (`mise run fixtures-audit`).
