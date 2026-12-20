# 008-records-and-polish / 002 — Decision Record search

**Source:** [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [06 § NFR-2 Scalability and capacity](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-2-scalability-and-capacity)

**Prerequisites:** 008-records-and-polish/001-exports-and-reporting-currency.

## Prompt

> Months into operation, the Operator can find the decisions they care about in seconds instead of scrolling through thousands of "no action" cycles.
>
> The Operator can search and filter Decision Records by date range, outcome (no action, proposal, position action, vetoed, rejected by policy, approved, expired), agent, exit type, and free text in the rationale. Results link to the Decision Record pages and can be exported in the same formats as other records. Filters combine, and the Operator can search one Instance or every Instance on the machine, with each result labelled by Instance and mode; backtest, paper, and live records are never mixed unless the Operator asks for all modes. Search stays responsive with two years of records for an Instance.
>
> Acceptance scenarios: when the Operator filters for Risk Manager vetoes in March, only vetoed cycles from March are listed; when the Operator searches the rationale for "breakout", every record mentioning it is found; when filtering by exit type "time exit", only cycles that produced a time-based exit appear.

## Scope boundary

Search is read-only; it never changes records.
