# 006-remote-and-always-on / 001 — Secured remote dashboard access

**Source:** [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [02 § J-14 Approving from a phone away from home](../../agentic-crypto-trader/02-user-journeys.md#j-14-approving-from-a-phone-away-from-home), [06 § NFR-3 Security](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-3-security), [07 § 5. Trust boundaries](../../agentic-crypto-trader/07-architecture-overview.md#5-trust-boundaries), [08 § EC-7 Dashboard states](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-7-dashboard-states), [04 § DM-26 Remote Session](../../agentic-crypto-trader/04-data-model.md#dm-26-remote-session)

**Prerequisites:** 005-multi-instance-account (all files).

## Prompt

> The Operator can approve a trade or hit a kill switch from their phone while away from home, without exposing the always-on machine to the public internet and without giving a stolen session the power to increase risk.
>
> Remote access is off by default and enabled explicitly. It works only through a private network or tunnel the Operator controls; the remote entry point never listens on a publicly reachable address, and the system refuses to enable remote access when it detects that it would. The machine offers one stable entry address that lists its Instances and pending requests and leads to each Instance dashboard and the Account view, so the Operator never needs a random port remotely; it exposes only the dashboard. Sign-in requires two independent factors over an encrypted connection, one of them device-bound (a passkey or hardware key). Sessions expire after 15 minutes of inactivity; repeated failed sign-ins lock remote access for a period and raise an Action-required alert, while local access is unaffected. Every remote session is recorded with start, end, device description, and network origin; every Operator Action performed remotely is marked; a sign-in from a device not seen before raises a warning. Only risk-reducing and approval actions are available remotely: approvals, rejections, kill switches, manual close, and tightening a stop. Loosening a limit, raising the autonomy threshold, changing an allocation, resuming from a drawdown halt, and changing remote-access settings are local-only; the Operator may narrow the remote set further but cannot widen it remotely. At phone-screen width, approval, kill switch, and position status are reachable without horizontal scrolling.
>
> Acceptance scenarios: when the Operator signs in from a new phone with both factors, access is granted and a warning names the new device; when the Operator tries to loosen the daily loss limit remotely, it is refused with an explanation of where it can be done; after the configured number of failed sign-ins, remote access locks and an alert is raised while the local dashboard still works; when configured to bind a public address, enabling remote access is refused.

## Scope boundary

No native mobile application and no approvals from inside notifications.
