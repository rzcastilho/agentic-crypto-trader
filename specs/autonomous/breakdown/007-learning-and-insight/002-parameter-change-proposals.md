# 007-learning-and-insight / 002 — Parameter change proposals and before/after impact

**Source:** [03 § FR-13 Learning and memory](../../agentic-crypto-trader/03-functional-requirements.md#fr-13-learning-and-memory), [08 § EC-9 Learning](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-9-learning), [04 § DM-19 Parameter Change Proposal](../../agentic-crypto-trader/04-data-model.md#dm-19-parameter-change-proposal)

**Prerequisites:** 007-learning-and-insight/001-trade-reviews-and-lessons.

## Prompt

> Beyond Lessons, the Reviewer can suggest tuning a strategy profile's parameters, and the Operator can see whether each accepted change or Lesson actually helped.
>
> A Period Review may include Parameter Change Proposals: the parameter, current and proposed value, rationale, and supporting evidence. Proposals take effect only after Operator acceptance, apply from the next cycle, and can never alter a hard limit — a proposal that would breach a hard limit is shown as invalid and cannot be accepted. The system reports performance before and after each accepted Lesson or parameter change so the Operator can judge its effect; when performance worsens after an acceptance, the report highlights it and offers retirement or reverting.
>
> Acceptance scenarios: when the Reviewer proposes raising a trend-following lookback parameter, the Operator accepts it and the next Decision Record shows the new value in force; when a proposal would set risk per trade above its bound, it is displayed as invalid with no accept control; when results over the 20 trades after an accepted Lesson are worse than the 20 before, the lessons page highlights it and offers retirement.

## Scope boundary

No automated optimisation or model retraining; changes happen only by Operator decision.
