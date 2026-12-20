# Agentic Crypto Trader — Wave Breakdown

## Summary

A personal, self-hosted trading tool: one Rust command-line program starts Instances, each trading one spot pair at one candle interval on Binance. In each Instance, an AI agent team (analysts, Strategist, a Risk Manager with veto power) proposes trades at every candle close. A deterministic Policy Engine and Executor enforce hard limits the agents cannot change. Each Instance serves its own local dashboard with a full, tamper-evident audit trail. The product follows a staged path from backtest to paper to live, with stops resting on the exchange, kill switches, and a shared account risk budget.

## Source documents

| Document | Waves | Covers |
|---|---|---|
| [agentic-crypto-trader/](../agentic-crypto-trader/00-overview.md) (13-file macro-spec, Draft 1) | 001–008 | Full version-1 product: CLI, agent team, risk policy, execution, dashboard, backtest/paper/live, remote access, learning, exports |

## Wave sequence

### 001 — MVP

Ships a working paper trader. The Operator starts the program with a pair and an interval and gets a dashboard. Live Binance market data feeds the agent team at every candle close. The Policy Engine checks every outcome, and simulated orders open and close positions, each protected by a stop. Every cycle is written to a tamper-evident Decision Record the Operator can read. This is the smallest product that delivers the core promise: agents reason in the open inside hard limits. No real money is at risk, which is why live trading, backtesting, and operator controls wait for later waves.

1. [001 — CLI walking skeleton](001-mvp/001-cli-walking-skeleton.md): single binary, start/list/stop, Instance states, configuration resolution, placeholder dashboard.
2. [002 — Exchange-neutral market data from Binance](001-mvp/002-exchange-market-data.md): adapter contract (reference and market-data parts), pair and interval validation, indicators, staleness, and clock offset.
3. [003 — Append-only audit trail](001-mvp/003-audit-trail.md): tamper-evident record store, a Decision Record per cycle, a verify command, and the operational log.
4. [004 — Agent team decision cycle](001-mvp/004-agent-decision-cycle.md): analysts, Strategist, Risk Manager, system-computed sizing, cycle bounds, and untrusted news.
5. [005 — Deterministic Policy Engine and Instance halts](001-mvp/005-policy-engine.md): every hard limit evaluated rule by rule, plus daily-loss and drawdown halts.
6. [006 — Paper execution and position management](001-mvp/006-paper-execution.md): fill simulator, protective stops, targets, the Position Monitor, and event cycles.
7. [007 — Instance dashboard and Decision Record pages](001-mvp/007-instance-dashboard.md): chart, position, activity feed, risk panel, narrative Decision Records.

### 002 — Operator control

Gives the Operator the controls needed before evidence-gathering or real money: approving larger trades, stopping things, tuning limits safely, capping AI spend, getting alerts, and surviving restarts. It comes right after the MVP because every later wave assumes the Operator can intervene and the product can recover.

1. [001 — Approval gate and autonomy threshold](002-operator-control/001-approval-gate.md): threshold, Approval Requests, reduce/reject, expiry, re-validation.
2. [002 — Instance kill switch, resume, and manual position control](002-operator-control/002-kill-switch-and-manual-control.md): keep/flatten kill, halt banners, resume rules, manual close/tighten.
3. [003 — Settings, limits, and strategy profiles](002-operator-control/003-settings-and-profiles.md): settings page, bounded limits, four strategy profiles, model tier per role.
4. [004 — AI spend tracking and caps](002-operator-control/004-ai-spend-controls.md): cost per cycle, daily and 30-day caps, reduced cycles, costs page.
5. [005 — Alerts, notifications, and health panel](002-operator-control/005-alerts-and-health.md): severities, alert centre, one outbound channel, daily summary, health panel.
6. [006 — Restart and recovery](002-operator-control/006-restart-and-recovery.md): resume after crash or sleep, recovery summary, no duplicate orders.

