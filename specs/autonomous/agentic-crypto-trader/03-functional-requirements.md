# 03 — Functional Requirements

Requirements are written as observable behaviour. "The system" means the product as a whole. Defaults marked *(default)* are Operator-configurable unless stated otherwise. Hard limits and their values are in `12-risk-policy-and-guardrails.md`; agent behaviour is in `11-agent-team-and-decision-protocol.md`.

## FR-1 Command line and Instance lifecycle

| ID | Requirement |
|---|---|
| FR-1.1 | The system provides one command-line program. Its primary action starts an Instance and takes two required parameters: a trading pair and a candle interval. |
| FR-1.2 | The start action accepts optional parameters: mode (backtest, paper, live; paper *(default)*), exchange (the first supported exchange *(default)*), capital allocation in the pair's quote asset, a named configuration profile, and, for backtests, a date range. |
| FR-1.3 | The system accepts the pair in one canonical form (base asset and quote asset) regardless of how each exchange writes its symbols, and rejects a pair that the selected exchange does not list for spot trading, naming close matches. |
| FR-1.4 | The system supports a fixed set of intervals from 5 minutes to 1 day and rejects any other value, listing the supported ones. *[Assumption A-4: intervals under 5 minutes are impractical given agent deliberation time and cost.]* |
| FR-1.5 | On start, the system selects a free local port at random, serves the Instance's dashboard there, and prints the dashboard address, Instance identifier, exchange, pair, interval, mode, allocation, and active limit values. An optional parameter pins a specific port. |
| FR-1.6 | An Instance is always in exactly one state: Starting, Running, Halted, Killed, Stopping, Stopped, or Failed. The dashboard and the command line both report the state and the reason for the latest transition. |
| FR-1.7 | In live mode, the system refuses to start a second Instance for the same exchange account, pair, and interval, and prints the address of the Instance already running. Live Instances on the same pair with different intervals are allowed; each has its own allocation, position, and orders (FR-6.18), and their combined allocation is limited by RP-2.9. Paper and backtest Instances are unrestricted. |
| FR-1.8 | The system tracks promotion criteria per exchange, pair, interval, and strategy profile: at least one completed backtest without a guardrail breach, and a breach-free paper period that scales with the interval. For intervals up to 1 hour: at least 30 days and 20 closed trades. For longer intervals: at least the longer of 30 days and 120 intervals, and 10 closed trades *(defaults)*. The dashboard shows progress toward each criterion. *[Assumption A-11: the scaling values are drafter-proposed.]* |
| FR-1.9 | The system refuses live mode when promotion criteria are unmet, lists what is missing, and proceeds only if the Operator passes an explicit acknowledgement. It records the override in the audit trail and shows a persistent "started without promotion" marker in the dashboard. The override is not available for the discretionary profile, which goes live only on its own paper evidence. |
| FR-1.10 | The program provides further actions: list Instances (identifier, pair, interval, mode, state, address), stop an Instance, trigger the Instance or Global Kill Switch, run the setup check, and show the Account Risk Budget and its usage. |
| FR-1.11 | A normal stop finishes or abandons the current cycle without placing new entries, leaves open positions and their protective stops in place, persists state, and reports what remains open on the exchange. |
| FR-1.12 | On start, an Instance that finds prior state for the same exchange, pair, interval, and mode resumes it after reconciliation (FR-6.14). An option starts fresh for backtest and paper modes only. |
| FR-1.13 | Each Instance runs independently: the failure of one Instance does not stop or corrupt another. |
| FR-1.14 | The Operator can export promotion status, accepted Lessons, strategy profiles, and settings from one machine and import them on another, so that evidence gathered in backtest and paper modes on a laptop counts when starting live mode on the always-on machine. Each import is recorded as an Operator Action. Live Instances for one exchange account run on one machine only. |

## FR-2 Credentials and setup

