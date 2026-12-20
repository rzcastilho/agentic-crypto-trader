# 01 — Personas and Jobs

## 1. Primary persona: the Operator

**Who.** A software developer who is comfortable with a command line, configuration files, and reading logs. New to trading: understands what a candle and an order are, but has no tested strategy and limited intuition for risk.

**Context.** Runs backtests and paper trading on a laptop and live trading on an always-on machine. Has a day job, so checks the dashboard a few times a day and reacts to notifications on a phone. Trades their own money, in small amounts at first.

**Goals.**

- Learn how trading decisions are made by reading the agents' reasoning.
- Let the system act without constant supervision, while never losing more than a known, pre-agreed amount.
- Know at any moment what each Instance holds, why, and what it has cost.
- Move from simulation to live money only when the evidence supports it.

**Frustrations to avoid.**

- A bot that acts without explanation.
- Hidden costs: trading fees and AI model spend that quietly exceed gains.
- A crash that leaves a position open and unprotected.
- A backtest that looks good and means nothing.

**Skills the product relies on.** Starting processes, managing secrets on the local machine, creating an exchange credential with restricted permissions.

**Skills the product does not assume.** Trading experience. The dashboard explains every limit and every trading term it shows, in plain language, through the glossary and inline help (FR-9.12).

## 2. Secondary personas

There are no secondary human personas in version 1. Two non-human actors matter and are described elsewhere:

- **The Agent Team** — see `11-agent-team-and-decision-protocol.md`.
- **The Exchange** — see `05-integrations.md`.

*[Assumption A-1: the Operator is the only person with access to the machines and the only holder of dashboard sign-in factors.]*

## 3. Edge users

| Situation | Implication |
|---|---|
| Operator away for days | Instances keep running inside limits; trades above the approval threshold expire instead of waiting indefinitely; protective stops rest on the exchange |
| Operator on a phone | Dashboard layouts work on a narrow screen; approval is a two-tap action with the key facts visible without scrolling |
| Operator returning after a long gap | A "since you were last here" summary lists trades, halts, alerts, and costs |
| Operator running many Instances | An account-level view lists every Instance, its mode, state, and address |
| Operator with colour-vision deficiency | Gain, loss, and state are never conveyed by colour alone |

## 4. Jobs-to-be-done

Priority: **P0** must work for the product to be usable; **P1** needed for confident live use; **P2** valuable, deferrable.

| ID | Job | Priority |
|---|---|---|
| JTBD-1 | When I want to trade a pair, I start an Instance with one command so that I am watching a working dashboard within a minute. | P0 |
| JTBD-2 | When an agent team wants to trade, I want hard limits applied without exception so that my worst case is known in advance. | P0 |
| JTBD-3 | When something goes wrong, I want to stop everything immediately, with one action, so that losses stop growing. | P0 |
| JTBD-4 | When a trade happens, I want to read who proposed it, on what evidence, who objected, and which limits were checked, so that I learn and can find faults. | P0 |
| JTBD-5 | When I have a new pair or interval in mind, I want to rehearse it on history and then on live prices with simulated money so that I risk nothing while judging it. | P0 |
| JTBD-6 | When a trade exceeds the size I am comfortable delegating, I want to approve or reject it quickly so that I stay in control of large decisions. | P1 |
| JTBD-7 | When I review performance, I want results net of fees and AI spend, compared with simply holding the pair, so that I know whether the agents add value. | P1 |
| JTBD-8 | When I am not looking, I want to be notified of the few events that need me so that I do not have to watch the dashboard. | P1 |
| JTBD-9 | When trades close, I want the team to review them and propose improvements that I accept or reject, so that behaviour improves without drifting silently. | P2 |
| JTBD-10 | When I later want another exchange, I want to add it without relearning the product or rebuilding my limits. | P2 |

## 5. Key scenarios

1. **First run.** The Operator starts a backtest for one pair at a one-hour interval, reads the result, then starts a paper Instance.
2. **Daily check.** The Operator opens the account view, sees three Instances, reads two new Decision Records, and adjusts nothing.
3. **Approval on the move.** A notification says an entry needs approval. The Operator opens the dashboard on a phone, reads the summary, and approves before the proposal expires.
4. **Bad day.** An Instance hits its daily loss limit and halts new entries. The Operator reads why and leaves it halted until the next trading day.
5. **Emergency.** Market conditions turn disorderly. The Operator triggers the Global Kill Switch with the option to sell all Instance positions.
6. **Promotion.** After a 30-day paper period that meets the promotion criteria, the Operator starts the same pair and interval in live mode with a small allocation.