### 003 — Evidence

Answers "is it any good?": analytics net of every cost against buy-and-hold, backtests with honest reliability warnings, and promotion tracking that measures the paper period. It must come before live trading because the live start gate depends on promotion evidence.

1. [001 — Performance analytics and benchmark](003-evidence/001-performance-analytics.md): net results, buy-and-hold benchmark, exit-type attribution, performance page.
2. [002 — Backtest replay](003-evidence/002-backtest-replay.md): historical replay through the same cycle, spend estimate and cap, pause/resume.
3. [003 — Backtest report and comparison](003-evidence/003-backtest-report.md): report with fixed reliability warnings and side-by-side comparison.
4. [004 — Promotion criteria tracking](003-evidence/004-promotion-tracking.md): per pair, interval, and profile eligibility from backtest and paper evidence.

### 004 — Live trading

Real orders on Binance, but only with a safe credential, an enforced Account Risk Budget, stops resting on the exchange, continuous reconciliation, and a start gate that requires promotion evidence and starts with every entry approved. One live Instance per account is fully supported by the end of this wave.

1. [001 — Exchange credentials and setup check](004-live-trading/001-credentials-and-setup-check.md): secret handling, permission check, withdrawal refusal.
2. [002 — Binance trading adapter and conformance suite](004-live-trading/002-binance-trading-adapter.md): trading contract, rate limits, unknown outcomes, Coinbase contract review.
3. [003 — Account coordinator and Account Risk Budget](004-live-trading/003-account-coordinator.md): atomic budget reservation, single live Instance per pair and interval.
4. [004 — Live execution with exchange-resting protection](004-live-trading/004-live-execution-and-protection.md): real orders, a stop within the window or flatten and halt.
5. [005 — Reconciliation with the exchange](004-live-trading/005-reconciliation.md): periodic checks, explained corrections, halting on the unexplained.
6. [006 — Live start gate and staged rollout](004-live-trading/006-live-start-gate.md): promotion gate and override, disclaimer, zero first threshold, set-aside gains.

### 005 — Multi-instance account

Scales from one live Instance to several: one Account view in every dashboard, a Global Kill Switch, combined account loss halts, and safe coexistence of several Instances on the same pair. This comes after single-Instance live trading because it builds on the account coordinator.

1. [001 — Account view across Instances](005-multi-instance-account/001-account-view.md): every Instance in one view, cross-Instance approvals, vanished-Instance detection.
2. [002 — Global Kill Switch and account loss halts](005-multi-instance-account/002-global-kill-and-account-halts.md): account-wide kill, 5% daily and 10% drawdown account halts.
3. [003 — Several live Instances on one pair](005-multi-instance-account/003-same-pair-instances.md): per-Instance attribution, pair exposure cap, shortfall handling.

### 006 — Remote and always-on

Lets live trading run unattended on an always-on machine: secured phone access for approvals and kill switches, an external heartbeat when the machine goes silent, and moving evidence from laptop to server. It lands after multi-instance support because the remote entry page lists the machine's Instances and pending approvals.

1. [001 — Secured remote dashboard access](006-remote-and-always-on/001-remote-access-gateway.md): private network only, two-factor sign-in, local-only risky actions.
2. [002 — External heartbeat monitor](006-remote-and-always-on/002-heartbeat-monitor.md): alive signal and an independent alert when it stops.
3. [003 — Moving evidence from laptop to always-on machine](006-remote-and-always-on/003-machine-migration.md): export and import of promotion status, profiles, and settings.

### 007 — Learning and insight

Helps the product and the Operator improve over time, always through Operator decisions: Trade Reviews and Lessons, parameter proposals with before/after impact, a read-only Explainer, and per-role agent evaluation. It comes after the operational waves because it needs a body of closed trades to be worth anything.

