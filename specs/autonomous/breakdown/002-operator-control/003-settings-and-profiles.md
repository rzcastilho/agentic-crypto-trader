# 002-operator-control / 003 — Settings, limits, and strategy profiles

**Source:** [03 § FR-14 Configuration](../../agentic-crypto-trader/03-functional-requirements.md#fr-14-configuration), [03 § FR-7 Risk enforcement](../../agentic-crypto-trader/03-functional-requirements.md#fr-7-risk-enforcement), [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [12 § RP-9 Bounds on Operator-configurable values](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-9-bounds-on-operator-configurable-values), [04 § DM-23 Strategy Profile](../../agentic-crypto-trader/04-data-model.md#dm-23-strategy-profile)

**Prerequisites:** 002-operator-control/002-kill-switch-and-manual-control.

## Prompt

> The Operator can see and safely change every limit and setting from a settings page, choose a trading style per Instance, and spend less on routine agent roles — without ever being able to set a limit outside its safe bounds.
>
> The settings page lists every limit and setting with its current value, its default, and a plain-language explanation. Changes are made only by the Operator, take effect from the next cycle, and are recorded with previous and new values. A change that loosens a limit requires a confirmation that restates the consequence in quote currency. Each configurable limit has a built-in tightest and loosest bound, and values outside are rejected — for example risk per trade from 0.1% to 2% (default 1%), minimum reward-to-risk from 3.0 down to 1.0 (default 1.5), entries per day 1 to 12 (default 4), Instance daily loss 1% to 5% (default 3%), Instance drawdown 3% to 15% (default 8%), spread limit 0.05% to 1% (default 0.2%), stop placement window 10 to 120 seconds (default 60), approval expiry 1 minute to one interval (default 30 minutes). Rules marked fixed are not configurable. The Operator selects one strategy profile per Instance from trend following (default), mean reversion, breakout, and discretionary, where the Strategist picks a style each cycle and states which. The Operator can assign a different AI model tier to each agent role. Named configuration profiles can be saved and used at start, and the startup summary shows each resolved value and its source.
>
> Acceptance scenarios: when the Operator sets risk per trade to 3%, the change is rejected showing the 2% bound; when the Operator loosens daily loss from 3% to 5% on a 500 USDT Instance, the confirmation states the new maximum daily loss of 25 USDT; when the Operator switches an Instance to the breakout profile, the next Decision Record shows the breakout profile in force; when an agent output proposes changing a limit, nothing changes.

## Scope boundary

Account-level settings (Account Risk Budget, pair exposure) and remote-access settings are configured in their own later features.