| ID | Requirement |
|---|---|
| FR-2.1 | The system reads exchange and AI model provider credentials only from a local secret store or environment designated for that purpose. It never accepts a credential as a command-line parameter and never writes one to logs, records, or the dashboard. |
| FR-2.2 | The system never includes credentials, account identifiers, or full account balances in any content sent to the AI model provider. |
| FR-2.3 | The setup check verifies each credential, reports the permissions the exchange reports for it, the spot balances visible, clock offset between the machine and the exchange, the adapter's declared capabilities, and notification channel health. |
| FR-2.4 | The system refuses live mode when the exchange reports that the credential permits withdrawals or any non-spot trading. Where an exchange cannot report permissions, the system requires an explicit Operator confirmation that withdrawals are disabled and records it. |
| FR-2.5 | The system warns, without blocking, when the credential is not restricted by network address on an exchange that supports that restriction. |
| FR-2.6 | Backtest and paper modes work without an exchange trading credential, using public market data. |

## FR-3 Exchange neutrality

| ID | Requirement |
|---|---|
| FR-3.1 | All interaction with an exchange goes through one adapter contract (INT-1). Agents, the Policy Engine, records, and the dashboard use only exchange-neutral concepts: canonical pair, candle, order book summary, order, fill, balance, fee, trading rule. |
| FR-3.2 | Each adapter declares its capabilities: supported order types, whether protective stop orders rest on the exchange, whether paired stop-and-target orders are supported, available intervals, real-time data availability, permission introspection, and a test environment. |
| FR-3.3 | Each adapter supplies the pair's trading rules: price increment, quantity increment, minimum and maximum order size, minimum order value, and fee schedule. The system conforms every order to these rules before submission. |
| FR-3.4 | Every record that involves an exchange stores which exchange and which account it refers to. |
| FR-3.5 | Risk budgets, kill switches, and the single-live-Instance rule are scoped per exchange account. The account view shows all exchange accounts together. |
| FR-3.6 | The system refuses live mode on an exchange whose adapter lacks a required capability, and names the missing capability. Required for live: market and limit orders, resting protective stop orders, order status and fill queries, balance queries, trading rules, and a way to tag or otherwise attribute orders to an Instance. |
| FR-3.7 | Where a capability is optional and absent (for example paired stop-and-target orders), the system achieves the same outcome through separate orders and its own supervision, and notes this in the Instance's startup summary. |
| FR-3.8 | The system normalizes exchange errors into a common set of categories: rejected by rule, insufficient balance, rate limited, temporarily unavailable, authentication failure, unknown outcome. Behaviour for each is in `08-edge-cases-and-error-handling.md`. |
| FR-3.9 | Adding an exchange requires no change to the agent definitions, the risk policy, the data model, or the dashboard. |

## FR-4 Decision cycle

| ID | Requirement |
|---|---|
| FR-4.1 | The system starts one decision cycle per Instance at each candle close for the Instance's interval, using only closed candles. |
| FR-4.2 | At cycle start the system builds a Market Snapshot containing: recent candles for the Instance's interval and at least one longer interval, computed technical indicators, current best bid and ask and spread, recent traded volume, the Instance's position and open orders, the Instance's capital and risk state, recent exchange announcements relevant to the pair's assets (and further news inputs when configured), accepted Lessons, and summaries of recent Decision Records. |
| FR-4.3 | The system computes all numeric indicators and risk figures deterministically and gives them to the agents as data. Agents do not compute prices, sizes, or indicator values themselves; where an agent states a number, the system validates it against computed values. |
| FR-4.4 | The agent team processes the snapshot following the decision protocol (AG-10 to AG-19) and yields exactly one outcome per cycle: no action, a Trade Proposal for an entry, or a Position Action (hold, adjust stop, partial exit, full exit). |
| FR-4.5 | A Trade Proposal always contains: side, entry method and reference price, entry price tolerance, quantity, protective stop price, at least one of a profit target or a time-based exit, maximum loss in quote currency, expected reward-to-risk ratio, a confidence statement, a plain-language rationale, and the evidence it relies on. A proposal missing any element is invalid and is discarded. |
| FR-4.6 | Every outcome passes the Policy Engine before any order is placed (FR-7). |
| FR-4.7 | The system records every cycle as a Decision Record (FR-8.1), including cycles that end in no action. |
| FR-4.8 | At most one cycle runs per Instance at a time. If a candle closes while a cycle is still running, the system skips the new cycle and records the skip. |
| FR-4.9 | Each cycle has a deadline of 25% of the interval length, capped at 10 minutes *(default)*. A cycle that exceeds it is abandoned without placing an entry. Risk-reducing actions already decided are still carried out. |
| FR-4.10 | Between cycles, the system monitors the Instance's orders and position continuously without involving agents: it records fills, detects a missing protective stop, and enforces time-based exits and halts. |
| FR-4.11 | The system triggers an out-of-schedule cycle limited to Position Actions when a configured event occurs while a position is open: price moves more than a configured percentage since the last cycle *(default 3%)*, or a high-severity news item arrives. Out-of-schedule cycles never open or add to a position. |
| FR-4.12 | When the Instance is Halted or Killed, cycles for new entries do not run. Position management cycles continue in Halted and do not run in Killed. |
| FR-4.13 | The Operator can request an immediate cycle from the dashboard. It follows the same protocol and limits. |