1. [001 — Trade reviews and Lessons](007-learning-and-insight/001-trade-reviews-and-lessons.md): the Reviewer role, Lesson lifecycle and scope, contradictions.
2. [002 — Parameter change proposals and before/after impact](007-learning-and-insight/002-parameter-change-proposals.md): bounded proposals and an impact report.
3. [003 — Explainer question-and-answer](007-learning-and-insight/003-explainer.md): plain-language answers from stored records only.
4. [004 — Agent evaluation and hypothetical outcomes](007-learning-and-insight/004-agent-evaluation.md): role accuracy, and whether vetoes and rejections helped.

### 008 — Records and polish

Adds reporting and finish: exports with Brazilian-real values for the accountant, Decision Record search, and accessibility, inline help, and locale readiness. These are valuable but deferrable, and nothing earlier depends on them.

1. [001 — Exports with reporting-currency values](008-records-and-polish/001-exports-and-reporting-currency.md): two reference rates per fill, tabular and structured exports.
2. [002 — Decision Record search](008-records-and-polish/002-decision-record-search.md): filter by date, outcome, agent, exit type, and free text.
3. [003 — Accessibility, inline help, and localization readiness](008-records-and-polish/003-accessibility-and-help.md): accessibility, glossary help, light/dark themes, locale formats.

## How to use this folder

Work through the waves in order, and through the files in order within a wave. Each wave folder is one autonomous package (`specs/autonomous/breakdown/<package>/NNN-slug.md`). Open a file, copy the block under **Prompt**, and paste it after `/speckit.specify`. Each wave can ship on its own, so finish one before starting the next.

Numbering restarts at `001` in each wave. autonomous uses `NNN` as the feature id and branch prefix, so run one package at a time and expect ids like `001` to repeat across packages.

## Coverage map

### agentic-crypto-trader/00-overview.md

| Source section | Covered by |
|---|---|
| § 1. Vision | Not sliced: context, carried in every prompt |
| § 2. Problem statement | Not sliced: context |
| § 3. Target user | Not sliced: context (single Operator, see 01) |
| § 4. Product shape | 001-mvp/001-cli-walking-skeleton.md |
| § 5. Scope | Not sliced: parent of 5.1 and 5.2 |
| § 5.1 In scope (version 1) | Realized across waves 001–008 |
| § 5.2 Out of scope (version 1) | Not sliced: excluded on purpose; stated in scope boundaries |
| § 6. Success metrics | 003-evidence/001-performance-analytics.md (SM-1 to SM-8 enforced by 001-mvp/005, 004-live-trading/004, 002-operator-control/004, 004-live-trading/006) |
| § 7. Hard constraints | 001-mvp/002-exchange-market-data.md, 004-live-trading/001-credentials-and-setup-check.md, 004-live-trading/003-account-coordinator.md, 006-remote-and-always-on/003-machine-migration.md |
| § 8. Existing system context | 004-live-trading/005-reconciliation.md (coexists with manual trading) |
| § 9. Disclaimer | 004-live-trading/006-live-start-gate.md |
| § 10. Document map | Not sliced: navigation |

### agentic-crypto-trader/01-personas-and-jobs.md

| Source section | Covered by |
|---|---|
| § 1. Primary persona: the Operator | 008-records-and-polish/003-accessibility-and-help.md (new-to-trading help); context for all prompts |
| § 2. Secondary personas | Not sliced: none in version 1 |
| § 3. Edge users | 006-remote-and-always-on/001-remote-access-gateway.md (phone), 005-multi-instance-account/001-account-view.md (many Instances, since last visit), 008-records-and-polish/003-accessibility-and-help.md (colour) |
| § 4. Jobs-to-be-done | 001-mvp (JTBD-1, 2, 4, 5), 002-operator-control (JTBD-3, 6, 8), 003-evidence (JTBD-5, 7), 007-learning-and-insight (JTBD-9), 004-live-trading/002-binance-trading-adapter.md (JTBD-10) |
| § 5. Key scenarios | Not sliced: illustrated by the journeys in 02 |

