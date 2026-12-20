# 001-mvp / 007 — Instance dashboard and Decision Record pages

**Source:** [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [08 § EC-7 Dashboard states](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-7-dashboard-states), [06 § NFR-1 Performance](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-1-performance), [06 § NFR-3 Security](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-3-security), [01 § 4. Jobs-to-be-done](../../agentic-crypto-trader/01-personas-and-jobs.md#4-jobs-to-be-done)

**Prerequisites:** 001-mvp/006-paper-execution.

## Prompt

> The Operator can now watch a paper Instance work and understand every decision it makes from a web dashboard served by the Instance itself. An Operator with no trading background should be able to read a Decision Record page and explain why a trade was taken and what the maximum loss was.
>
> A persistent header shows exchange, pair, interval, mode, and Instance state; paper and backtest are labelled as simulated in text, not only colour. The Instance view shows a price chart with candles, the position's entry, stop, and target, and markers for past entries and exits — selecting a marker opens its Decision Record. It shows the current position (quantity, average entry, current value, unrealized result, distance to stop and target), open orders, and Instance capital; a live activity feed of the current cycle (which agent is working, each output as it completes, the proposal, verdicts, and outcome); and a risk panel listing each limit, its measured value, and how close it is to tripping. A Decision Record page reads as a narrative in order: snapshot summary, each agent's report, the proposal, objections, Policy Engine results rule by rule, orders and fills, and the eventual result. The page updates without manual refresh, at most 2 seconds behind the Instance, and shows the time of the last market data with a clear stale or disconnected indicator. Empty and loading states are explicit: before the first cycle the page shows the time until it runs; with no trades it explains that "no action" cycles are normal and links to the latest record; while loading it shows a skeleton, never a blank page. The dashboard listens only on the local machine, and state-changing requests are protected against being triggered by other web pages. A stopped paper Instance's dashboard can be reopened read-only from the command line.
>
> Acceptance scenarios: when the Operator selects an exit marker, the Decision Record page shows every rule's result for that cycle; when the connection to the Instance drops, a banner marks the shown state as stale and disables controls; when a 15-minute Instance has just started, the page says when the first cycle will run.

## Scope boundary

No approvals, kill switches, settings changes, performance analytics, or Account view — only the read-mostly Instance view and Decision Record pages.