## FR-5 Autonomy and approval

| ID | Requirement |
|---|---|
| FR-5.1 | Each Instance has an autonomy threshold expressed as order value in quote currency. Entries at or below it execute automatically after passing the Policy Engine; entries above it require Operator approval. |
| FR-5.2 | The default threshold is zero in live mode (every entry needs approval) and unlimited in paper and backtest modes. The Operator changes it from the dashboard; the change is recorded with time and previous value. |
| FR-5.3 | Risk-reducing actions never require approval: tightening a stop, partial exits, full exits, cancelling an entry. |
| FR-5.4 | Loosening a protective stop (moving it further from the current price) is never automatic. *(default: not permitted at all; see RP-3.4)* |
| FR-5.5 | An Approval Request shows on one screen: pair, side, quantity, order value, reference price, stop, target, maximum loss in quote currency and as a percentage of Instance capital, reward-to-risk ratio, the rationale in at most three sentences, any Risk Manager concerns, expiry countdown, and a link to the full Decision Record. |
| FR-5.6 | The Operator can approve, approve with a reduced quantity, or reject with an optional note. The Operator cannot increase quantity or change prices on an Approval Request. |
| FR-5.7 | An Approval Request expires at the earlier of the next candle close or 30 minutes *(default)*. An expired request places no order. |
| FR-5.8 | On approval, the Policy Engine re-validates against current market price and current limits. If the current price is outside the proposal's entry tolerance or any limit now fails, the system cancels the proposal and tells the Operator the reason. |
| FR-5.9 | At most one Approval Request is pending per Instance. |
| FR-5.10 | Approval and rejection are possible from any Instance's account view, not only from the dashboard of the Instance that raised the request. |

## FR-6 Order execution and position management

