# 06 — Non-Functional Requirements

## NFR-1 Performance

| ID | Requirement |
|---|---|
| NFR-1.1 | From command entry to a reachable dashboard takes at most 30 seconds on a normal connection, excluding first-time history download. |
| NFR-1.2 | A decision cycle completes within its deadline (FR-4.9) in at least 95% of cycles. |
| NFR-1.3 | The system places the protective stop within 5 seconds of receiving an entry fill under normal exchange conditions. |
| NFR-1.4 | A kill switch action sends its first cancellation or exit request within 2 seconds of confirmation. |
| NFR-1.5 | Dashboard data is no more than 2 seconds behind the system's own state. |
| NFR-1.6 | Policy Engine evaluation of one action takes under 100 milliseconds. |
| NFR-1.7 | A backtest replays cycles as fast as AI model responses allow and shows progress at least every 10 seconds. |

## NFR-2 Scalability and capacity

| ID | Requirement |
|---|---|
| NFR-2.1 | One machine runs at least 10 concurrent Instances without one Instance delaying another's cycle beyond its deadline. |
| NFR-2.2 | Shared account-level state stays consistent with 10 Instances updating it concurrently. |
| NFR-2.3 | Dashboards remain responsive with two years of records for an Instance. |
| NFR-2.4 | The total request rate across all Instances on one exchange account stays within that exchange's limits; Instances coordinate so that their combined usage does not exceed them. |

## NFR-3 Security

| ID | Requirement |
|---|---|
| NFR-3.1 | Credentials are held only in the local secret store and in process memory. They are absent from logs, records, exports, dashboards, notifications, error messages, and AI model requests. |
| NFR-3.2 | The dashboard listens only on the local machine by default. When remote access is enabled it requires two-factor Operator sign-in, an encrypted connection, session expiry, and lockout after repeated failures (FR-9.21). The remote entry point exposes only the dashboard; no other interface of the product is reachable remotely. |
| NFR-3.3 | Dashboard actions that change state are protected against being triggered by other web pages open on the Operator's machine. |
| NFR-3.4 | The component that holds exchange credentials and places orders is separated from the agents. Agents have no means to reach the exchange, the secret store, the file system, or the network directly. |
| NFR-3.5 | Agents interact with the rest of the system only through structured outputs that the system validates. Free text from an agent is never executed or interpreted as a command. |
| NFR-3.6 | The Executor accepts only actions carrying a valid Policy Engine pass bound to the specific action and cycle. |
| NFR-3.7 | External text (news, social content, exchange announcements) is marked as untrusted data in agent context. The design assumes such text may contain instructions aimed at the agents; no instruction in external text can cause an action that the Policy Engine would not permit anyway, and the worst case of a manipulated agent is a trade inside all hard limits. |
| NFR-3.8 | The product has no code path that requests a withdrawal, transfer, or change to account settings on an exchange. |
| NFR-3.9 | Stored records are protected by the machine's own access controls; the product creates its data with access limited to the Operator's user account. |
| NFR-3.10 | Dependencies that receive data from the product (AI provider, notification channel, news sources) are listed in the dashboard with what is sent to each. |

## NFR-4 Reliability and availability

| ID | Requirement |
|---|---|
| NFR-4.1 | Safety does not depend on the product being up: every open position has a protective stop resting on the exchange (RP-3.1), so a crash, power loss, or network loss leaves the position protected. |
| NFR-4.2 | State is persisted before and after every order request so that an Instance can restart at any point and reconstruct what it did. |
| NFR-4.3 | After an unexpected stop, an Instance reaches Running or Halted with a recovery summary within 60 seconds of restart. |
| NFR-4.4 | No single Instance failure affects another Instance or the shared account state. |
| NFR-4.5 | Loss of the AI model provider, news sources, or the notification channel never causes a new entry and never prevents an exit. |
| NFR-4.6 | The system detects that an Instance has stopped unexpectedly: other running Instances and the account view report it. An external heartbeat monitor (INT-7) notifies the Operator within 5 minutes *(default)* when the whole machine stops reporting. |
| NFR-4.7 | Every order operation is safe to resume after interruption without creating a duplicate order. |

## NFR-5 Data integrity and auditability

