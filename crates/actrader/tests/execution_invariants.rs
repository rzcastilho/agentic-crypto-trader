//! Money invariants of paper execution (feature 006, SC-002, FR-029).
//!
//! Random sequences of entry, candle, cancel, and resize steps are driven through the real
//! `PaperVenue`, `PaperAccount`, fill model, and `Position`, the way `ExecutionTask` applies them,
//! and after every step: one position at a time; Σ sold ≤ Σ bought; the live stop's quantity
//! equals the position's; `cash_free` never below zero; no entry fill above its bound; and the
//! fills against one candle never exceed 10 % of its volume. Partial-exit operations join the
//! sequence with the exit story (T057).
mod common;

use actrader::approval::request::RequestId;
use actrader::domain::interval::Interval;
use actrader::exchange::types::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::execution::RecordRef;
use actrader::execution::executor::{EntryOrigin, ExecutableAction, RefuseReason};
use actrader::execution::fill_model::{Observation, evaluate_resting, volume_cursor};
use actrader::execution::order::NewOrder;
use actrader::execution::task::ExecutionReport;
use actrader::execution::{
    ClientOrderId, FaultPlan, Fill, FillDraft, FillTrigger, Liquidity, Order, OrderKind,
    OrderPurpose, OrderStatus, Origin, PaperAccount, PaperVenue, Position, RuleViolation, Side,
};
use actrader::ids::SequenceIdGenerator;
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use actrader::policy::input::Phase;
use common::execution::{ExecRig, approved_with, book};
use common::policy::PolicyInput;
use proptest::prelude::*;
use rust_decimal::Decimal;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);
const LIMIT: Decimal = Decimal::from_parts(1002, 0, 0, false, 1);
const BOUND: Decimal = Decimal::from_parts(1005, 0, 0, false, 1);

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn rules() -> TradingRules {
    TradingRules {
        pair: "BTC/USDT".parse().unwrap(),
        price_increment: dec("0.01"),
        quantity_increment: dec("0.001"),
        min_order_size: dec("0.001"),
        max_order_size: dec("100"),
        min_order_value: dec("10"),
        fees: FeeSchedule {
            maker: dec("0.001"),
            taker: dec("0.002"),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: T0,
    }
}

#[derive(Debug, Clone)]
enum Op {
    /// Place an entry of this many thousandths of a base unit, when none is pending.
    Place(u32),
    /// The forming candle trades `volume` more, down to `low` hundredths.
    Trade {
        low: u32,
        volume: u32,
    },
    NextCandle,
    CancelEntry,
    Resize,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (500u32..8000).prop_map(Op::Place),
        (9900u32..10100, 1u32..400).prop_map(|(low, volume)| Op::Trade { low, volume }),
        Just(Op::NextCandle),
        Just(Op::CancelEntry),
        Just(Op::Resize),
    ]
}

struct World {
    rules: TradingRules,
    venue: PaperVenue,
    account: PaperAccount,
    position: Option<Position>,
    entry: Option<ClientOrderId>,
    stop: Option<ClientOrderId>,
    seq: u32,
    candle_open: OffsetDateTime,
    candle_volume: Decimal,
    filled_in_candle: Decimal,
}

impl World {
    fn new() -> Self {
        Self {
            rules: rules(),
            venue: PaperVenue::new(FaultPlan::none()),
            account: PaperAccount::new("USDT", "BTC", dec("1000")),
            position: None,
            entry: None,
            stop: None,
            seq: 0,
            candle_open: T0,
            candle_volume: Decimal::ZERO,
            filled_in_candle: Decimal::ZERO,
        }
    }

    fn next(&mut self) -> u32 {
        self.seq += 1;
        self.seq
    }