| ID | Requirement |
|---|---|
| FR-6.1 | Only the Executor component places, amends, or cancels orders, and only from a proposal or action that carries a Policy Engine pass for the current cycle. |
| FR-6.2 | The system trades long-only on spot: it buys the base asset with the quote asset and later sells base for quote. It never borrows and never sells an asset the Instance does not hold. |
| FR-6.3 | An Instance manages only the position it opened and the orders it placed. It never sells, uses as capital, or cancels anything else in the account. The system attributes orders to Instances through an order tag or an equivalent adapter mechanism. |
| FR-6.4 | An Instance holds at most one position at a time in its pair. Version 1 does not add to an open position: a position has one entry, which may fill in parts, and is afterwards only reduced or closed. |
| FR-6.5 | Entry orders use a limit price by default, bounded by the proposal's entry tolerance. An entry not filled within a configured time *(default: by the next candle close)* is cancelled. A partially filled entry keeps the filled part and cancels the remainder. |
| FR-6.6 | Immediately after any entry fill, including a partial fill, the system places a protective stop on the exchange covering the full filled quantity. The system verifies the stop is resting and alerts if it is not within 60 seconds. |
| FR-6.7 | If the protective stop cannot be placed or confirmed after retries, the system sells the filled quantity at market, halts the Instance, and alerts the Operator. |
| FR-6.8 | The system keeps the protective stop quantity equal to the position quantity after every fill, partial exit, or adjustment. |
| FR-6.9 | Profit targets are placed as resting orders where the exchange allows them alongside the stop; otherwise the system monitors price and exits when the target is reached, without agent involvement. |
| FR-6.10 | The system applies a time-based exit when a proposal defines one, closing the position at the stated time if it is still open. |
| FR-6.11 | The system records every order, amendment, cancellation, and fill with exchange timestamps, the price, quantity, fee amount, and fee asset. |
| FR-6.12 | The system measures slippage for every fill as the difference between the proposal's reference price and the average fill price and stores it. |
| FR-6.13 | When an order request has an unknown outcome (for example a timeout), the system queries the exchange for the order's status before taking any further action and never blindly re-sends it. Every order request carries a unique client-generated identifier so a repeat is detectable. |
| FR-6.14 | On start and at a regular interval *(default every minute)*, the system reconciles its view of the Instance's position, balances, and orders against the exchange. It corrects its records for differences it can explain and halts the Instance with an alert for differences it cannot. |
| FR-6.15 | The Operator can, from the dashboard: close the position at market, cancel a pending entry, and tighten the stop. Each action passes the Policy Engine and is recorded as Operator-initiated. |
| FR-6.16 | When trading fees are charged in an asset other than the pair's quote asset, the system converts them to quote currency at the fill-time price for reporting. |
| FR-6.17 | When a position's remaining quantity falls below the exchange's minimum order size ("dust"), the system records it as residual, excludes it from position logic, and reports it in the dashboard. |
| FR-6.18 | When several live Instances trade the same pair, each tracks its own position from its own attributed fills, keeps its own protective stop for its own quantity, and never sells more than its own position. At every reconciliation the system checks that the account's balance of the base asset covers the sum of all Instance positions in that asset, and halts the affected Instances when it does not. The Account view shows the combined position per pair and flags Instances on the same pair that hold opposing views. |

## FR-7 Risk enforcement

| ID | Requirement |
|---|---|
| FR-7.1 | A deterministic Policy Engine, which contains no AI model, evaluates every proposed order and Position Action against every applicable rule in `12-risk-policy-and-guardrails.md`. A single failing rule rejects the action. |
| FR-7.2 | The Operator sets an Account Risk Budget per exchange account: the maximum total capital allocated across live Instances. The system rejects Instance starts and allocation increases that exceed it. |
| FR-7.3 | Every Policy Engine evaluation is recorded with each rule's input values and pass or fail result. |
| FR-7.4 | Agents can read the limits and the current risk state. No agent action, output, or message can modify a limit, the autonomy threshold, or the Instance's mode or state. |
| FR-7.5 | Limit changes are made only by the Operator, take effect from the next cycle, and are recorded with previous and new values. Changes that loosen a limit require a confirmation step that restates the consequence in quote currency. |
| FR-7.6 | Automatic halts follow RP-5. A halted Instance shows the tripped rule, the measured value, the limit, and the condition for resuming. |
| FR-7.7 | The Instance Kill Switch and the Global Kill Switch are available from every dashboard and from the command line. Each asks the Operator to choose between keeping positions with their stops and selling all Instance positions at market, then acts as defined in RP-6. |
| FR-7.8 | The Global Kill Switch reaches every Instance on the machine for the selected exchange account, or for all accounts, including Instances whose dashboards are not open. |
| FR-7.9 | A Killed Instance places no orders except those needed to carry out the kill, and resumes only through an explicit Operator action that restates current positions and limits. |
| FR-7.10 | Account-level risk state (total allocation, combined result today, combined drawdown) is shared across Instances and remains correct when Instances start, stop, or fail. |

## FR-8 Records, analytics, and costs

