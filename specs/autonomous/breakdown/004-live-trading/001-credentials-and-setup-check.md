# 004-live-trading / 001 — Exchange credentials and setup check

**Source:** [02 § J-1 One-time setup](../../agentic-crypto-trader/02-user-journeys.md#j-1-one-time-setup), [03 § FR-2 Credentials and setup](../../agentic-crypto-trader/03-functional-requirements.md#fr-2-credentials-and-setup), [05 § INT-5 Local secret store](../../agentic-crypto-trader/05-integrations.md#int-5-local-secret-store), [00 § 7. Hard constraints](../../agentic-crypto-trader/00-overview.md#7-hard-constraints), [06 § NFR-3 Security](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-3-security), [04 § DM-1 Exchange Account](../../agentic-crypto-trader/04-data-model.md#dm-1-exchange-account)

**Prerequisites:** 003-evidence (all files).

## Prompt

> Before any real money is involved, the Operator can connect an exchange account and get a clear verdict on whether it is safe to trade live with it. The product refuses credentials that could move funds off the exchange.
>
> The exchange credential is read only from the local secret store or a designated environment, never from a command-line parameter, and never appears in logs, records, exports, the dashboard, notifications, error messages, or AI model requests; a missing credential is named without revealing anything. A setup check action verifies each credential (exchange and AI provider), reports the permissions the exchange reports for the exchange credential, the visible spot balances, the clock offset between machine and exchange, the adapter's declared capabilities, and notification channel health. Live mode is refused when the exchange reports that the credential permits withdrawals or any non-spot trading; where the exchange cannot report permissions, the Operator must explicitly confirm that withdrawals are disabled, and the confirmation is recorded. The check warns, without blocking, when the credential is not restricted to the Operator's network address on an exchange that supports that. The product has no code path that requests a withdrawal, transfer, or account-settings change. Every record involving an exchange stores which exchange and account it refers to. Backtest and paper modes keep working without any exchange credential.
>
> Acceptance scenarios: when the credential allows withdrawals, the setup check fails with an explanation, live mode stays blocked, and paper mode still starts; when the credential is valid, read-and-spot-trade only, and IP-restricted, the check passes and lists balances and permissions; when the credential is unrestricted by network address, the check passes with a warning; when the secret is absent, the message names the missing secret.

## Scope boundary

Placing orders with the credential is 004-live-trading/002-binance-trading-adapter.
