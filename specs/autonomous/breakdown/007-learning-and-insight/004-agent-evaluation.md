# 007-learning-and-insight / 004 — Agent evaluation and hypothetical outcomes

**Source:** [11 § 9. Evaluating the agents](../../agentic-crypto-trader/11-agent-team-and-decision-protocol.md#9-evaluating-the-agents), [11 § 8. Extensibility](../../agentic-crypto-trader/11-agent-team-and-decision-protocol.md#8-extensibility), [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs)

**Prerequisites:** 007-learning-and-insight/003-explainer.

## Prompt

> The Operator can see whether each agent role earns its keep: how often each role's view matched what the market did next, and whether the Risk Manager's vetoes and the Operator's own rejections actually saved money.
>
> The system reports, per role, how often its directional view agreed with the subsequent price move over the relevant horizon. It reports how often the Risk Manager vetoed or reduced proposals and the hypothetical result of vetoed proposals, and the same hypothetical result for proposals that expired or were rejected by the Operator. Hypothetical results are labelled as such everywhere and never mixed with real results. Each agent role's cost is reported separately so the Operator can weigh its contribution against its spend.
>
> Acceptance scenarios: when the Risk Manager vetoed ten proposals last month, the evaluation shows the veto count and the hypothetical combined result of those ten, labelled hypothetical; when the Operator rejected three approvals, their hypothetical outcomes appear in a separate group; when real and hypothetical figures are shown together, they are never summed.

## Scope boundary

No new analyst roles; adding further roles is a later extension.