| ID | Requirement |
|---|---|
| FR-8.1 | For every cycle the system stores a Decision Record: the Market Snapshot or a reference to it, each agent's input summary, full output, and stated reasoning, any disagreement between agents, the proposal, the Risk Manager's verdict, the Policy Engine evaluation, the approval outcome, the resulting orders and fills, and the AI model usage and cost of the cycle. |
| FR-8.2 | Decision Records and all trading records are append-only. The system never edits or deletes them through normal operation; corrections are added as new entries that reference the original. |
| FR-8.3 | Every order links to exactly one Decision Record or one Operator action, and every Decision Record links to the orders it produced. |
| FR-8.4 | The system records which version of each agent's instructions, which model, and which configuration values were in force for each cycle. |
| FR-8.5 | The system computes per Instance and per account: realized and unrealized result, result net of trading fees, result net of trading fees and AI model spend, return on allocated capital, maximum drawdown, number of trades, win rate, average gain and average loss, reward-to-risk achieved versus planned, average holding time, slippage, and time in the market. |
| FR-8.6 | The system computes a benchmark for every Instance: the result of buying the pair with the full allocation at Instance start and holding. Every performance view shows the Instance result beside the benchmark. |
| FR-8.7 | The system attributes results to exit type (stop, target, agent exit, time exit, Operator, halt) and reports each group separately. |
| FR-8.8 | The system records AI model usage per agent per cycle and converts it to cost using Operator-maintained price settings. It reports AI spend per cycle, per trade, per day, per Instance, and per account. |
| FR-8.9 | The system reports total cost of operation: trading fees plus AI model spend, and shows it as a percentage of allocated capital and of gross result. |
| FR-8.10 | Analytics are separated by mode. Backtest, paper, and live results are never combined in one figure. |
| FR-8.11 | The Operator can export trades, fills, Decision Records, and cost records for a date range in a common tabular format and a common structured text format. Each fill and fee row also carries its value in the reporting currency (FR-8.13). |
| FR-8.12 | The Operator can search and filter Decision Records by date, outcome, agent, exit type, and free text in rationale. |
| FR-8.13 | The Operator configures a reporting currency (for this Operator, the Brazilian real). For every fill and fee the system records the value in the reporting currency using two reference rates at the time of the fill (INT-8): the exchange's own market rate between the quote asset and the reporting currency where one exists, and an official daily reference rate. It stores both rates, both values, and their sources. The system performs no tax calculation. |

## FR-9 Dashboard

| ID | Requirement |
|---|---|
| FR-9.1 | Each Instance's dashboard has an **Instance view** and an **Account view**. The Account view shows the same content in every Instance's dashboard. |
| FR-9.2 | A persistent header shows exchange, pair, interval, mode, Instance state, and the kill switches. Live mode is visually unmistakable and labelled in text; paper and backtest are labelled as simulated. |
| FR-9.3 | The Instance view shows a price chart with candles, the position's entry, stop, and target, and markers for past entries and exits. Selecting a marker opens its Decision Record. |
| FR-9.4 | The Instance view shows the current position (quantity, average entry, current value, unrealized result, distance to stop and target), open orders, and Instance capital. |
| FR-9.5 | The Instance view shows a live activity feed of the current cycle: which agent is working, each agent's output as it completes, the proposal, the verdicts, and the outcome. |
| FR-9.6 | The Instance view shows a risk panel: each limit, its current measured value, and how close it is to tripping. |
| FR-9.7 | The Instance view shows pending Approval Requests at the top of the page with approve, reduce, and reject controls. |
| FR-9.8 | A Decision Record page presents a cycle as a readable narrative in order: snapshot summary, each agent's report, the proposal, objections, Policy Engine results rule by rule, approval, orders and fills, the eventual result of the trade, and its Trade Review. |
| FR-9.9 | A performance page shows the analytics of FR-8.5 to FR-8.9 with an equity curve against the benchmark and a drawdown curve, filterable by date range. |
| FR-9.10 | A costs page shows trading fees and AI spend over time, per agent, and against the spend caps. |
| FR-9.11 | A settings page shows every limit and setting with its current value, default, and plain-language explanation, and allows the changes permitted by FR-7.5. |
| FR-9.12 | Every trading term and every limit in the dashboard has inline help in plain language. |
| FR-9.13 | A lessons page lists pending, accepted, and rejected Lessons and proposed parameter changes with accept, edit, and reject controls (FR-13). |
| FR-9.14 | The Account view lists every Instance with pair, interval, mode, state, position, result today, overall result, costs, and a link to its dashboard; shows Account Risk Budget usage; lists pending Approval Requests across Instances; and shows a "since your last visit" summary. |
| FR-9.15 | The dashboard updates without manual refresh and shows the time of the last received market data and a clear indicator when data is stale or the Instance is disconnected. |
| FR-9.16 | Every destructive or money-affecting control (kill switch, manual close, loosening a limit, raising the autonomy threshold, resuming from a drawdown halt) requires a confirmation that restates the effect. |
| FR-9.17 | The dashboard is reachable only from the local machine by default. Secured remote access is a version 1 capability that the Operator enables explicitly (FR-9.20 to FR-9.23). |
| FR-9.18 | The dashboard is usable at phone-screen width, with approval, kill switch, and position status reachable without horizontal scrolling. |
| FR-9.19 | The dashboard of a stopped backtest or paper Instance can be reopened in read-only form from the command line. |
| FR-9.20 | Remote access works only through a private network or tunnel that the Operator controls. The remote entry point never listens on a publicly reachable address, and the system refuses to enable remote access when it detects that it would. When remote access is enabled, the machine offers one stable entry address that lists its Instances and leads to each Instance's dashboard and to the Account view, so that the Operator never needs an Instance's random port number remotely. |
| FR-9.21 | Remote access requires Operator sign-in with two independent factors over an encrypted connection; one factor is a device-bound credential (a passkey or a hardware key). Sessions expire after 15 minutes of inactivity *(default)*. Repeated failed sign-ins lock remote access for a period and raise an action-required alert. |
| FR-9.22 | The system records every remote session (start, end, device description, network origin) and marks every Operator Action performed remotely. A sign-in from a device not seen before raises a warning alert. |
| FR-9.23 | Only risk-reducing and approval actions are available remotely: approvals, rejections, kill switches, manual close, and tightening a stop. Actions that can increase risk are local-only: loosening a limit, raising the autonomy threshold, changing an allocation, resuming from a drawdown halt, and changing remote access settings. The Operator may narrow the remote set further but cannot widen it remotely. |
| FR-9.24 | The dashboard offers a read-only question-and-answer panel on every Decision Record, trade, halt, and performance figure. An Explainer answers in plain language using only stored records and links to the records it used. |
| FR-9.25 | Questions and answers never enter the Agent Team's context, never change a setting, and cannot trigger a cycle or an order. When the Operator asks the Explainer to do something, it states where in the dashboard that action is performed. |
| FR-9.26 | The system tracks the Explainer's AI spend as its own cost category and counts it toward the spend caps. Unavailability of the Explainer has no effect on trading. |

