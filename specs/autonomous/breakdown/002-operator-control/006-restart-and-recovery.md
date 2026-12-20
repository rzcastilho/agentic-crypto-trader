# 002-operator-control / 006 — Restart and recovery

**Source:** [02 § J-9 Restart and recovery](../../agentic-crypto-trader/02-user-journeys.md#j-9-restart-and-recovery), [06 § NFR-4 Reliability and availability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-4-reliability-and-availability), [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [08 § EC-1 Startup](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-1-startup), [08 § EC-5 Data and connectivity](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-5-data-and-connectivity)

**Prerequisites:** 002-operator-control/005-alerts-and-health.

## Prompt

> A crash, sleep, power loss, or network loss no longer costs the Operator their Instance's history or leaves them guessing: restarting picks up exactly where it stopped, and the Operator gets a summary of what happened while it was down.
>
> State is persisted before and after every order request, so an Instance can restart at any point and reconstruct what it did. Starting an Instance for the same exchange, pair, interval, and mode resumes the prior state after reconciling its position and orders; for backtest and paper an option starts fresh instead. If prior state belongs to a different allocation or profile, the Operator is asked to resume with previous settings or start fresh. After an unexpected stop the Instance reaches Running or Halted with a recovery summary within 60 seconds. Missed cycles are recorded as skipped, never replayed, and the dashboard shows "offline since" until recovery. During network loss no entries are made and positions stay protected; on recovery the Instance reconciles, then resumes. Every order operation is safe to resume after interruption without creating a duplicate order. When the system is unsure what state it is in, it places no new entry, keeps protection for any open position, tells the Operator, and waits. One Instance failing never affects another.
>
> Acceptance scenarios: when the process is killed with a paper position open and restarted, the Instance resumes with the same position and stop and lists the three skipped cycles; when the machine wakes from sleep, the dashboard shows the offline period and no missed cycle is executed late; when the Operator restarts with a different allocation, the program asks whether to resume previous settings or start fresh.

## Scope boundary

Reconciliation against a real exchange account is part of 004-live-trading/005-reconciliation.
