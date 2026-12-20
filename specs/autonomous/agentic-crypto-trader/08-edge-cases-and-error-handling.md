# 08 — Edge Cases and Error Handling

General rule (**EC-0**): when the system is unsure what state it is in, it places no new entry, keeps or restores protection for any open position, tells the Operator, and waits.

## EC-1 Startup

| ID | Situation | Behaviour |
|---|---|---|
| EC-1.1 | Pair not listed, or listed but not tradable on spot | Exit with message and nearest matches |
| EC-1.2 | Interval unsupported by the product or by the exchange | Exit listing supported intervals |
| EC-1.3 | Allocation below what the exchange's minimum order value allows at 1% risk | Exit with the minimum workable allocation |
| EC-1.4 | Allocation exceeds free quote balance in the account (live) | Exit showing free balance |
| EC-1.5 | Insufficient history for indicators (newly listed pair) | Start in Running but skip entries until enough candles exist; dashboard shows the countdown |
| EC-1.6 | No free port available or pinned port in use | Exit with message |
| EC-1.7 | Prior state exists but belongs to a different allocation or profile | Ask the Operator to resume with previous settings or start fresh (paper/backtest); in live, resume previous settings and show the difference |
| EC-1.8 | Prior live Instance left a position and the Operator starts in paper mode | Start paper normally; warn that a live position exists unmanaged and show how to resume it |
| EC-1.9 | Shared account state unreadable | Live start refused; paper and backtest allowed |
| EC-1.10 | Global kill is active for the account | Live start refused until the Operator clears it |

## EC-2 Decision cycle

| ID | Situation | Behaviour |
|---|---|---|
| EC-2.1 | Agent output fails structural validation | One retry with the validation error given back; then the cycle ends with no action |
| EC-2.2 | Agent states a number that disagrees with computed data | The computed value is used; the discrepancy is recorded and shown to the Risk Manager |
| EC-2.3 | Analysts disagree | Both views go to the Strategist; disagreement is recorded; the Risk Manager treats strong disagreement as a reason to reduce size or veto |
| EC-2.4 | Strategist proposes an entry while a position is open | Invalid in version 1 (no adds); discarded and recorded |
| EC-2.5 | Strategist proposes selling more than the position | Invalid; discarded |
| EC-2.6 | AI provider times out mid-cycle | Retry within the deadline; otherwise abandon; no entry |
| EC-2.7 | Cycle deadline reached | Abandon entries; carry out decided risk-reducing actions (FR-4.9) |
| EC-2.8 | Candle data arrives late or the closing candle is revised | The cycle starts only when the closed candle is confirmed; beyond a grace period the cycle is skipped |
| EC-2.9 | News item contains text addressed to the agents | Treated as data; flagged in the snapshot; the Decision Record notes the flag |
| EC-2.10 | Agent output attempts to change limits, threshold, or state | Ignored and recorded; raises a warning alert |
| EC-2.11 | Spend cap reached mid-cycle | The cycle ends; entries halt (RP-8); position management continues in reduced mode |

## EC-3 Orders and positions

