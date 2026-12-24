# Contract: Audit trail entry format v5

Base: [006 trail-entries-v4.md](../../006-paper-execution/contracts/trail-entries-v4.md).
Requirements: FR-021, SC-010, Constitution VIII. Research R9.

- The envelope is unchanged. New decisions are written with `v = 5` and
  `versions.record_format = 5`. Risk events, executions and corrections keep their formats.
- Only change to a decision body: every `usage[]` entry has `provider`, a non-empty string
  (`anthropic` or `claude_code` in this version).
- Formats 2–4 must not carry a provider name. On read it is "not recorded".
- A trail may hold v1–v4 entries followed by v5, never v5 followed by an older decision format.
- Readers accept 1–5; a higher version is `unsupported_format_version`.
- No stored byte is rewritten. The committed v1 to v4 fixtures must verify unchanged; a new
  `trail-v1-v2-v3-v4-v5/` fixture is written once by the refuse-to-overwrite generator.
- `record show`: each agent's `Usage:` line gains `, provider <name>` or `, provider not recorded`.
  `--json` gives `usage[].provider`, `null` when not recorded. The dashboard record page shows the
  same.
