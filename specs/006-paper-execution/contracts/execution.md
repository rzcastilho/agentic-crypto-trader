# Module Contract: `crate::execution`

Internal Rust API between the cycle runner (`audit/cycle.rs`), the market driver
(`market/driver.rs`), the instance loop (`instance.rs`), and the new `execution` module. Pure
parts take time and market data as arguments; only `task.rs` performs I/O.

## Boundary (enforced by `tests/execution_boundaries.rs`)

- No file under `src/execution/` may reference `crate::gateway`, `crate::agents`,
  `crate::news`, `reqwest`, `tokio_tungstenite`, or any AI-provider identifier.
- `crate::` imports limited to: `policy::{approval, input, risk_state}`, `exchange::types`,
  `exchange::ExchangeAdapter` (rules refresh only, `task.rs`), `domain`, `sizing`, `clock`,
  `ids::IdGenerator` (`task.rs` only), `audit` (`task.rs` only).
- Order, fill, and position ids (UUID v7) come only from the injected `IdGenerator` held by
  `task.rs` (`SequenceIdGenerator` in tests) and are passed to pure code as values; no file
  under `src/execution/` may reference `Uuid::now_v7`, `Uuid::new_v4`, or any other
  clock- or randomness-sourced id constructor (Constitution VI).
- Pure files (`account.rs`, `order.rs`, `fill_model.rs`, `position.rs`, `client_id.rs`,
  `executor.rs`, `monitor.rs`, `paper.rs`) may not reference `tokio`, `std::fs`, `std::time`,
  or `Clock::now`.

## Fill model (`fill_model.rs`) — pure

```rust
pub struct Costs { pub maker: Decimal, pub taker: Decimal, pub slippage: Decimal }
pub fn entry_bound(reference: Decimal, tolerance: Decimal, rules: &TradingRules) -> Decimal;
pub fn entry_limit(method: OrderMethod, ask: Decimal, bound: Decimal, rules: &TradingRules) -> Decimal;
pub fn immediate_market_entry(ask: Decimal, bound: Decimal, c: &Costs, rules: &TradingRules) -> Option<Decimal>;
pub fn evaluate_resting(order: &Order, obs: &Observation, rules: &TradingRules) -> Option<FillDraft>;
pub fn evaluate_stop(order: &Order, obs: &Observation, first_after_placement: bool,
                     c: &Costs, rules: &TradingRules) -> Option<FillDraft>;
pub fn market_exit(qty: Decimal, bid: Decimal, c: &Costs, rules: &TradingRules) -> FillDraft;
pub fn conform_chunk(available: Decimal, remaining: Decimal, price: Decimal,
                     rules: &TradingRules) -> Option<Decimal>;

pub enum Observation {
    Book { bid: Decimal, ask: Decimal, at: OffsetDateTime },
    Forming { candle: Candle },          // cumulative volume of the forming Instance candle
    Closed { candle: Candle },
}
```

Normative examples (unit tests, values from spec Clarifications):

| Case | Inputs | Expected |
|---|---|---|
| Market entry immediate | ref 100, tol 0.005, ask 100.2, slip 0.001, inc 0.01 | fill 100.30 (100.3002 floored), taker |
| Market entry rests | same, ask 100.6 | resting limit 100.50 |
| Limit entry | ref 100, tol 0.005, ask 100.2 | L = 100.20, maker on fill |
| Touch only | L 100.20, ask 100.20, low 100.20 | no fill |
| Through | L 100.20, closed low 100.19, Δvol 10 | fill ≤ 1.0 base at 100.20 |
| Chunk too small | Δvol × 0.1 < min size | no fill, wait |
| Stop gap | S 95, first candle open 93 | fill 93, gap risk (95−93)×qty, no slippage |
| Stop touch | S 95, bid 95 | fill 94.90 (slip 0.001 floored), taker |
| Both crossed | S 95, T 110, candle low 94 high 111 | stop fills, target cancelled |

## Executor (`executor.rs`) — pure decision, applied by the task

```rust
pub fn decide(action: &ExecutableAction, ctx: &ExecContext) -> Result<Vec<Effect>, Rejection>;
pub enum Rejection { Refused(RefuseReason), Discarded { reason: DiscardReason,
                     requested: Option<Decimal>, held: Option<Decimal> } }
```