| ID | Situation | Behaviour |
|---|---|---|
| EC-3.1 | Entry partially fills | Protect the filled part immediately; remainder stays until the entry window ends, then is cancelled |
| EC-3.2 | Entry fills at a price worse than tolerance (market entry) | Position is kept and protected; slippage recorded; warning alert; repeated excess slippage halts entries (RP-10.2) |
| EC-3.3 | Protective stop placement rejected | Retry with corrected parameters; then FR-6.7 |
| EC-3.4 | Price gaps through the stop | The exit happens at the available price; the loss beyond plan is recorded and attributed to gap risk |
| EC-3.5 | Stop and target cannot both rest on the exchange | The stop rests; the target is supervised by the Position Monitor |
| EC-3.6 | Stop triggers while the system is placing a partial exit | Reconcile; cancel whatever would sell more than is held; never oversell |
| EC-3.7 | Order request times out | Query by client-generated identifier before anything else (FR-6.13) |
| EC-3.8 | Order rejected for increment or minimum rules | Refresh trading rules, conform, retry once; then abandon and record |
| EC-3.9 | Insufficient balance on entry (Operator moved funds) | Abandon; halt entries; alert with the shortfall |
| EC-3.10 | Position quantity differs from records (Operator sold manually) | Adjust records by appended entry, resize or cancel the stop, alert; if the position is gone, mark it closed as Operator-external |
| EC-3.11 | The Instance's protective stop was cancelled outside the product | Replace it immediately; alert |
| EC-3.12 | Remaining quantity is below minimum order size | Mark as residual dust (FR-6.17) |
| EC-3.13 | Fee charged in a third asset whose balance runs out | Fees fall back to the exchange's default; cost records reflect the actual fee asset |
| EC-3.14 | Exchange changes trading rules for the pair | Rules refresh; open orders that no longer conform are replaced |
| EC-3.15 | Pair trading suspended while a position is open | Instance halts; action-required alert; exits are attempted when trading resumes |
| EC-3.16 | Asset undergoes a redenomination or symbol change | Instance halts; Operator resolves manually |

## EC-4 Halts and kill switch

| ID | Situation | Behaviour |
|---|---|---|
| EC-4.1 | Loss limit trips while an Approval Request is pending | The request is cancelled |
| EC-4.2 | Loss limit trips during execution of an entry | The unfilled part is cancelled; the filled part is protected |
| EC-4.3 | Kill with flatten, exchange unreachable | Retry with backoff indefinitely; report per Instance what is unconfirmed; repeat action-required alerts until acknowledged; resting stops remain |
| EC-4.4 | Global kill, one Instance does not confirm | It is reported as unconfirmed; any other running Instance cancels and exits on its behalf using recorded order identifiers where the adapter allows; the Operator is told to check the exchange directly |
| EC-4.5 | Kill triggered twice | The second is a no-op that reports current status |
| EC-4.6 | Resume requested while the tripping condition still holds | Refused with the current measured value |
| EC-4.7 | Daily reset occurs while halted for drawdown | Daily halts clear; drawdown halt remains |
| EC-4.8 | Flatten produces dust | Recorded as residual |

## EC-5 Data and connectivity

| ID | Situation | Behaviour |
|---|---|---|
| EC-5.1 | Real-time data connection drops | Reconnect; fall back to polling; mark stale after tolerance; backfill on recovery |
| EC-5.2 | Network loss on the Operator's machine | No entries; positions protected by resting stops; on recovery reconcile, then resume; "offline since" shown |
| EC-5.3 | Machine sleeps or shuts down | Same as EC-5.2 on wake or restart; missed cycles are recorded as skipped, not replayed |
| EC-5.4 | Clock offset beyond tolerance | Entries halted (RP-7.3) |
| EC-5.5 | Extreme price move within a candle | Event cycle for position management (FR-4.11); volatility guard may block entries (RP-7.5) |
| EC-5.6 | Spread abnormally wide or book thin | Entries blocked (RP-7.2) |
| EC-5.7 | News source unavailable | Cycle proceeds without news; stated in the snapshot |
| EC-5.9 | Heartbeat monitor unreachable | Warning in the dashboard; trading continues |
| EC-5.10 | Reference rate unavailable at fill time | Fill recorded without converted value; filled in later and marked (INT-8) |
| EC-5.8 | Record store unavailable or full | Instance halts; no order is sent without its record (AR-P5); positions stay protected by resting stops |

## EC-6 Multiple Instances

