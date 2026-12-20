# 001-mvp / 001 — CLI walking skeleton

**Source:** [00 § 4. Product shape](../../agentic-crypto-trader/00-overview.md#4-product-shape), [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [03 § FR-14 Configuration](../../agentic-crypto-trader/03-functional-requirements.md#fr-14-configuration), [02 § J-2 Start an Instance](../../agentic-crypto-trader/02-user-journeys.md#j-2-start-an-instance), [04 § DM-2 Instance](../../agentic-crypto-trader/04-data-model.md#dm-2-instance), [08 § EC-1 Startup](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-1-startup), [07 § 3. Components](../../agentic-crypto-trader/07-architecture-overview.md#3-components)

**Prerequisites:** None — first slice of the MVP.

## Prompt

> The Operator can install one command-line program and start, list, and stop trading Instances from it, each with its own local web page. This is the walking skeleton that every later feature plugs into: nothing trades yet, but the program runs, validates its input, serves a dashboard, and reports a clear lifecycle state.
>
> The primary action starts an Instance and takes two required parameters, a trading pair written in one canonical form (base and quote asset, for example BTC/USDT) and a candle interval from a fixed supported set between 5 minutes and 1 day. Optional parameters are the mode (backtest, paper, or live; paper by default, and only paper is accepted for now), the exchange (the first supported exchange by default), a capital allocation in the pair's quote asset, a named configuration profile, and a pinned dashboard port. Settings resolve in a fixed order: built-in defaults, account-level configuration, named profile, then command-line parameters; the startup summary prints each resolved value and where it came from. On start the program picks a free local port at random, serves a placeholder dashboard there, and prints the dashboard address, Instance identifier, exchange, pair, interval, mode, allocation, and active limit values. Every Instance is always in exactly one state — Starting, Running, Halted, Killed, Stopping, Stopped, or Failed — and both the command line and the dashboard show the state and the reason for the latest transition. Further actions list Instances on the machine (identifier, pair, interval, mode, state, address) and stop an Instance. Human-readable output works without colour; list and status actions offer a machine-readable output option. The product ships as a single self-contained executable; failures print to the error stream with a non-zero exit code.
>
> Acceptance scenarios: when the Operator passes interval "2m", the program exits naming the supported intervals; when the pinned port is in use, it exits with a message saying so; when an invalid or inconsistent configuration value is given, it refuses to start and names the setting; when the Operator starts a paper Instance and then lists Instances in machine-readable form, the list contains that Instance in state Running with its dashboard address, and stopping it moves it through Stopping to Stopped.

## Scope boundary

No market data, agents, orders, or real dashboard content — only the program shell, configuration resolution, Instance lifecycle, and a placeholder page.
