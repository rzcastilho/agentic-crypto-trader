# 002-operator-control / 002 — Instance kill switch, resume, and manual position control

**Source:** [12 § RP-6 Kill switch](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-6-kill-switch), [12 § RP-5 Loss halts](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-5-loss-halts), [03 § FR-7 Risk enforcement](../../agentic-crypto-trader/03-functional-requirements.md#fr-7-risk-enforcement), [03 § FR-6 Order execution and position management](../../agentic-crypto-trader/03-functional-requirements.md#fr-6-order-execution-and-position-management), [03 § FR-4 Decision cycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-4-decision-cycle), [02 § J-8 Halt and kill switch](../../agentic-crypto-trader/02-user-journeys.md#j-8-halt-and-kill-switch), [08 § EC-4 Halts and kill switch](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-4-halts-and-kill-switch), [04 § DM-21 Operator Action](../../agentic-crypto-trader/04-data-model.md#dm-21-operator-action)

**Prerequisites:** 002-operator-control/001-approval-gate.

## Prompt

> The Operator can stop an Instance dead or step in on its position at any moment, from the dashboard or the command line, and always knows why an Instance is halted and what it takes to resume. Every such action is recorded as an Operator Action.
>
> The Instance Kill Switch asks the Operator to choose between keeping positions with their stops and flattening. Either way it cancels pending entry orders and Approval Requests and stops all cycles. With "keep positions", stops and targets stay in place and the Position Monitor keeps verifying them; with "flatten", resting orders are cancelled and the position is sold at the fastest available order type, then zero position or residual dust is verified. A kill bypasses the autonomy threshold and activity limits and touches only the Instance's own orders. Triggering it twice is a no-op that reports current status. A Killed Instance places no further orders and resumes only through an explicit action that restates current positions and limits. A halted Instance shows a banner with the tripped rule, measured value, limit, and resume condition; resume is refused while the condition still holds, showing the current value. Resuming from a drawdown halt asks explicitly whether to reset the peak to current equity. Daily halts clear at the daily reset while a drawdown halt stays. From the dashboard the Operator can also close the position at market, cancel a pending entry, tighten the stop, and request an immediate decision cycle; each passes the Policy Engine. Every destructive or money-affecting control asks for a confirmation that restates its effect.
>
> Acceptance scenarios: when the Operator kills with "flatten", the position is sold and the Instance shows Killed with zero position; when a loss halt trips during a partly filled entry, the unfilled part is cancelled and the filled part stays protected; when the Operator tries to resume from a drawdown halt while drawdown is still beyond the limit, the resume is refused with the measured value; when the Operator closes the position from the dashboard, the Decision Record marks the exit as Operator-initiated.

## Scope boundary

The Global Kill Switch across Instances and accounts belongs to 005-multi-instance-account.