### agentic-crypto-trader/02-user-journeys.md

| Source section | Covered by |
|---|---|
| § J-1 One-time setup | 004-live-trading/001-credentials-and-setup-check.md |
| § J-2 Start an Instance | 001-mvp/001-cli-walking-skeleton.md, 004-live-trading/006-live-start-gate.md |
| § J-3 A decision cycle that executes automatically | 001-mvp/004-agent-decision-cycle.md |
| § J-4 A trade that needs approval | 002-operator-control/001-approval-gate.md |
| § J-5 Managing and closing a position | 001-mvp/006-paper-execution.md |
| § J-6 Backtest | 003-evidence/002-backtest-replay.md, 003-evidence/003-backtest-report.md |
| § J-7 Paper trading and promotion to live | 003-evidence/004-promotion-tracking.md, 004-live-trading/006-live-start-gate.md |
| § J-8 Halt and kill switch | 002-operator-control/002-kill-switch-and-manual-control.md, 005-multi-instance-account/002-global-kill-and-account-halts.md |
| § J-9 Restart and recovery | 002-operator-control/006-restart-and-recovery.md, 004-live-trading/005-reconciliation.md |
| § J-10 Review and learning | 007-learning-and-insight/001-trade-reviews-and-lessons.md |
| § J-11 Daily review | 005-multi-instance-account/001-account-view.md |
| § J-12 Adding another exchange (future; Coinbase planned) | 004-live-trading/002-binance-trading-adapter.md (contract and conformance only; Coinbase adapter is future) |
| § J-13 Asking about a decision | 007-learning-and-insight/003-explainer.md |
| § J-14 Approving from a phone away from home | 006-remote-and-always-on/001-remote-access-gateway.md |
| § J-15 Moving from laptop to always-on machine | 006-remote-and-always-on/003-machine-migration.md |

### agentic-crypto-trader/03-functional-requirements.md

| Source section | Covered by |
|---|---|
| § FR-1 Command line and Instance lifecycle | 001-mvp/001, 002-operator-control/006, 003-evidence/004, 004-live-trading/003, 004-live-trading/006, 005-multi-instance-account/003, 006-remote-and-always-on/003 |
| § FR-2 Credentials and setup | 001-mvp/004 (AI credential), 004-live-trading/001 |
| § FR-3 Exchange neutrality | 001-mvp/002, 004-live-trading/002, 005-multi-instance-account/001 |
| § FR-4 Decision cycle | 001-mvp/004, 001-mvp/006 (event cycles), 002-operator-control/002 (on-demand cycle) |
| § FR-5 Autonomy and approval | 002-operator-control/001, 005-multi-instance-account/001 (cross-Instance approvals) |
| § FR-6 Order execution and position management | 001-mvp/006, 002-operator-control/002, 004-live-trading/004, 004-live-trading/005, 005-multi-instance-account/003 |
| § FR-7 Risk enforcement | 001-mvp/005, 002-operator-control/002, 002-operator-control/003, 004-live-trading/003, 005-multi-instance-account/002 |
| § FR-8 Records, analytics, and costs | 001-mvp/003, 002-operator-control/004, 003-evidence/001, 008-records-and-polish/001, 008-records-and-polish/002 |
| § FR-9 Dashboard | 001-mvp/007, 002-operator-control/001, 002-operator-control/003, 003-evidence/001, 005-multi-instance-account/001, 006-remote-and-always-on/001, 007-learning-and-insight/001, 007-learning-and-insight/003, 008-records-and-polish/003 |
| § FR-10 Alerts and notifications | 002-operator-control/005, 006-remote-and-always-on/002 |
| § FR-11 Backtesting | 003-evidence/002, 003-evidence/003, 001-mvp/006 (fill model) |
| § FR-12 Paper trading | 001-mvp/006, 003-evidence/004, 004-live-trading/002 (test environment routing) |
| § FR-13 Learning and memory | 007-learning-and-insight/001, 007-learning-and-insight/002 |
| § FR-14 Configuration | 001-mvp/001, 002-operator-control/003 |