## FR-10 Alerts and notifications

| ID | Requirement |
|---|---|
| FR-10.1 | The system raises alerts at three severities: **Action required** (approval pending, unreconciled state, unprotected position, kill failed to confirm), **Warning** (halt, limit above 80% used, data stale, exchange degraded, spend cap near), **Info** (entry, exit, Lesson pending, backtest finished, daily summary). |
| FR-10.2 | Every alert appears in the dashboard alert centre with time, Instance, severity, description, and a link to the relevant record. Action-required alerts stay visible until resolved or acknowledged. |
| FR-10.3 | The system sends alerts to one Operator-configured outbound notification channel. The Operator chooses the minimum severity sent *(default: Warning)*. |
| FR-10.4 | The Operator can send a test notification. The system reports notification delivery failures in the dashboard and never blocks trading logic on notification delivery. |
| FR-10.5 | Outbound notifications contain no credentials and no full balances. Approval notifications contain the proposal summary and a link to the dashboard; approval itself happens only in the dashboard. |
| FR-10.6 | The system sends a daily summary per account: result, trades, halts, costs, pending items. |
| FR-10.7 | The system suppresses duplicate alerts for the same ongoing condition and sends a recovery notice when the condition clears. |
| FR-10.8 | A machine running live Instances sends a regular heartbeat to an external monitor (INT-7). When heartbeats stop for longer than a tolerance *(default 5 minutes)*, the external monitor notifies the Operator independently of the machine. The dashboard shows heartbeat status. |

## FR-11 Backtesting