    fn order(&mut self, purpose: OrderPurpose, quantity: Decimal) -> Order {
        let seq = self.next();
        let (kind, limit, bound, stop, reservation) = match purpose {
            OrderPurpose::Entry => (
                OrderKind::Limit,
                Some(LIMIT),
                Some(BOUND),
                None,
                quantity * LIMIT * dec("1.002"),
            ),
            _ => (
                OrderKind::StopMarket,
                None,
                None,
                Some(dec("98")),
                Decimal::ZERO,
            ),
        };
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(u128::from(seq)),
                client_id: ClientOrderId::derive(
                    "i",
                    &format!("digest:{}", purpose.as_str()),
                    purpose,
                    seq,
                ),
                purpose,
                kind,
                entry_method: (purpose == OrderPurpose::Entry).then_some(OrderMethod::Limit),
                limit_price: limit,
                bound_price: bound,
                stop_price: stop,
                reference_price: dec("100"),
                quantity,
                origin: Origin::SystemRule {
                    rule: "test".to_owned(),
                    entry_order_id: Uuid::nil(),
                },
                oco_group: None,
                window_ends_at: None,
                reservation,
            },
            T0,
        )
    }

    fn place_entry(&mut self, thousandths: u32) {
        if self.position.is_some() || self.entry.is_some() {
            return; // one position at a time (FR-005)
        }
        let order = self.order(OrderPurpose::Entry, Decimal::new(i64::from(thousandths), 3));
        if self.account.reserve(&order).is_err() {
            return;
        }
        let client_id = order.client_id.clone();
        let mut order = order;
        let outcome = self.venue.place(order.clone(), &self.rules, T0);
        if matches!(outcome, actrader::execution::PlaceOutcome::Accepted) {
            self.venue
                .set_last_seen_volume(&client_id, Some((self.candle_open, self.candle_volume)));
            self.entry = Some(client_id);
        } else {
            self.account.release(&mut order);
        }
    }

    fn trade(&mut self, low: u32, volume: u32) {
        self.candle_volume += Decimal::from(volume);
        let candle = Candle {
            interval: Interval::M5,
            open_time: self.candle_open,
            close_time: self.candle_open + time::Duration::minutes(5),
            open: dec("100.5"),
            high: dec("101"),
            low: Decimal::new(i64::from(low), 2),
            close: dec("100.4"),
            volume: self.candle_volume,
            closed: false,
        };
        let Some(client_id) = self.entry.clone() else {
            return;
        };
        let order = self.venue.lookup(&client_id).cloned().expect("the entry");
        let draft = evaluate_resting(
            &order,
            &Observation::Forming {
                candle: candle.clone(),
            },
            &self.rules,
        );
        self.venue
            .set_last_seen_volume(&client_id, Some(volume_cursor(&candle)));
        let Some(draft) = draft else { return };
        assert!(draft.price <= BOUND, "an entry fill above its bound");
        self.filled_in_candle += draft.quantity;
        assert!(
            self.filled_in_candle <= self.candle_volume / Decimal::TEN,
            "fills exceed 10 % of the candle's volume"
        );
        let fee = draft.quantity * draft.price * self.rules.fees.maker;
        let fill = Fill::from_draft(
            Uuid::from_u128(u128::from(self.next()) + 10_000),
            &order,
            &draft,
            fee,
            "USDT",
            T0,
        );
        let after = self
            .venue
            .apply_fill(&client_id, fill.quantity, T0)
            .expect("the fill fits")
            .status;
        let mut stored = self.venue.lookup(&client_id).cloned().unwrap();
        self.account
            .apply_buy_fill(&mut stored, &fill)
            .expect("the reservation or free cash pays the fill");
        if after == OrderStatus::Filled {
            self.account.release(&mut stored);
            self.entry = None;
        }
        self.venue.order_mut(&client_id).unwrap().reservation = stored.reservation;
        match self.position.as_mut() {
            Some(position) => position.record_entry_fill(&fill),
            None => {
                self.position = Some(Position::open(
                    Uuid::from_u128(7),
                    order.order_id,
                    &fill,
                    dec("98"),
                    None,
                    None,
                ));
            }
        }
        self.resize();
    }

    fn next_candle(&mut self) {
        self.candle_open += time::Duration::minutes(5);
        self.candle_volume = Decimal::ZERO;
        self.filled_in_candle = Decimal::ZERO;
    }

    fn cancel_entry(&mut self) {
        let Some(client_id) = self.entry.take() else {
            return;
        };
        self.venue.cancel(&client_id, T0);
        let mut stored = self.venue.lookup(&client_id).cloned().unwrap();
        self.account.release(&mut stored);
        self.venue.order_mut(&client_id).unwrap().reservation = Decimal::ZERO;
    }

    /// The stop covers exactly the position: replace it when it does not.
    fn resize(&mut self) {
        let Some(position) = self.position.clone() else {
            return;
        };
        let covered = self
            .stop
            .as_ref()
            .and_then(|id| self.venue.lookup(id))
            .is_some_and(|stop| stop.status.is_live() && stop.remaining() == position.quantity);
        if covered {
            return;
        }
        if let Some(old) = self.stop.take() {
            self.venue.cancel(&old, T0);
        }
        let stop = self.order(OrderPurpose::ProtectiveStop, position.quantity);
        let client_id = stop.client_id.clone();
        match self.venue.place(stop.clone(), &self.rules, T0) {
            actrader::execution::PlaceOutcome::Accepted => self.stop = Some(client_id),
            actrader::execution::PlaceOutcome::Rejected(violation) => {
                // The only way a conforming fill gets here: the stop's value (at 98) is below the
                // minimum although the fill's (at 100.20) was not. The task then sells at market.
                assert_eq!(violation, RuleViolation::ValueBelowMinimum);
                self.forced_exit(&stop);
            }
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    /// Protection failed: everything is sold at market and the entry's remainder is cancelled.
    fn forced_exit(&mut self, template: &Order) {
        self.cancel_entry();
        let position = self.position.take().expect("a position to sell");
        let draft = FillDraft {
            price: dec("99.9"),
            quantity: position.quantity,
            liquidity: Liquidity::Taker,
            trigger: FillTrigger::Immediate,
            gap_risk_quote: None,
        };
        let fee = draft.quantity * draft.price * self.rules.fees.taker;
        let fill = Fill::from_draft(
            Uuid::from_u128(u128::from(self.next()) + 10_000),
            template,
            &draft,
            fee,
            "USDT",
            T0,
        );
        self.account
            .apply_sell_fill(&fill)
            .expect("the holding is sold");
        assert_eq!(self.account.base_held, Decimal::ZERO);
        self.stop = None;
    }

    fn check(&self) {
        let account = &self.account;
        assert!(account.cash_free >= Decimal::ZERO, "cash_free below zero");
        assert!(account.total_sold_quantity <= account.total_bought_quantity);
        assert!(account.invariants_hold(), "{account:?}");
        let buys_resting = self
            .venue
            .open_orders()
            .filter(|o| o.side == Side::Buy)
            .count();
        assert!(buys_resting <= 1, "more than one entry resting");
        if let Some(position) = &self.position {
            let stops: Vec<_> = self
                .venue
                .open_orders()
                .filter(|o| o.purpose == OrderPurpose::ProtectiveStop)
                .collect();
            assert_eq!(stops.len(), 1, "exactly one live stop");
            assert_eq!(stops[0].remaining(), position.quantity);
            assert_eq!(position.quantity, account.base_held);
        }
    }
}

proptest! {
    #[test]
    fn the_money_invariants_hold_after_every_step(ops in proptest::collection::vec(op(), 0..80)) {
        let mut world = World::new();
        for op in ops {
            match op {
                Op::Place(thousandths) => world.place_entry(thousandths),
                Op::Trade { low, volume } => world.trade(low, volume),
                Op::NextCandle => world.next_candle(),
                Op::CancelEntry => world.cancel_entry(),
                Op::Resize => world.resize(),
            }
            world.check();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Feature 009 (research R2): a gated entry is placed only with the approval of its re-check.
// ---------------------------------------------------------------------------------------------

fn request_id() -> RequestId {
    RequestId::generate(&SequenceIdGenerator::new())
}

/// The default entry (quantity `quantity`) with the approval of an evaluation of `phase` and
/// index `index` in its own cycle, for an entry that came from `origin`.
fn gated_entry(
    quantity: &str,
    phase: Phase,
    index: u32,
    approved_quantity: &str,
    origin: EntryOrigin,
) -> ExecutableAction {
    let (evaluation, approval) = approved_with(
        &PolicyInput::new().quantity(approved_quantity),
        |evaluation| {
            evaluation.phase = phase;
            evaluation.evaluation_id = format!("{}:{index}", evaluation.cycle_id);
        },
    );
    let cycle_id = evaluation.cycle_id;
    let mut action = evaluation.action;
    action.quantity = Some(quantity.parse().unwrap());
    ExecutableAction::Approved {
        origin,
        action,
        approval,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: common::policy::T0,
    }
}

async fn placed_or_refused(action: ExecutableAction) -> (ExecutionReport, bool) {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", common::policy::T0))])
        .await;
    let report = rig.handle.execute(action).await;
    let any_order = rig
        .execution_entries()
        .iter()
        .any(|e| e["event"] == "order_request");
    rig.finish().await;
    (report, any_order)
}

#[tokio::test(start_paused = true)]
async fn the_executor_refuses_the_first_pass_approval_of_a_gated_entry() {
    let origin = EntryOrigin::ApprovalRequest(request_id());
    let (report, any_order) =
        placed_or_refused(gated_entry("4.173", Phase::Initial, 0, "4.173", origin)).await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::NotBound));
    assert!(!any_order, "no order without the re-check approval");
}

#[tokio::test(start_paused = true)]
async fn a_re_check_approval_that_still_names_the_first_pass_evaluation_is_refused() {
    let origin = EntryOrigin::ApprovalRequest(request_id());
    // Right phase, but evaluation `<cycle>:0` is the first pass.
    let (report, any_order) = placed_or_refused(gated_entry(
        "4.173",
        Phase::ReCheckOnApproval,
        0,
        "4.173",
        origin,
    ))
    .await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::NotBound));
    assert!(!any_order);
    // Right evaluation index, but the first-pass phase.
    let (report, any_order) =
        placed_or_refused(gated_entry("4.173", Phase::Initial, 1, "4.173", origin)).await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::NotBound));
    assert!(!any_order);
}

#[tokio::test(start_paused = true)]
async fn only_the_re_check_approval_of_the_same_action_and_quantity_places_the_entry() {
    let origin = EntryOrigin::ApprovalRequest(request_id());
    let (report, any_order) = placed_or_refused(gated_entry(
        "4.173",
        Phase::ReCheckOnApproval,
        1,
        "4.173",
        origin,
    ))
    .await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    assert!(any_order);

    // A reduced quantity has its own digest: the approval of a re-check at 2 does not place 4.173.
    let (report, any_order) = placed_or_refused(gated_entry(
        "4.173",
        Phase::ReCheckOnApproval,
        1,
        "2",
        origin,
    ))
    .await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::NotBound));
    assert!(!any_order);
    let (report, _) =
        placed_or_refused(gated_entry("2", Phase::ReCheckOnApproval, 1, "2", origin)).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_automatic_entry_still_takes_its_first_pass_approval() {
    let (report, any_order) = placed_or_refused(gated_entry(
        "4.173",
        Phase::Initial,
        0,
        "4.173",
        EntryOrigin::Automatic,
    ))
    .await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    assert!(any_order);
}
