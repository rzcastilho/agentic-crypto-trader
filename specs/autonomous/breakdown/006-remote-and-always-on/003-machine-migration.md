# 006-remote-and-always-on / 003 — Moving evidence from laptop to always-on machine

**Source:** [02 § J-15 Moving from laptop to always-on machine](../../agentic-crypto-trader/02-user-journeys.md#j-15-moving-from-laptop-to-always-on-machine), [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [00 § 7. Hard constraints](../../agentic-crypto-trader/00-overview.md#7-hard-constraints), [06 § NFR-3 Security](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-3-security)

**Prerequisites:** 006-remote-and-always-on/002-heartbeat-monitor.

## Prompt

> The Operator rehearses on a laptop and trades live on an always-on machine. Evidence gathered on the laptop now counts on the other machine, so promotion to live does not mean starting the paper period over.
>
> The Operator can export promotion status, strategy profiles, and settings from one machine and import them on another. Each import is recorded as an Operator Action and is visible in the audit trail, so a live start whose promotion criteria are satisfied by imported evidence says so. Exports never contain credentials. Live Instances for one exchange account run on one machine only. After importing, the Operator runs the setup check on the new machine and starts the live Instance there.
>
> Acceptance scenarios: when the Operator exports from the laptop after a completed backtest and paper period and imports on the always-on machine, a live start there passes the promotion check and the audit trail shows the import; when the export file is inspected, it contains no credential; when the same export is imported twice, the second import reports that nothing changed.

## Scope boundary

Accepted Lessons join the export once the learning features exist (007-learning-and-insight/001-trade-reviews-and-lessons).