| ID | Requirement |
|---|---|
| FR-11.1 | In backtest mode the system replays historical candles for the pair and interval over the requested date range and runs the same decision cycle, agent protocol, and Policy Engine as live mode. |
| FR-11.2 | The system gives agents only information available at each simulated moment: candles closed before that moment and news items published before it. |
| FR-11.3 | Before starting, the system estimates the number of cycles and the AI model spend, shows both, and waits for confirmation when the estimate exceeds a configured amount. A backtest spend cap stops the run when reached. |
| FR-11.4 | The system simulates order fills with a configurable model: fees from the exchange's fee schedule, slippage as a configurable fraction of price, limit orders filling only when price trades through the limit, and stops filling at the stop price or worse when a candle gaps through it. |
| FR-11.5 | A backtest can run in a reduced-cost mode that invokes the agent team only on candles matching a deterministic pre-filter. The report states that this mode was used. |
| FR-11.6 | The system produces a Backtest Report with the analytics of FR-8.5 to FR-8.9, the benchmark, the full trade list with Decision Records, and the settings used. |
| FR-11.7 | Every Backtest Report shows reliability warnings in a fixed, prominent position: the AI models may have been trained on data covering the tested period and may therefore appear better informed than they would be live; simulated fills are approximations; historical news coverage may be incomplete; and results on a small number of trades are not statistically meaningful. The report states the number of trades and flags fewer than 30 as insufficient. |
| FR-11.8 | The system supports comparing two backtests of the same pair, interval, and date range side by side. |
| FR-11.9 | Backtests run at simulated speed, do not contact the exchange for trading, and can be paused, resumed, and stopped. |
| FR-11.10 | The product treats a backtest as a functional check of a configuration, not as evidence of profitability. The backtest promotion criterion requires only that a backtest completed without a guardrail breach; evidence of performance comes from the paper period. |

## FR-12 Paper trading

| ID | Requirement |
|---|---|
| FR-12.1 | In paper mode the system uses live market data and a simulated account with the chosen allocation. No order reaches the exchange's real trading system. |
| FR-12.2 | Paper fills use the fill model of FR-11.4 applied to live prices and order book data. |
| FR-12.3 | Where the exchange offers a test environment, the Operator can choose to route paper orders there instead of the internal simulator. The dashboard states which is in use. |
| FR-12.4 | Paper mode applies every limit, halt, approval rule, and record exactly as live mode does. |
| FR-12.5 | Paper results count toward promotion criteria only for the same exchange, pair, and interval, and only for uninterrupted operation; the system reports gaps in the paper period. |

## FR-13 Learning and memory

| ID | Requirement |
|---|---|
| FR-13.1 | After every closed trade, the Reviewer produces a Trade Review linked to the trade's Decision Records. |
| FR-13.2 | At a configured cadence *(default weekly, or every 10 closed trades)*, the Reviewer produces a Period Review containing proposed Lessons and, optionally, proposed changes to strategy parameters. |
| FR-13.3 | A Lesson is a short statement with scope (this Instance, this pair, or all Instances), supporting trades, and a status: pending, accepted, rejected, or retired. |
| FR-13.4 | Only accepted Lessons are included in agents' context. The system caps the number of active Lessons per scope and asks the Operator to retire older ones when the cap is reached. |
| FR-13.5 | Proposed parameter changes take effect only after Operator acceptance, apply from the next cycle, and can never alter a hard limit. |
| FR-13.6 | The system reports performance before and after each accepted Lesson or parameter change so the Operator can judge its effect. |
| FR-13.7 | Operator rejection notes on Approval Requests are available to the Reviewer as input. |
| FR-13.8 | Lessons learned in backtest mode are kept separate and are not applied to paper or live Instances unless the Operator promotes them. |

## FR-14 Configuration

| ID | Requirement |
|---|---|
| FR-14.1 | Settings resolve in a fixed order: built-in defaults, account-level configuration, named profile, command-line parameters. The startup summary shows the resolved values and where each came from. |
| FR-14.2 | The Operator can assign a different AI model tier to each agent role, so that cheaper models serve routine roles. |
| FR-14.3 | The system validates configuration at start and refuses to start on an invalid or internally inconsistent value, naming the setting. |
| FR-14.4 | Hard limits have Operator-configurable values within built-in bounds (RP-9). Values outside the bounds are rejected. |
| FR-14.5 | The strategy style given to the Strategist is a configurable profile. Version 1 ships four profiles: trend following *(default)*, mean reversion, breakout, and discretionary (the Strategist chooses a style each cycle and states which one it chose). The Operator selects one profile per Instance, and analytics report results per profile. |
