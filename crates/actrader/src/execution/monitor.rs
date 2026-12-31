//! Position monitoring: exits and resting-order evaluation (contracts/execution.md).
//!
//! Pure steps over the venue's resting orders: each observation yields the effects the task applies
//! in order, record-before-act. The task turns a `MarketTick` into an [`Observation`], so this file
//! never sees the market driver. Each observation is evaluated pessimistically: the stop first,
//! then the target, then any pending partial-exit sells, then the entry (data-model.md §6), with
//! the time exit when it is due and nothing else has closed the position.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::Costs;
use super::client_id::ClientOrderId;
use super::fill_model::{Observation, evaluate_resting, evaluate_stop, volume_cursor};
use super::order::{FillDraft, Order, OrderPurpose};
use super::paper::{PaperVenue, conforms};
use super::position::{ExitType, Position};
use crate::exchange::types::TradingRules;

/// What a protection check found wrong (the trail's `protection_corrected.found`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionFound {
    Missing,
    SizeMismatch,
    Nonconforming,
}

/// What the monitor remembers between observations (data-model.md §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorState {
    /// Fraction, `0.01 ≤ x ≤ 0.10`.
    pub event_move: Decimal,
    /// The best bid recorded when the most recent cycle started.
    pub cycle_reference_bid: Option<Decimal>,
    pub cycle_running: bool,
    /// No evaluation on quotes while stale; the next closed candle is evaluated by its full range.
    pub stale: bool,
    pub last_supervision_at: Option<OffsetDateTime>,
}

impl MonitorState {
    pub fn new(event_move: Decimal) -> Self {
        Self {
            event_move,
            cycle_reference_bid: None,
            cycle_running: false,
            stale: false,
            last_supervision_at: None,
        }
    }

    /// A cycle started with the best bid at `bid`: that is the price later moves are measured
    /// from (FR-023).
    pub fn on_cycle_started(&mut self, bid: Decimal) {
        self.cycle_reference_bid = Some(bid);
        self.cycle_running = true;
    }

    /// The cycle ended. The move is checked again against the price recorded when that cycle
    /// started, so a move that still exceeds the threshold starts one event cycle now (FR-023).
    pub fn on_cycle_ended(
        &mut self,
        bid: Option<Decimal>,
        position_open: bool,
    ) -> Option<MonitorEffect> {
        self.cycle_running = false;
        self.check_event(bid?, position_open)
    }

    /// A move of more than `event_move` from the reference price, with a position open and no
    /// cycle running, asks for one event cycle and resets the reference to `bid`, so one move
    /// triggers once. Triggers are never queued: while a cycle runs there is none (research E9).
    pub fn check_event(&mut self, bid: Decimal, position_open: bool) -> Option<MonitorEffect> {
        if !position_open || self.cycle_running {
            return None;
        }
        let reference = self.cycle_reference_bid.filter(|r| *r > Decimal::ZERO)?;
        if (bid - reference).abs() / reference <= self.event_move {
            return None;
        }
        self.cycle_reference_bid = Some(bid);
        // The cycle runner confirms with `CycleStarted`; until then nothing else may start one.
        self.cycle_running = true;
        Some(MonitorEffect::TriggerEventCycle { bid, reference })
    }
}

/// What a step may read besides the venue.
pub struct MonitorContext<'a> {
    pub rules: &'a TradingRules,
    pub costs: Costs,
    pub now: OffsetDateTime,
    /// The open position, when there is one.
    pub position: Option<&'a Position>,
    /// A loss halt is in force: no resting entry may fill, what rests is cancelled (feature 010,
    /// FR-020).
    pub halted: bool,
}

