# 008-records-and-polish / 001 — Exports with reporting-currency values

**Source:** [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [05 § INT-8 Reference exchange rate sources](../../agentic-crypto-trader/05-integrations.md#int-8-reference-exchange-rate-sources), [06 § NFR-11 Compliance](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-11-compliance), [06 § NFR-6 Privacy](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-6-privacy), [08 § EC-5 Data and connectivity](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-5-data-and-connectivity)

**Prerequisites:** 007-learning-and-insight (all files).

## Prompt

> The Operator can hand their accountant a clean record of every trade and cost, with values in Brazilian reais, without the product pretending to do tax calculation.
>
> The Operator configures a reporting currency — for this Operator, the Brazilian real. For every fill and fee the system records the value in the reporting currency using two reference rates at fill time: the exchange's own market rate between the quote asset and the reporting currency where one exists, and an official daily reference rate for the fill date. It stores both rates, both values, and their sources. If a rate is unavailable at fill time, the fill is recorded without a converted value, filled in later, and marked. The Operator can export trades, fills, Decision Records, and cost records for a date range in a common tabular format and a common structured text format; each fill and fee row carries its reporting-currency values, and rows with a missing or late rate are marked. Exports contain no credentials. The dashboard lists every outside service that receives data from the product and what is sent to each. No tax calculation is performed.
>
> Acceptance scenarios: when the Operator exports last month's fills as a table, each row has the USDT amount, both BRL values, both rates, and their sources; when the official rate was unavailable at fill time and obtained the next day, that row is marked as late; when a fee was charged in BNB, the row shows the BNB amount and its converted values.

## Scope boundary

No tax reports or jurisdiction-specific fields beyond the converted values.