| ID | Requirement |
|---|---|
| NFR-5.1 | Trading records and Decision Records are append-only and tamper-evident: an alteration after the fact is detectable. |
| NFR-5.2 | Every number shown in analytics is reproducible from stored orders, fills, and usage records. |
| NFR-5.3 | Monetary calculations use exact decimal arithmetic and the exchange's increments; no rounding ever increases an order beyond a limit. |
| NFR-5.4 | All timestamps are stored in a single universal time reference and displayed in the Operator's local time zone with the zone shown. |
| NFR-5.5 | Reconciliation with the exchange (FR-6.14) is the source of truth for positions and fills; the system's own records are corrected by appended entries. |
| NFR-5.6 | The stored agent output is the authoritative record of a decision. The system does not promise that re-running an agent on the same snapshot yields the same output. |

## NFR-6 Privacy

| ID | Requirement |
|---|---|
| NFR-6.1 | All data stays on the Operator's machine except what is listed under NFR-3.10. |
| NFR-6.2 | The product sends no usage or diagnostic data to anyone by default. |
| NFR-6.3 | Position sizes sent to the AI model provider are expressed as needed for reasoning (quantities and percentages of Instance capital), never as total account wealth. |

## NFR-7 Observability

| ID | Requirement |
|---|---|
| NFR-7.1 | Each Instance writes a structured operational log with severity levels, separate from the audit trail. |
| NFR-7.2 | A health panel shows per Instance: exchange connectivity, data freshness, last reconciliation result, AI provider status, notification status, clock offset, and request-limit usage. |
| NFR-7.3 | The system records cycle timing broken down by agent, so slow roles are identifiable. |
| NFR-7.4 | Every error shown to the Operator includes what happened, what the system did about it, and what the Operator should do, if anything. |

## NFR-8 Usability and accessibility

| ID | Requirement |
|---|---|
| NFR-8.1 | The dashboard meets widely recognized web accessibility guidelines at the intermediate conformance level: keyboard operability, sufficient contrast, text alternatives, and visible focus. |
| NFR-8.2 | Gain, loss, severity, and state are conveyed by text or symbol in addition to colour. |
| NFR-8.3 | The dashboard offers light and dark presentation. |
| NFR-8.4 | Command-line output is readable without colour and offers a machine-readable output option for listing and status actions. |
| NFR-8.5 | An Operator with no trading background can explain, after reading a Decision Record page, why the trade was taken and what the maximum loss was. |

## NFR-9 Internationalization

| ID | Requirement |
|---|---|
| NFR-9.1 | Version 1 ships in English. All interface text is separable from logic so that further languages are added without behavioural change. |
| NFR-9.2 | Numbers, dates, and times follow the Operator's locale settings. |
| NFR-9.3 | Amounts always show their asset. A reporting currency for converted totals is configurable. |

## NFR-10 Maintainability and extensibility

| ID | Requirement |
|---|---|
| NFR-10.1 | A new exchange is added by supplying an adapter that passes the conformance checklist (INT-1.4), with no change elsewhere. |
| NFR-10.2 | A new agent role, or a change to a role's instructions, is a versioned change that does not alter the Policy Engine or the Executor. |
| NFR-10.3 | A new AI model provider is added behind the same agent definitions. |
| NFR-10.4 | The Policy Engine is covered by an exhaustive automated test suite in which every rule has passing and failing cases; no release changes a rule without a corresponding test change. |
| NFR-10.5 | Records written by one version remain readable by later versions. |

## NFR-11 Compliance

| ID | Requirement |
|---|---|
| NFR-11.1 | The product respects each exchange's terms for automated access and its request limits. |
| NFR-11.2 | The product is a personal tool for the Operator's own account. It offers no features for managing third-party funds or distributing signals. |
| NFR-11.3 | The Operator is responsible for tax and regulatory obligations in their jurisdiction. The export of FR-8.11 provides raw data with values in the reporting currency (FR-8.13); no tax calculation is included in version 1. |
| NFR-11.4 | The first-run flow and the live-mode start both display the risk disclaimer of the overview and require acknowledgement once. |

## NFR-12 Cost efficiency

| ID | Requirement |
|---|---|
| NFR-12.1 | AI spend per cycle is bounded and predictable: the system limits snapshot size and the number of agent exchanges per cycle. |
| NFR-12.2 | Cycles in which a deterministic pre-check finds nothing has materially changed since the previous cycle, and no position is open, may run a reduced agent set. The Decision Record states when this happens. |
| NFR-12.3 | The startup summary states the expected AI spend per day for the chosen interval and configuration. |