/// What the task applies, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorEffect {
    /// A fill the model decided for a resting order.
    ApplyFill {
        client_id: ClientOrderId,
        draft: FillDraft,
    },
    /// Where the order's volume cursor stands now; applied whether or not a fill came out, since
    /// unused budget is not carried forward (FR-008).
    SetVolumeCursor {
        client_id: ClientOrderId,
        cursor: (OffsetDateTime, Decimal),
    },
    /// A stop or target fill the model decided; the task closes or resizes the position after it
    /// and cancels the one-cancels-other partner (FR-019).
    ApplyExit {
        client_id: ClientOrderId,
        draft: FillDraft,
        exit_type: ExitType,
    },
    /// A resting order that can no longer be honoured: cancel it (EC-3.6).
    CancelOrder {
        client_id: ClientOrderId,
        reason: &'static str,
    },
    /// `Position.time_exit_at` has arrived: sell the whole position at market (FR-018).
    TimeExit,
    /// The entry window has closed: cancel what is left of the entry, keep what filled (FR-015).
    CloseEntryWindow { client_id: ClientOrderId },
    /// A loss halt is in force: cancel what is left of the entry and keep what filled, the stop
    /// already sized to it (feature 010, FR-020).
    CancelEntryForHalt { client_id: ClientOrderId },
    /// The stop or target is missing or the wrong size or form: replace it (FR-018).
    CorrectProtection { found: ProtectionFound },
    /// The best bid has moved more than the configured fraction from the price recorded when the
    /// last cycle started: run one event cycle limited to position actions (FR-023).
    TriggerEventCycle { bid: Decimal, reference: Decimal },
}

/// When the order was placed: its first status entry.
fn placed_at(order: &Order) -> Option<OffsetDateTime> {
    order.status_history.first().map(|(_, at)| *at)
}

/// A best bid/ask update, a forming candle, or a closed candle, evaluated in the pessimistic order
/// of data-model.md §6: stop → target → pending partial-exit sells → entry. A stop or target fill
/// ends the position's evaluation for this observation, so both can never fill, and neither fills
/// for more than the position holds (FR-019).
pub fn on_tick(
    state: &mut MonitorState,
    venue: &PaperVenue,
    observation: &Observation,
    ctx: &MonitorContext,
) -> Vec<MonitorEffect> {
    let mut effects = Vec::new();
    // Quotes are not trusted while the data is stale; a closed candle is evaluated by its range.
    let evaluate = !state.stale || matches!(observation, Observation::Closed { .. });
    let position = ctx.position.filter(|position| position.is_open());
    let mut closed = false;
    if evaluate && let Some(position) = position {
        let held = position.quantity;
        let stop = venue
            .open_orders()
            .find(|order| order.purpose == OrderPurpose::ProtectiveStop);
        if let Some(order) = stop {
            let first = match observation {
                Observation::Forming { candle } | Observation::Closed { candle } => {
                    placed_at(order).is_none_or(|placed| candle.open_time >= placed)
                }
                Observation::Book { .. } => true,
            };
            if let Some(mut draft) = evaluate_stop(order, observation, first, &ctx.costs, ctx.rules)
            {
                draft.quantity = draft.quantity.min(held);
                if draft.quantity > Decimal::ZERO {
                    effects.push(MonitorEffect::ApplyExit {
                        client_id: order.client_id.clone(),
                        draft,
                        exit_type: ExitType::Stop,
                    });
                    closed = true;
                }
            }
        }
        if !closed {
            let target = venue
                .open_orders()
                .find(|order| order.purpose == OrderPurpose::ProfitTarget);
            if let Some(order) = target {
                if let Some(mut draft) = evaluate_resting(order, observation, ctx.rules) {
                    draft.quantity = draft.quantity.min(held);
                    if draft.quantity > Decimal::ZERO {
                        closed = draft.quantity >= held;
                        effects.push(MonitorEffect::ApplyExit {
                            client_id: order.client_id.clone(),
                            draft,
                            exit_type: ExitType::Target,
                        });
                    }
                }
                if let Observation::Forming { candle } | Observation::Closed { candle } =
                    observation
                {
                    effects.push(MonitorEffect::SetVolumeCursor {
                        client_id: order.client_id.clone(),
                        cursor: volume_cursor(candle),
                    });
                }
            }
        }
        // A pending partial-exit sell that now exceeds what is held is cancelled, after the fill
        // that made it so (EC-3.6).
        effects.extend(
            venue
                .open_orders()
                .filter(|order| order.purpose == OrderPurpose::Exit)
                .filter(|order| closed || order.remaining() > held)
                .map(|order| MonitorEffect::CancelOrder {
                    client_id: order.client_id.clone(),
                    reason: "exceeds the held quantity",
                }),
        );
    }
    if ctx.halted {
        // Nothing fills into a halted Instance, whatever the data says: the remainder is
        // cancelled and the part that filled stays managed.
        effects.extend(
            venue
                .open_orders()
                .filter(|order| order.purpose == OrderPurpose::Entry)
                .map(|order| MonitorEffect::CancelEntryForHalt {
                    client_id: order.client_id.clone(),
                }),
        );
    } else if evaluate {
        for order in venue
            .open_orders()
            .filter(|order| order.purpose == OrderPurpose::Entry)
        {
            if let Some(draft) = evaluate_resting(order, observation, ctx.rules) {
                effects.push(MonitorEffect::ApplyFill {
                    client_id: order.client_id.clone(),
                    draft,
                });
            }
            if let Observation::Forming { candle } | Observation::Closed { candle } = observation {
                effects.push(MonitorEffect::SetVolumeCursor {
                    client_id: order.client_id.clone(),
                    cursor: volume_cursor(candle),
                });
            }
        }
    }
    // Exits stay allowed while the data is stale; a stop or target fill already closed or resized
    // the position this step.
    let exiting = !closed && time_exit_due(position, observation, ctx.now);
    if exiting {
        effects.push(MonitorEffect::TimeExit);
    }
    // A position about to close, or quotes that are not trusted, start no cycle.
    if let Observation::Book { bid, .. } = observation
        && evaluate
        && !closed
        && !exiting
        && let Some(event) = state.check_event(*bid, position.is_some())
    {
        effects.push(event);
    }
    effects
}