### agentic-crypto-trader/04-data-model.md

| Source section | Covered by |
|---|---|
| § 1. Entity overview | 001-mvp/003-audit-trail.md |
| § 2. Entities | Not sliced: parent of DM-1 to DM-26 |
| § DM-1 Exchange Account | 004-live-trading/001-credentials-and-setup-check.md |
| § DM-2 Instance | 001-mvp/001-cli-walking-skeleton.md |
| § DM-3 Market Snapshot | 001-mvp/002-exchange-market-data.md |
| § DM-4 News Item | 001-mvp/004-agent-decision-cycle.md |
| § DM-5 Decision Record | 001-mvp/003-audit-trail.md |
| § DM-6 Agent Report | 001-mvp/004-agent-decision-cycle.md |
| § DM-7 Trade Proposal | 001-mvp/004-agent-decision-cycle.md |
| § DM-8 Position Action | 001-mvp/006-paper-execution.md |
| § DM-9 Policy Evaluation | 001-mvp/005-policy-engine.md |
| § DM-10 Approval Request | 002-operator-control/001-approval-gate.md |
| § DM-11 Order | 001-mvp/006-paper-execution.md |
| § DM-12 Fill | 001-mvp/006-paper-execution.md |
| § DM-13 Position | 001-mvp/006-paper-execution.md |
| § DM-14 Instance Risk State | 001-mvp/005-policy-engine.md |
| § DM-15 Account Risk State | 004-live-trading/003-account-coordinator.md |
| § DM-16 Model Usage | 002-operator-control/004-ai-spend-controls.md |
| § DM-17 Trade Review | 007-learning-and-insight/001-trade-reviews-and-lessons.md |
| § DM-18 Lesson | 007-learning-and-insight/001-trade-reviews-and-lessons.md |
| § DM-19 Parameter Change Proposal | 007-learning-and-insight/002-parameter-change-proposals.md |
| § DM-20 Alert | 002-operator-control/005-alerts-and-health.md |
| § DM-21 Operator Action | 002-operator-control/002-kill-switch-and-manual-control.md |
| § DM-22 Backtest Run | 003-evidence/002-backtest-replay.md |
| § DM-23 Strategy Profile | 002-operator-control/003-settings-and-profiles.md |
| § DM-24 Promotion Status | 003-evidence/004-promotion-tracking.md |
| § DM-25 Operator Question | 007-learning-and-insight/003-explainer.md |
| § DM-26 Remote Session | 006-remote-and-always-on/001-remote-access-gateway.md |
| § 3. Relationship rules | 001-mvp/003-audit-trail.md |
| § 4. Retention | 001-mvp/003-audit-trail.md |

### agentic-crypto-trader/05-integrations.md

| Source section | Covered by |
|---|---|
| § INT-1 Exchange (through the adapter contract) | 001-mvp/002-exchange-market-data.md, 004-live-trading/002-binance-trading-adapter.md |
| § INT-1.1 Contract: what every adapter provides | 001-mvp/002 (reference and market data), 004-live-trading/002 (account and trading) |
| § INT-1.2 Contract: what every adapter guarantees | 004-live-trading/002-binance-trading-adapter.md |
| § INT-1.3 Failure handling expectations | 004-live-trading/002-binance-trading-adapter.md |
| § INT-1.4 Multi-exchange readiness | 004-live-trading/002-binance-trading-adapter.md |
| § INT-2 AI model provider | 001-mvp/004-agent-decision-cycle.md |
| § INT-3 News and sentiment sources | 001-mvp/004-agent-decision-cycle.md |
| § INT-4 Outbound notification channel | 002-operator-control/005-alerts-and-health.md |
| § INT-5 Local secret store | 001-mvp/004-agent-decision-cycle.md, 004-live-trading/001-credentials-and-setup-check.md |
| § INT-6 Time source | 001-mvp/002-exchange-market-data.md |
| § INT-7 External heartbeat monitor | 006-remote-and-always-on/002-heartbeat-monitor.md |
| § INT-8 Reference exchange rate sources | 008-records-and-polish/001-exports-and-reporting-currency.md |
| § Integration summary | Not sliced: summary table of the sections above |

