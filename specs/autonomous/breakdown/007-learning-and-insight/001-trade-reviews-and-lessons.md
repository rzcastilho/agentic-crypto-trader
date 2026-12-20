# 007-learning-and-insight / 001 — Trade reviews and Lessons

**Source:** [03 § FR-13 Learning and memory](../../agentic-crypto-trader/03-functional-requirements.md#fr-13-learning-and-memory), [02 § J-10 Review and learning](../../agentic-crypto-trader/02-user-journeys.md#j-10-review-and-learning), [11 § 3. Role-specific rules](../../agentic-crypto-trader/11-agent-team-and-decision-protocol.md#3-role-specific-rules), [08 § EC-9 Learning](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-9-learning), [04 § DM-17 Trade Review](../../agentic-crypto-trader/04-data-model.md#dm-17-trade-review), [04 § DM-18 Lesson](../../agentic-crypto-trader/04-data-model.md#dm-18-lesson), [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard)

**Prerequisites:** 006-remote-and-always-on (all files).

## Prompt

> The agent team now learns from its own trades, but only through what the Operator approves. A Reviewer looks back at every closed trade and periodically proposes short Lessons; accepted Lessons enter the agents' context from the next cycle.
>
> After every closed trade the Reviewer writes a Trade Review linked to the trade's Decision Records: what was expected at entry, what happened, each agent's contribution, mistakes identified, and candidate Lessons. It judges decisions by the quality of reasoning given the information available at the time, and separately by outcome, and labels the two distinctly. Weekly, or every 10 closed trades by default, it writes a Period Review with proposed Lessons. A Lesson is a short statement with a scope (this Instance, this pair, or all Instances), its supporting trades, its origin mode, and a status: pending, accepted, rejected, or retired. A lessons page lists them with accept, edit, and reject controls; each decision is an Operator Action. Only accepted Lessons enter agent context, capped per scope; when the cap is reached the Operator is asked to retire older ones. Lessons learned in backtest mode stay separate and apply to paper or live only if the Operator promotes them. Operator rejection notes on Approval Requests are given to the Reviewer. The Reviewer never takes part in decision cycles. Two contradictory Lessons are flagged, and one must be retired or edited before both can be active. Too few trades for a Period Review produces a statement of insufficient evidence and no proposals. Accepted Lessons are included in the machine-to-machine export.
>
> Acceptance scenarios: when a trade closes by stop, a Trade Review appears linked from its Decision Record within the next review run; when the Operator accepts a pair-scoped Lesson, the next cycle's snapshot for that pair contains it and other pairs' snapshots do not; when a Period Review is due after only two trades, it states insufficient evidence; when a backtest produces a Lesson, it is not applied to a paper Instance until promoted.

## Scope boundary

Parameter change proposals and their before/after reporting are 007-learning-and-insight/002-parameter-change-proposals.