/// The time exit is due when its time has arrived on the clock or on the closing candle, including
/// when it had already passed before the first monitoring step (FR-018).
fn time_exit_due(
    position: Option<&Position>,
    observation: &Observation,
    now: OffsetDateTime,
) -> bool {
    let Some(due) = position.and_then(|position| position.time_exit_at) else {
        return false;
    };
    let seen = match observation {
        Observation::Closed { candle } => now.max(candle.close_time),
        _ => now,
    };
    seen >= due
}

/// A closed Instance candle: the same evaluation, by the candle's full range (FR-018), then the
/// entry windows that end with this candle. The fills come first so what traded in the closing
/// candle is kept (EC-3.1).
pub fn on_close(
    state: &mut MonitorState,
    venue: &PaperVenue,
    close: &crate::exchange::types::Candle,
    ctx: &MonitorContext,
) -> Vec<MonitorEffect> {
    let mut effects = on_tick(
        state,
        venue,
        &Observation::Closed {
            candle: close.clone(),
        },
        ctx,
    );
    effects.extend(
        venue
            .open_orders()
            .filter(|order| order.purpose == OrderPurpose::Entry)
            .filter(|order| {
                order
                    .window_ends_at
                    .is_some_and(|ends| close.close_time >= ends)
            })
            .map(|order| MonitorEffect::CloseEntryWindow {
                client_id: order.client_id.clone(),
            }),
    );
    effects
}