| ID | Situation | Behaviour |
|---|---|---|
| EC-6.1 | Two Instances reach the account limit check at once | Reservation is atomic; one may be rejected |
| EC-6.2 | Two pairs share the same quote asset and free balance cannot fund both allocations | Start refused for the second (EC-1.4); allocations are reserved at start |
| EC-6.3 | Two pairs involve the same asset on different sides (one Instance's base is another's quote) | Start refused in live mode with an explanation *[Assumption A-7]* |
| EC-6.4 | An Instance crashes holding account budget | Its allocation stays reserved while it has an open position; released when the Operator stops it formally or its position is closed |
| EC-6.5 | Combined losses trip the account limit | All live Instances of the account halt entries |
| EC-6.6 | Two live Instances trade the same pair and one's stop triggers | Only that Instance's quantity is sold; the other Instance is unaffected |
| EC-6.7 | Base asset balance is lower than the sum of Instance positions in it (for example the Operator sold manually) | The shortfall cannot be attributed automatically; all Instances on that pair halt; the Operator assigns the shortfall to an Instance in the dashboard |
| EC-6.8 | Two Instances on the same pair hold opposing views (one enters while the other exits) | Allowed; each acts on its own capital; the Account view flags it |
| EC-6.9 | A new same-pair Instance would exceed the pair exposure cap (RP-2.9) | Start refused showing the remaining room |

## EC-7 Dashboard states

| ID | State | Presentation |
|---|---|---|
| EC-7.1 | Empty: Instance just started, no cycle yet | Time until the first cycle; what will happen then |
| EC-7.2 | Empty: no trades yet | Explanation that "no action" cycles are normal; link to the latest Decision Record |
| EC-7.3 | Loading | Skeleton of the view with the time of last data; never a blank page |
| EC-7.4 | Disconnected from the Instance | Banner with last-known state marked as stale; controls disabled except links to other Instances |
| EC-7.5 | Instance stopped | Read-only view with final state and what remains on the exchange |
| EC-7.6 | Halted | Banner with cause, measured value, limit, and resume condition |
| EC-7.7 | Action failed | Message per NFR-7.4; the control returns to its prior state |
| EC-7.8 | Approval expired while the page was open | The request shows as expired; controls removed |
| EC-7.9 | Two browser sessions act on the same request | First action wins; the second sees the outcome |
| EC-7.10 | Remote sign-in locked after failed attempts | Remote access stays locked for the lockout period; action-required alert; local access unaffected |
| EC-7.11 | Operator attempts a local-only action remotely | Refused with an explanation of where it can be done |
| EC-7.12 | Operator asks the Explainer to perform an action | The Explainer performs nothing and states where the action lives (FR-9.25) |
| EC-7.13 | Explainer unavailable | Panel shows unavailable; records remain readable |

## EC-8 Backtest and paper

| ID | Situation | Behaviour |
|---|---|---|
| EC-8.1 | Historical data has gaps | Affected cycles skipped; gaps listed in the report |
| EC-8.2 | Date range precedes the pair's listing | Range trimmed with notice |
| EC-8.3 | Backtest spend cap reached | Run stops; partial report marked incomplete |
| EC-8.4 | Backtest interrupted | Resumable from the last completed cycle |
| EC-8.5 | Zero trades in a backtest or paper period | Report states that no conclusion about profitability is possible |
| EC-8.6 | Paper Instance offline for part of the period | Gap recorded; days offline do not count toward promotion |
| EC-8.7 | No historical news available | Stated in the report; News and Sentiment Analyst reports "no data" throughout |

## EC-9 Learning

| ID | Situation | Behaviour |
|---|---|---|
| EC-9.1 | Two Lessons contradict each other | The Reviewer flags the conflict; the Operator must retire or edit one before both can be active |
| EC-9.2 | A proposed parameter change would breach a hard limit | Never presented as acceptable; shown as invalid |
| EC-9.3 | Too few trades for a Period Review | The Reviewer states insufficient evidence and proposes nothing |
| EC-9.4 | Performance worsens after an accepted Lesson | The before/after report highlights it and offers retirement |