### agentic-crypto-trader/06-non-functional-requirements.md

| Source section | Covered by |
|---|---|
| § NFR-1 Performance | 001-mvp/007 (dashboard lag), 001-mvp/005 (policy latency), 004-live-trading/004 (stop placement), 002-operator-control/002 (kill latency), 003-evidence/002 (backtest progress) |
| § NFR-2 Scalability and capacity | 004-live-trading/003, 005-multi-instance-account/001, 003-evidence/001, 008-records-and-polish/002 |
| § NFR-3 Security | 001-mvp/004 (agent isolation), 001-mvp/007 (local only, CSRF), 004-live-trading/001, 006-remote-and-always-on/001; also constitution Principles I and VII |
| § NFR-4 Reliability and availability | 002-operator-control/006, 004-live-trading/004, 005-multi-instance-account/001, 006-remote-and-always-on/002 |
| § NFR-5 Data integrity and auditability | 001-mvp/003, 003-evidence/001, 004-live-trading/005 |
| § NFR-6 Privacy | 001-mvp/004 (nothing sensitive sent to the AI provider), 008-records-and-polish/001 (outside-service listing) |
| § NFR-7 Observability | 001-mvp/003 (operational log, timing), 002-operator-control/005 (health panel, error format) |
| § NFR-8 Usability and accessibility | 008-records-and-polish/003, 001-mvp/001 (colourless CLI, machine-readable output) |
| § NFR-9 Internationalization | 008-records-and-polish/003-accessibility-and-help.md |
| § NFR-10 Maintainability and extensibility | 004-live-trading/002 (adapter conformance), 001-mvp/005 (exhaustive rule tests), 001-mvp/003 (readable records); also constitution |
| § NFR-11 Compliance | 004-live-trading/002 (exchange terms), 004-live-trading/006 (disclaimer), 008-records-and-polish/001 (raw data, no tax) |
| § NFR-12 Cost efficiency | 002-operator-control/004-ai-spend-controls.md |

### agentic-crypto-trader/07-architecture-overview.md

| Source section | Covered by |
|---|---|
| § 1. Guiding principles | 001-mvp/003 (record before acting), 001-mvp/005 (reasoning separated from authority); also constitution Principles I and II |
| § 2. Component overview | Not sliced: architecture reference for /speckit.plan |
| § 3. Components | 001-mvp/001 (CLI, Supervisor), 005-multi-instance-account/001 (Instance Registry); other components are realized in their features |
| § 4. Communication patterns | 004-live-trading/003-account-coordinator.md (atomic read-and-reserve); others realized per feature |
| § 5. Trust boundaries | 004-live-trading/004-live-execution-and-protection.md, 006-remote-and-always-on/001-remote-access-gateway.md |
| § 6. Mode differences | 003-evidence/002-backtest-replay.md |
| § 7. Deliberately excluded | Not sliced: deferred to /speckit.plan |

### agentic-crypto-trader/08-edge-cases-and-error-handling.md

