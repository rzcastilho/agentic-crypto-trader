# Contract: Dashboard changes (feature 003)

Base: [001 dashboard.md](../../001-cli-walking-skeleton/contracts/dashboard.md),
[002 dashboard.md](../../002-exchange-market-data/contracts/dashboard.md). Read-only, loopback.

- A **Halted** Instance keeps serving its dashboard (FR-022). The page shows state `Halted` and
  the full halt reason (what happened, what was done, what to do incl. "no automatic resume in
  this version") — the reason comes from the in-memory shared record, so it is shown even when
  the lifecycle record file could not be written (FR-024).
- A small **Audit** line: `Audit trail: <entries> entries · last <local time (zone)>` from the
  running writer's in-memory chain head (no file read per request).
- No action buttons are added (no Operator write actions in this feature).