`ExecContext` = account, position, open orders, current cycle id, active halts, book top,
trading rules, costs, now. Validation order: data-model §5.

## Position Monitor (`monitor.rs`) — pure step

```rust
pub fn on_tick(state: &mut MonitorState, book: &PaperBook, tick: &MarketTick,
               ctx: &MonitorContext) -> Vec<Effect>;
pub fn on_close(state: &mut MonitorState, book: &PaperBook, close: &Candle,
                ctx: &MonitorContext) -> Vec<Effect>;      // fills, window cancel, time exit
pub fn on_supervise(state: &MonitorState, book: &PaperBook, ctx: &MonitorContext) -> Vec<Effect>;
pub fn on_cycle_started(state: &mut MonitorState, bid: Decimal);
pub fn on_cycle_ended(state: &mut MonitorState, book: &PaperBook, bid: Decimal) -> Vec<Effect>;
```

## ExecutionTask (`task.rs`) — async owner

```rust
pub struct ExecutionHandle { /* mpsc sender */ }
impl ExecutionHandle {
    pub async fn execute(&self, action: ExecutableAction) -> ExecutionReport; // cycle runner
    pub fn cycle_started(&self, bid: Decimal);
    pub fn cycle_ended(&self, bid: Decimal);
    pub async fn snapshot(&self) -> PositionSnapshot;   // for the agent market snapshot (FR-022)
    pub async fn stop_monitoring(&self);                // `actrader stop`
}
pub fn spawn(cfg: ExecutionConfig, writer: TrailWriter, risk: RiskStateHandle,
             adapter: Adapter, clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>,
             ticks: mpsc::Receiver<MarketTick>,
             closes_in: mpsc::UnboundedReceiver<CandleClose>,
             cycle_out: mpsc::UnboundedSender<CycleTrigger>) -> (ExecutionHandle, JoinHandle<()>);

pub enum CycleTrigger { Scheduled(CandleClose), Event { bid: Decimal, reference: Decimal, at: OffsetDateTime } }
```

Effect application contract (every effect that changes an order): append `order_request` →
apply to `PaperVenue` → append `order_update`/`fill` → update `PaperAccount`/`Position` →
write `risk_state.json` and `paper_account.json`. Append failure before apply ⇒ no apply,
003 halt. On the protection path (stop/target placement or resize, time exit, forced exit)
the failed first append is retried at most twice more before that halt, the halt reason is
`trail unwritable — position unprotected`, and already-recorded stop/target stay in force
(spec FR-014). Append failure after apply ⇒ order marked `unknown`; next effect on that order begins
with `PaperVenue::lookup(client_id)`.

## Paper venue (`paper.rs`)

```rust
pub struct PaperVenue { /* orders by client_id */ }
impl PaperVenue {
    pub fn new(faults: FaultPlan) -> Self;                 // FaultPlan::none() in production
    pub fn place(&mut self, order: Order, rules: &TradingRules, at: OffsetDateTime) -> PlaceOutcome; // idempotent on client_id
    pub fn cancel(&mut self, client_id: &ClientOrderId, at: OffsetDateTime) -> CancelOutcome;
    pub fn lookup(&self, client_id: &ClientOrderId) -> Option<&Order>;
}
pub enum PlaceOutcome { Accepted, Duplicate(OrderStatus), Rejected(RuleViolation) }
```

## Cycle runner changes (`audit/cycle.rs`)

- Accepts `CycleTrigger`; event cycles and Halted-with-position cycles set
  `allowed_outcomes = position_actions_only`.
- Pre-policy position-action check (data-model §5 checks 3–7) against
  `ExecutionHandle::snapshot()`; discard ⇒ Decision Record v4 `discard`, outcome `no_action`.
- After approval, calls `ExecutionHandle::execute(Approved{…})`; the 005 approval is consumed
  there and dropped at the next close as before.
- Market snapshot `position` field becomes the real `PositionSnapshot` (quantity,
  average_entry, stop, target, unrealized, cash_free) instead of `"none"`.
