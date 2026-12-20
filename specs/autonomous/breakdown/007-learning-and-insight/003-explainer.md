# 007-learning-and-insight / 003 — Explainer question-and-answer

**Source:** [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [02 § J-13 Asking about a decision](../../agentic-crypto-trader/02-user-journeys.md#j-13-asking-about-a-decision), [11 § 1. Roles](../../agentic-crypto-trader/11-agent-team-and-decision-protocol.md#1-roles), [08 § EC-7 Dashboard states](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-7-dashboard-states), [04 § DM-25 Operator Question](../../agentic-crypto-trader/04-data-model.md#dm-25-operator-question)

**Prerequisites:** 007-learning-and-insight/002-parameter-change-proposals.

## Prompt

> The Operator, new to trading, can ask plain questions about anything the product did — "why was this entry vetoed?", "what tripped this halt?" — and get an answer grounded only in the stored records, with links to verify it.
>
> A read-only question-and-answer panel sits on every Decision Record, trade, halt, and performance figure. The Explainer answers in plain language using only stored records and links to the records it used; each question, answer, cited records, and its model usage are stored. Questions and answers never enter the agent team's context, never change a setting, and cannot trigger a cycle or an order. When asked to do something, the Explainer performs nothing and states where in the dashboard that action is performed. Its AI spend is tracked as its own cost category and counts toward spend caps, and it may use a cheaper model tier. When it is unavailable, the panel says so, records remain readable, and trading is unaffected.
>
> Acceptance scenarios: when the Operator asks why an entry was vetoed, the answer quotes the Risk Manager's stated reasons and links to that Decision Record; when the Operator asks the Explainer to close the position, it declines and points to the manual close control; when the AI provider is down, the panel shows unavailable and the Decision Record is still readable.

## Scope boundary

The Explainer has no access to settings, the agent team, or the Executor.
