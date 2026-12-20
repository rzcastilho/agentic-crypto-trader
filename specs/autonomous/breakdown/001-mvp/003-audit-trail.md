# 001-mvp / 003 — Append-only audit trail

**Source:** [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [06 § NFR-5 Data integrity and auditability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-5-data-integrity-and-auditability), [06 § NFR-7 Observability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-7-observability), [04 § DM-5 Decision Record](../../agentic-crypto-trader/04-data-model.md#dm-5-decision-record), [04 § 3. Relationship rules](../../agentic-crypto-trader/04-data-model.md#3-relationship-rules), [04 § 4. Retention](../../agentic-crypto-trader/04-data-model.md#4-retention), [04 § 1. Entity overview](../../agentic-crypto-trader/04-data-model.md#1-entity-overview), [07 § 1. Guiding principles](../../agentic-crypto-trader/07-architecture-overview.md#1-guiding-principles)

**Prerequisites:** 001-mvp/002-exchange-market-data.

## Prompt

> The Operator can trust that every decision the product makes is written down before it acts and cannot be quietly changed afterwards. This slice gives each Instance a local record store and starts writing a Decision Record at every candle close, so that later agent, risk, and execution features only add content to an audit trail that already works.
>
> At each closed candle the Instance writes a Decision Record holding the Market Snapshot (or a reference to it), the configuration values and versions in force, and the cycle outcome — for now always "no action". Records are append-only and tamper-evident: normal operation never edits or deletes them, corrections are new entries that reference the original, and an alteration made outside the product is detectable. The Operator can run a verification action from the command line that checks the whole trail and reports the first entry that fails. All timestamps are stored in universal time and shown in the Operator's local time zone with the zone named. Files are created readable and writable only by the Operator's user account. Each Instance also writes a structured operational log with severity levels, kept separate from the audit trail, and records cycle timing. If records cannot be written, nothing that depends on them may proceed: the Instance halts with the reason. Raw market data is kept in full for one year and compacted afterwards. Records written by one version stay readable by later versions.
>
> Acceptance scenarios: when a candle closes, a new Decision Record appears with the snapshot and an outcome of "no action"; when someone edits a stored record by hand, verification names the altered entry; when the record store becomes unwritable, the Instance moves to Halted with a reason that says so; when the Instance is restarted, earlier records are still present and verification passes.

## Scope boundary

No agent content, analytics, search, or export yet — only storage, integrity, verification, and the operational log.