/// The periodic check (at least every 60 s): the stop, and the target when there is one, exist,
/// cover exactly the position, and still conform (FR-018). Reports the first fault found.
pub fn on_supervise(
    state: &mut MonitorState,
    venue: &PaperVenue,
    position: Option<&Position>,
    ctx: &MonitorContext,
) -> Vec<MonitorEffect> {
    state.last_supervision_at = Some(ctx.now);
    let Some(position) = position.filter(|p| p.is_open()) else {
        return Vec::new();
    };
    if position.time_exit_at.is_some_and(|due| ctx.now >= due) {
        return vec![MonitorEffect::TimeExit];
    }
    let wanted = [
        (OrderPurpose::ProtectiveStop, true),
        (OrderPurpose::ProfitTarget, position.target_price.is_some()),
    ];
    for (purpose, required) in wanted {
        if !required {
            continue;
        }
        let found = match venue.open_orders().find(|o| o.purpose == purpose) {
            None => Some(ProtectionFound::Missing),
            Some(order) if order.remaining() != position.quantity => {
                Some(ProtectionFound::SizeMismatch)
            }
            Some(order) if !conforms(order, ctx.rules) => Some(ProtectionFound::Nonconforming),
            Some(_) => None,
        };
        if let Some(found) = found {
            return vec![MonitorEffect::CorrectProtection { found }];
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::{Candle, FeeSchedule, FeeSource};
    use crate::execution::order::{FillDraft, NewOrder, Order, OrderKind, OrderStatus, Origin};
    use crate::policy::input::OrderMethod;
    use time::macros::datetime;
    use uuid::Uuid;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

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
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn candle(low: &str, volume: &str, closed: bool) -> Candle {
        Candle {
            interval: crate::domain::interval::Interval::M5,
            open_time: T0,
            close_time: T0 + time::Duration::minutes(5),
            open: dec("100.5"),
            high: dec("101"),
            low: dec(low),
            close: dec("100.4"),
            volume: dec(volume),
            closed,
        }
    }

    fn venue_with(purpose: OrderPurpose, seed: u32) -> (PaperVenue, ClientOrderId) {
        let client_id =
            ClientOrderId::derive("i", &format!("d:{}", purpose.as_str()), purpose, seed);
        let order = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1),
                client_id: client_id.clone(),
                purpose,
                kind: OrderKind::Limit,
                entry_method: Some(OrderMethod::Limit),
                limit_price: Some(dec("100.20")),
                bound_price: Some(dec("100.50")),
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec("5"),
                origin: Origin::Decision {
                    cycle_id: Uuid::from_u128(1),
                    record_seq: 1,
                    record_hash: None,
                    evaluation_id: None,
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        let mut venue = PaperVenue::new(crate::execution::paper::FaultPlan::none());
        venue.place(order, &rules(), T0);
        (venue, client_id)
    }

    fn ctx(rules: &TradingRules) -> MonitorContext<'_> {
        MonitorContext {
            rules,
            costs: Costs {
                maker: dec("0.001"),
                taker: dec("0.001"),
                slippage: dec("0.001"),
            },
            now: T0,
            position: None,
            halted: false,
        }
    }

    #[test]
    fn a_candle_through_the_limit_fills_the_resting_entry_and_moves_the_cursor() {
        let (venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let observation = Observation::Forming {
            candle: candle("100.10", "20", false),
        };
        let effects = on_tick(&mut state, &venue, &observation, &ctx(&rules));
        assert_eq!(effects.len(), 2);
        assert!(matches!(
            &effects[0],
            MonitorEffect::ApplyFill { client_id: id, draft } if *id == client_id && draft.quantity == dec("2")
        ));
        assert_eq!(
            effects[1],
            MonitorEffect::SetVolumeCursor {
                client_id,
                cursor: (T0, dec("20")),
            }
        );
    }

    #[test]
    fn touching_the_limit_moves_the_cursor_but_fills_nothing() {
        let (venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Closed {
                candle: candle("100.20", "20", true),
            },
            &ctx(&rules),
        );
        assert_eq!(
            effects,
            vec![MonitorEffect::SetVolumeCursor {
                client_id,
                cursor: (T0, dec("20")),
            }]
        );
    }

    #[test]
    fn a_bare_book_update_evaluates_nothing() {
        let (venue, _) = venue_with(OrderPurpose::Entry, 0);
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Book {
                bid: dec("100.0"),
                ask: dec("100.1"),
                at: T0,
            },
            &ctx(&rules),
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn stale_data_skips_quotes_but_a_closed_candle_is_still_evaluated() {
        let (venue, _) = venue_with(OrderPurpose::Entry, 0);
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        state.stale = true;
        let forming = Observation::Forming {
            candle: candle("100.10", "20", false),
        };
        assert!(on_tick(&mut state, &venue, &forming, &ctx(&rules)).is_empty());
        let closed = Observation::Closed {
            candle: candle("100.10", "20", true),
        };
        assert!(
            on_tick(&mut state, &venue, &closed, &ctx(&rules))
                .iter()
                .any(|e| matches!(e, MonitorEffect::ApplyFill { .. }))
        );
    }

    #[test]
    fn a_loss_halt_cancels_the_resting_entry_instead_of_filling_it() {
        let rules = rules();
        let (venue, client_id) = venue_with(OrderPurpose::Entry, 1);
        let mut state = MonitorState::new(dec("0.01"));
        let halted = MonitorContext {
            halted: true,
            ..ctx(&rules)
        };

        // A candle through the limit would fill it; under a halt it is cancelled, never filled.
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Forming {
                candle: candle("90", "1000", false),
            },
            &halted,
        );

        assert_eq!(
            effects,
            vec![MonitorEffect::CancelEntryForHalt { client_id }]
        );
    }

    #[test]
    fn only_resting_entries_are_evaluated_here() {
        let (venue, _) = venue_with(OrderPurpose::ProfitTarget, 0);
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_close(
            &mut state,
            &venue,
            &candle("100.10", "20", true),
            &ctx(&rules),
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn a_terminal_order_is_not_evaluated() {
        let (mut venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        venue.cancel(&client_id, T0);
        assert_eq!(
            venue.lookup(&client_id).unwrap().status,
            OrderStatus::Cancelled
        );
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_close(
            &mut state,
            &venue,
            &candle("100.10", "20", true),
            &ctx(&rules),
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn the_window_ends_with_the_candle_that_closes_it_after_that_candles_fills() {
        let (mut venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        venue.order_mut(&client_id).unwrap().window_ends_at = Some(T0 + time::Duration::minutes(5));
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_close(
            &mut state,
            &venue,
            &candle("100.10", "20", true),
            &ctx(&rules),
        );
        let fill = effects
            .iter()
            .position(|e| matches!(e, MonitorEffect::ApplyFill { .. }))
            .expect("the closing candle fills first");
        let close = effects
            .iter()
            .position(|e| matches!(e, MonitorEffect::CloseEntryWindow { .. }))
            .expect("the window closes");
        assert!(fill < close);
    }

    #[test]
    fn a_candle_before_the_window_end_leaves_the_entry_resting() {
        let (mut venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        venue.order_mut(&client_id).unwrap().window_ends_at =
            Some(T0 + time::Duration::minutes(10));
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_close(
            &mut state,
            &venue,
            &candle("100.30", "20", true),
            &ctx(&rules),
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, MonitorEffect::CloseEntryWindow { .. }))
        );
    }

    fn position_of(quantity: &str, target: Option<&str>) -> Position {
        let (venue, client_id) = venue_with(OrderPurpose::Entry, 0);
        let order = venue.lookup(&client_id).unwrap().clone();
        let fill = crate::execution::order::Fill::from_draft(
            Uuid::from_u128(9),
            &order,
            &FillDraft {
                price: dec("100.20"),
                quantity: dec(quantity),
                liquidity: crate::execution::order::Liquidity::Maker,
                trigger: crate::execution::order::FillTrigger::ClosedCandle,
                gap_risk_quote: None,
            },
            dec("0.1"),
            "USDT",
            T0,
        );
        Position::open(
            Uuid::from_u128(2),
            order.order_id,
            &fill,
            dec("98"),
            target.map(dec),
            None,
        )
    }

    fn venue_covering(quantity: &str, with_target: bool) -> PaperVenue {
        let mut venue = PaperVenue::new(crate::execution::paper::FaultPlan::none());
        let rules = rules();
        for (purpose, kind, limit, stop, seed) in [
            (
                OrderPurpose::ProtectiveStop,
                OrderKind::StopMarket,
                None,
                Some(dec("98")),
                1,
            ),
            (
                OrderPurpose::ProfitTarget,
                OrderKind::Limit,
                Some(dec("104")),
                None,
                2,
            ),
        ] {
            if purpose == OrderPurpose::ProfitTarget && !with_target {
                continue;
            }
            let order = Order::new(
                NewOrder {
                    order_id: Uuid::from_u128(u128::from(seed) + 100),
                    client_id: ClientOrderId::derive(
                        "i",
                        &format!("p:{}", purpose.as_str()),
                        purpose,
                        seed,
                    ),
                    purpose,
                    kind,
                    entry_method: None,
                    limit_price: limit,
                    bound_price: None,
                    stop_price: stop,
                    reference_price: dec("100"),
                    quantity: dec(quantity),
                    origin: Origin::SystemRule {
                        rule: "place_protection".to_owned(),
                        entry_order_id: Uuid::from_u128(1),
                    },
                    oco_group: None,
                    window_ends_at: None,
                    reservation: Decimal::ZERO,
                },
                T0,
            );
            venue.place(order, &rules, T0);
        }
        venue
    }

    #[test]
    fn supervision_finds_a_missing_or_mis_sized_stop_and_leaves_a_sound_pair_alone() {
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let position = position_of("4", Some("104"));
        let sound = venue_covering("4", true);
        assert!(on_supervise(&mut state, &sound, Some(&position), &ctx(&rules)).is_empty());
        assert_eq!(state.last_supervision_at, Some(T0));

        let none = PaperVenue::new(crate::execution::paper::FaultPlan::none());
        assert_eq!(
            on_supervise(&mut state, &none, Some(&position), &ctx(&rules)),
            vec![MonitorEffect::CorrectProtection {
                found: ProtectionFound::Missing
            }]
        );
        let small = venue_covering("3", true);
        assert_eq!(
            on_supervise(&mut state, &small, Some(&position), &ctx(&rules)),
            vec![MonitorEffect::CorrectProtection {
                found: ProtectionFound::SizeMismatch
            }]
        );
        let no_target = venue_covering("4", false);
        assert_eq!(
            on_supervise(&mut state, &no_target, Some(&position), &ctx(&rules)),
            vec![MonitorEffect::CorrectProtection {
                found: ProtectionFound::Missing
            }]
        );
    }

    fn ctx_with<'a>(rules: &'a TradingRules, position: &'a Position) -> MonitorContext<'a> {
        MonitorContext {
            position: Some(position),
            ..ctx(rules)
        }
    }

    fn range(open: &str, high: &str, low: &str, volume: &str, closed: bool) -> Candle {
        Candle {
            open: dec(open),
            high: dec(high),
            ..candle(low, volume, closed)
        }
    }

    /// A pending partial-exit sell of `quantity`, as the exit story will place it.
    fn with_pending_exit(venue: &mut PaperVenue, quantity: &str) -> ClientOrderId {
        let client_id = ClientOrderId::derive("i", "exit", OrderPurpose::Exit, 7);
        let order = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(300),
                client_id: client_id.clone(),
                purpose: OrderPurpose::Exit,
                kind: OrderKind::Market,
                entry_method: None,
                limit_price: None,
                bound_price: None,
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec(quantity),
                origin: Origin::SystemRule {
                    rule: "exit".to_owned(),
                    entry_order_id: Uuid::from_u128(1),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        venue.place(order, &rules(), T0);
        client_id
    }

    #[test]
    fn a_candle_through_stop_and_target_yields_the_stop_alone_then_cancels_pending_exits() {
        let rules = rules();
        let position = position_of("4", Some("104"));
        let mut venue = venue_covering("4", true);
        let exit = with_pending_exit(&mut venue, "1");
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Closed {
                candle: range("100", "111", "94", "5000", true),
            },
            &ctx_with(&rules, &position),
        );
        assert!(matches!(
            &effects[0],
            MonitorEffect::ApplyExit { exit_type: ExitType::Stop, draft, .. } if draft.quantity == dec("4")
        ));
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                MonitorEffect::ApplyExit {
                    exit_type: ExitType::Target,
                    ..
                }
            )),
            "the target cannot fill beside the stop"
        );
        assert_eq!(
            effects[1],
            MonitorEffect::CancelOrder {
                client_id: exit,
                reason: "exceeds the held quantity"
            }
        );
    }

    #[test]
    fn a_target_fills_only_strictly_through_and_a_touch_moves_only_the_cursor() {
        let rules = rules();
        let position = position_of("4", Some("104"));
        let venue = venue_covering("4", true);
        let mut state = MonitorState::new(dec("0.03"));
        let touch = on_tick(
            &mut state,
            &venue,
            &Observation::Closed {
                candle: range("102", "104", "101", "1000", true),
            },
            &ctx_with(&rules, &position),
        );
        assert!(
            touch
                .iter()
                .all(|e| matches!(e, MonitorEffect::SetVolumeCursor { .. }))
        );
        let through = on_tick(
            &mut state,
            &venue,
            &Observation::Closed {
                candle: range("102", "104.5", "101", "1000", true),
            },
            &ctx_with(&rules, &position),
        );
        assert!(matches!(
            &through[0],
            MonitorEffect::ApplyExit { exit_type: ExitType::Target, draft, .. }
                if draft.price == dec("104") && draft.quantity == dec("4")
        ));
    }

    #[test]
    fn a_pending_exit_larger_than_the_position_is_cancelled_even_when_nothing_fills() {
        let rules = rules();
        let position = position_of("4", Some("104"));
        let mut venue = venue_covering("4", true);
        let exit = with_pending_exit(&mut venue, "5");
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Book {
                bid: dec("100"),
                ask: dec("100.1"),
                at: T0,
            },
            &ctx_with(&rules, &position),
        );
        assert_eq!(
            effects,
            vec![MonitorEffect::CancelOrder {
                client_id: exit,
                reason: "exceeds the held quantity"
            }]
        );
    }

    #[test]
    fn a_stop_is_never_evaluated_on_a_stale_quote_but_is_by_a_closed_candles_range() {
        let rules = rules();
        let position = position_of("4", Some("104"));
        let venue = venue_covering("4", true);
        let mut state = MonitorState::new(dec("0.03"));
        state.stale = true;
        let book = Observation::Book {
            bid: dec("90"),
            ask: dec("90.1"),
            at: T0,
        };
        assert!(on_tick(&mut state, &venue, &book, &ctx_with(&rules, &position)).is_empty());
        let closed = Observation::Closed {
            candle: range("100", "101", "94", "10", true),
        };
        assert!(matches!(
            on_tick(&mut state, &venue, &closed, &ctx_with(&rules, &position))[0],
            MonitorEffect::ApplyExit {
                exit_type: ExitType::Stop,
                ..
            }
        ));
    }

    #[test]
    fn the_time_exit_is_due_on_the_clock_or_the_closing_candle_even_when_stale() {
        let rules = rules();
        let mut position = position_of("4", None);
        position.time_exit_at = Some(T0 + time::Duration::minutes(5));
        let venue = venue_covering("4", false);
        let mut state = MonitorState::new(dec("0.03"));
        state.stale = true;
        let book = Observation::Book {
            bid: dec("100"),
            ask: dec("100.1"),
            at: T0,
        };
        assert!(on_tick(&mut state, &venue, &book, &ctx_with(&rules, &position)).is_empty());
        // The candle that closes at the exit time makes it due although the clock lags.
        let closing = Observation::Closed {
            candle: range("100", "101", "99.5", "10", true),
        };
        assert_eq!(
            on_tick(&mut state, &venue, &closing, &ctx_with(&rules, &position)),
            vec![MonitorEffect::TimeExit]
        );
        // Already past on the clock: due on the first quote.
        let late = MonitorContext {
            now: T0 + time::Duration::hours(2),
            position: Some(&position),
            ..ctx(&rules)
        };
        assert_eq!(
            on_tick(&mut state, &venue, &book, &late),
            vec![MonitorEffect::TimeExit]
        );
        assert_eq!(
            on_supervise(&mut state, &venue, Some(&position), &late),
            vec![MonitorEffect::TimeExit]
        );
    }

    #[test]
    fn a_stop_fill_replaces_the_time_exit_for_that_step() {
        let rules = rules();
        let mut position = position_of("4", None);
        position.time_exit_at = Some(T0);
        let venue = venue_covering("4", false);
        let mut state = MonitorState::new(dec("0.03"));
        let effects = on_tick(
            &mut state,
            &venue,
            &Observation::Book {
                bid: dec("97"),
                ask: dec("97.1"),
                at: T0,
            },
            &ctx_with(&rules, &position),
        );
        assert_eq!(effects.len(), 1);
        assert!(matches!(
            effects[0],
            MonitorEffect::ApplyExit {
                exit_type: ExitType::Stop,
                ..
            }
        ));
    }

    #[test]
    fn supervision_with_no_position_does_nothing() {
        let rules = rules();
        let mut state = MonitorState::new(dec("0.03"));
        let venue = venue_covering("4", true);
        assert!(on_supervise(&mut state, &venue, None, &ctx(&rules)).is_empty());
    }
}