| Source section | Covered by |
|---|---|
| § EC-1 Startup | 001-mvp/001, 001-mvp/002, 002-operator-control/006, 004-live-trading/003, 005-multi-instance-account/002 |
| § EC-2 Decision cycle | 001-mvp/004, 002-operator-control/004 |
| § EC-3 Orders and positions | 001-mvp/006, 004-live-trading/004, 004-live-trading/005 |
| § EC-4 Halts and kill switch | 002-operator-control/002, 005-multi-instance-account/002 |
| § EC-5 Data and connectivity | 001-mvp/002, 002-operator-control/006, 006-remote-and-always-on/002, 008-records-and-polish/001 |
| § EC-6 Multiple Instances | 004-live-trading/003, 005-multi-instance-account/002, 005-multi-instance-account/003 |
| § EC-7 Dashboard states | 001-mvp/007, 002-operator-control/001, 006-remote-and-always-on/001, 007-learning-and-insight/003 |
| § EC-8 Backtest and paper | 003-evidence/002, 003-evidence/003, 003-evidence/004 |
| § EC-9 Learning | 007-learning-and-insight/001, 007-learning-and-insight/002 |

### agentic-crypto-trader/09-assumptions-and-open-questions.md

| Source section | Covered by |
|---|---|
| § 1. Resolved decisions | Folded into the features each decision affects (e.g. D-2 → 005-multi-instance-account/003, D-22 → 008-records-and-polish/001) |
| § 2. Assumptions | Folded into the affected features (e.g. A-7 → 005-multi-instance-account/003, A-12 → 004-live-trading/006) |
| § 3. Open questions | Not sliced: none open in the source |
| § 4. Known risks | 003-evidence/003-backtest-report.md (R-2); other mitigations folded into their features |

### agentic-crypto-trader/10-glossary.md

| Source section | Covered by |
|---|---|
| § 10 — Glossary | 008-records-and-polish/003-accessibility-and-help.md (inline help); reference material |

### agentic-crypto-trader/11-agent-team-and-decision-protocol.md

| Source section | Covered by |
|---|---|
| § 1. Roles | 001-mvp/004 (decision roles), 007-learning-and-insight/001 (Reviewer), 007-learning-and-insight/003 (Explainer) |
| § 2. Rules for all agents | 001-mvp/004-agent-decision-cycle.md |
| § 3. Role-specific rules | 001-mvp/004, 007-learning-and-insight/001 |
| § 4. Decision protocol | 001-mvp/004-agent-decision-cycle.md |
| § 5. Bounds on a cycle | 001-mvp/004-agent-decision-cycle.md |
| § 6. Position management cycles | 001-mvp/006-paper-execution.md |
| § 7. Reduced cycles | 002-operator-control/004-ai-spend-controls.md |
| § 8. Extensibility | 007-learning-and-insight/004-agent-evaluation.md (per-role cost); new roles are a later extension |
| § 9. Evaluating the agents | 007-learning-and-insight/004-agent-evaluation.md |

### agentic-crypto-trader/12-risk-policy-and-guardrails.md

| Source section | Covered by |
|---|---|
| § RP-1 Principles | 001-mvp/005-policy-engine.md |
| § RP-2 Sizing and exposure | 001-mvp/005, 004-live-trading/003 (account budget), 005-multi-instance-account/003 (pair exposure) |
| § RP-3 Protective stop | 001-mvp/005, 001-mvp/006, 004-live-trading/004 |
| § RP-4 Activity limits | 001-mvp/005-policy-engine.md |
| § RP-5 Loss halts | 001-mvp/005, 002-operator-control/002, 005-multi-instance-account/002 |
| § RP-6 Kill switch | 002-operator-control/002, 005-multi-instance-account/002 |
| § RP-7 Market and health conditions | 001-mvp/002, 001-mvp/005, 004-live-trading/005 |
| § RP-8 Spend caps | 002-operator-control/004, 003-evidence/002, 005-multi-instance-account/002 |
| § RP-9 Bounds on Operator-configurable values | 002-operator-control/003-settings-and-profiles.md |
| § RP-10 Execution quality | 001-mvp/005, 004-live-trading/004 |
| § RP-11 Staged rollout | 003-evidence/004, 004-live-trading/006 |
| § RP-12 What the guardrails do not cover | 001-mvp/005 (stated to Operator); 003-evidence/003 (report warnings) |
