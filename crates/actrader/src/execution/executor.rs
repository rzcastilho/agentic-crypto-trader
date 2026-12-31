//! Turns an approved action into orders (contracts/execution.md, data-model.md §5).
//!
//! Pure: `decide` reads an [`ExecContext`] and returns the effects the task applies, or the
//! reason nothing happens. Ids come in as values (Constitution VI). Entries and the protection
//! rule are decided here, and so are the position actions of an approved exit or stop adjustment.

use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::Costs;
use super::account::PaperAccount;
use super::client_id::{IntentPurpose, IntentSpec};
use super::fill_model::{entry_bound, entry_limit, floor_to, immediate_market_entry, market_exit};
use super::order::{
    FillDraft, FillTrigger, Liquidity, NewOrder, Order, OrderKind, OrderPurpose, Origin,
};
use super::position::{Position, PositionSnapshot, RecordRef};
use crate::approval::request::RequestId;
use crate::exchange::types::TradingRules;
use crate::policy::approval::Approval;
use crate::policy::input::{Action, ActionType, OrderMethod, Phase};

/// Why the system itself acts without an agent (data-model.md §5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemRuleKind {
    PlaceProtection,
    ResizeProtection,
    ReplaceProtection,
    TimeExit,
    ForcedExit { reason: String },
    ConformAfterRuleChange,
}

/// Where an approved entry came from (feature 009, research R2). An entry that waited for the
/// Operator is bound to its request; the Executor then accepts only the re-check approval of the
/// request's cycle, never the first-pass one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryOrigin {
    /// Placed as soon as the Policy Engine passed it.
    Automatic,
    /// Placed after the Operator approved this Approval Request.
    ApprovalRequest(RequestId),
}

/// What the Executor accepts (data-model.md §5): an action bound to its Policy pass, or a rule of
/// the system acting on a position derived from one.
// Short-lived and passed boxed through the task's channel; boxing the fields would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum ExecutableAction {
    Approved {
        action: Action,
        approval: Approval,
        origin: EntryOrigin,
        cycle_id: Uuid,
        record_ref: RecordRef,
        time_exit_candles: Option<u32>,
        approving_close: OffsetDateTime,
    },
    SystemRule {
        rule: SystemRuleKind,
        position_id: Uuid,
    },
}

/// Why an action was refused outright (contracts/trail-entries-v4.md `REFUSAL_REASONS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefuseReason {
    NotBound,
    UnknownAction,
    Halted,
    /// The Operator killed the Instance: no entry is placed until it is resumed (feature 010).
    Killed,
}

/// Why an entry was refused outright; `Killed` is the kill switch's refusal (feature 010, R1).
pub type EntryRefused = RefuseReason;

impl RefuseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotBound => "not_bound",
            Self::UnknownAction => "unknown_action",
            Self::Halted => "halted",
            Self::Killed => "killed",
        }
    }
}

/// Why an action was discarded without an order (data-model.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardReason {
    PositionExists,
    NoPosition,
    ExceedsHeld,
    StopNotTighter,
    InsufficientCash,
    Nonconforming,
    /// A cancel names an entry order, and none is resting (feature 010).
    NoEntryOrder,
}

impl DiscardReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PositionExists => "position_exists",
            Self::NoPosition => "no_position",
            Self::ExceedsHeld => "exceeds_held",
            Self::StopNotTighter => "stop_not_tighter",
            Self::InsufficientCash => "insufficient_cash",
            Self::Nonconforming => "nonconforming",
            Self::NoEntryOrder => "no_entry_order",
        }
    }
}

/// Why `decide` produced no effects. A rejection changes no state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    Refused(RefuseReason),
    Discarded {
        reason: DiscardReason,
        requested: Option<Decimal>,
        held: Option<Decimal>,
    },
    /// The action kind has no execution rule yet.
    Unsupported,
}

impl Rejection {
    fn discarded(reason: DiscardReason) -> Self {
        Self::Discarded {
            reason,
            requested: None,
            held: None,
        }
    }
}

/// Ids the task draws from the injected generator and hands in as values.
#[derive(Debug, Clone, Copy)]
pub struct FreshIds {
    pub order: Uuid,
    /// The position an entry would open, or the target order of a protection pair.
    pub second: Uuid,
    /// The OCO group of a protection pair.
    pub group: Uuid,
}

/// Everything `decide` may read (contracts/execution.md).
pub struct ExecContext<'a> {
    pub instance: &'a str,
    pub account: &'a PaperAccount,
    pub position: Option<&'a Position>,
    /// An entry order is resting.
    pub pending_entry: bool,
    pub halted: bool,
    /// Best bid and ask now, when a book was seen.
    pub book: Option<(Decimal, Decimal)>,
    pub rules: &'a TradingRules,
    pub costs: Costs,
    /// The Instance candle interval.
    pub interval: Duration,
    pub now: OffsetDateTime,
    pub ids: FreshIds,
    /// The Operator killed the Instance: an entry is refused with [`RefuseReason::Killed`]
    /// before any order request is built (feature 010, research R1).
    pub killed: bool,
    /// How many exit orders (system, agent, Operator or kill) the position has had so far, rejected
    /// ones included: the next one's `exit_seq`, so each retried sale gets its own client id. A
    /// count of what the venue holds, so a restart derives it unchanged (data-model.md §5).
    pub sequence: u32,
    /// The stored id of the Operator Action that causes an Operator close or a kill sale (§5);
    /// `None` for everything else.
    pub cause: Option<Uuid>,
}

/// What the task applies: the orders to place, in this order, record-before-act each.
#[derive(Debug, Clone)]
pub enum Effect {
    /// Place the entry; when `immediate_fill` is set it is applied at once (`market` entry).
    PlaceEntry {
        order: Box<Order>,
        immediate_fill: Option<FillDraft>,
        plan: EntryPlan,
        intent: IntentSpec,
    },
    /// Place the stop and, beside it, the target as one-cancels-other partners (FR-016, FR-019).
    PlaceProtection {
        stop: Box<Order>,
        target: Option<Box<Order>>,
        stop_intent: IntentSpec,
        target_intent: Option<IntentSpec>,
    },
    /// Sell the whole position at market, filled at once (FR-017).
    ForcedExit {
        order: Box<Order>,
        fill: FillDraft,
        intent: IntentSpec,
    },
    /// Sell the whole position at market because its time exit has arrived (FR-018).
    TimeExit {
        order: Box<Order>,
        fill: FillDraft,
        intent: IntentSpec,
    },
    /// Replace the resting stop with one at `stop_price` for the same quantity (FR-020).
    TightenStop {
        stop_price: Decimal,
        decision_ref: RecordRef,
    },
    /// The Operator closes the position (all of it, or what remains) at market (feature 010).
    ManualExit {
        order: Box<Order>,
        fill: FillDraft,
        decision_ref: RecordRef,
        intent: IntentSpec,
    },
    /// The kill switch sells what remains of the position at market (feature 010).
    KillSell {
        order: Box<Order>,
        fill: FillDraft,
        decision_ref: RecordRef,
        intent: IntentSpec,
    },
    /// Cancel every resting entry order; a filled part stays held and protected (feature 010).
    CancelEntryRemainder { decision_ref: RecordRef },
    /// Put the stop at `stop_price` and the target at `target_price` back in force after a
    /// failed sale, for the quantity still held (feature 010).
    ReplaceProtection {
        stop_price: Decimal,
        target_price: Option<Decimal>,
        decision_ref: RecordRef,
    },
    /// Sell what the Strategist approved, all or part of the position, at market (FR-020).
    AgentExit {
        order: Box<Order>,
        fill: FillDraft,
        decision_ref: RecordRef,
        intent: IntentSpec,
    },
}

/// What a first entry fill opens (data-model.md §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPlan {
    pub position_id: Uuid,
    pub stop_price: Decimal,
    pub target_price: Option<Decimal>,
    pub time_exit_at: Option<OffsetDateTime>,
    pub decision_ref: RecordRef,
}

/// Validates `action` and returns its effects (data-model.md §5, steps in that order).
pub fn decide(action: &ExecutableAction, ctx: &ExecContext) -> Result<Vec<Effect>, Rejection> {
    match action {
        ExecutableAction::Approved {
            action,
            approval,
            origin,
            cycle_id,
            record_ref,
            time_exit_candles,
            approving_close,
        } => {
            // An entry that waited for the Operator needs the approval its re-check issued:
            // phase `re_check_on_approval`, evaluation `<cycle>:<n>` with n >= 1. The first-pass
            // approval of the same cycle and action never places it (research R2).
            if matches!(origin, EntryOrigin::ApprovalRequest(_)) && !is_re_check_approval(approval)
            {
                return Err(Rejection::Refused(RefuseReason::NotBound));
            }
            decide_approved(
                action,
                approval,
                *cycle_id,
                record_ref,
                *time_exit_candles,
                *approving_close,
                ctx,
            )
        }
        ExecutableAction::SystemRule {
            rule:
                SystemRuleKind::PlaceProtection
                | SystemRuleKind::ResizeProtection
                | SystemRuleKind::ReplaceProtection
                | SystemRuleKind::ConformAfterRuleChange,
            ..
        } => place_protection(ctx),
        ExecutableAction::SystemRule {
            rule: SystemRuleKind::ForcedExit { .. },
            ..
        } => market_sale(ctx, OrderPurpose::ForcedExit, "forced_exit").map(
            |(order, fill, intent)| {
                vec![Effect::ForcedExit {
                    order,
                    fill,
                    intent,
                }]
            },
        ),
        ExecutableAction::SystemRule {
            rule: SystemRuleKind::TimeExit,
            ..
        } => market_sale(ctx, OrderPurpose::Exit, "time_exit").map(|(order, fill, intent)| {
            vec![Effect::TimeExit {
                order,
                fill,
                intent,
            }]
        }),
    }
}

/// Whether `approval` was issued for a re-check evaluation, not for the first pass.
fn is_re_check_approval(approval: &Approval) -> bool {
    approval.phase() == Phase::ReCheckOnApproval
        && approval.evaluation_id() != format!("{}:0", approval.cycle_id())
}

fn decide_approved(
    action: &Action,
    approval: &Approval,
    cycle_id: Uuid,
    record_ref: &RecordRef,
    time_exit_candles: Option<u32>,
    approving_close: OffsetDateTime,
    ctx: &ExecContext,
) -> Result<Vec<Effect>, Rejection> {
    // 1. The approval is for this action in this cycle.
    if matches!(action.action_type, ActionType::Unknown(_)) {
        return Err(Rejection::Refused(RefuseReason::UnknownAction));
    }
    approval
        .accepts(action, cycle_id)
        .map_err(|_| Rejection::Refused(RefuseReason::NotBound))?;
    if action.action_type != ActionType::Entry {
        return decide_position_action(action, approval, cycle_id, record_ref, ctx);
    }
    // 1b. Killed: no entry, however it was approved (feature 010, research R1).
    if ctx.killed {
        return Err(Rejection::Refused(RefuseReason::Killed));
    }
    // 2. Entries stop at any halt, even with an approval granted earlier in the cycle (FR-026).
    if ctx.halted {
        return Err(Rejection::Refused(RefuseReason::Halted));
    }
    // 3. One position per Instance (FR-005).
    if ctx.position.is_some_and(Position::is_open) || ctx.pending_entry {
        return Err(Rejection::discarded(DiscardReason::PositionExists));
    }
    // 8. Conform to the rules and check the cash (FR-006, FR-007, FR-025).
    let (Some(reference), Some(tolerance), Some(approved_quantity), Some(method), Some(stop)) = (
        action.reference_price,
        action.tolerance,
        action.quantity,
        action.method,
        action.stop_price,
    ) else {
        return Err(Rejection::discarded(DiscardReason::Nonconforming));
    };
    let rules = ctx.rules;
    let bound = entry_bound(reference, tolerance, rules);
    let ask = ctx.book.map(|(_, ask)| ask);
    // Without a book the order rests at the bound, which no fill can exceed.
    let limit = ask.map_or(bound, |ask| entry_limit(method, ask, bound, rules));
    let quantity = floor_to(approved_quantity, rules.quantity_increment);
    if quantity < rules.min_order_size
        || quantity > rules.max_order_size
        || quantity * limit < rules.min_order_value
    {
        return Err(Rejection::Discarded {
            reason: DiscardReason::Nonconforming,
            requested: Some(approved_quantity),
            held: None,
        });
    }
    let rate = match method {
        OrderMethod::Limit => ctx.costs.maker,
        OrderMethod::Market => ctx.costs.taker,
    };
    let reservation = quantity * limit * (Decimal::ONE + rate);
    if reservation > ctx.account.cash_free {
        return Err(Rejection::Discarded {
            reason: DiscardReason::InsufficientCash,
            requested: Some(reservation),
            held: Some(ctx.account.cash_free),
        });
    }
    let immediate_fill = match (method, ask) {
        (OrderMethod::Market, Some(ask)) => immediate_market_entry(ask, bound, &ctx.costs, rules)
            .map(|price| FillDraft {
                price,
                quantity,
                liquidity: Liquidity::Taker,
                trigger: FillTrigger::Immediate,
                gap_risk_quote: None,
            }),
        _ => None,
    };
    // The cause is the cycle's Decision Record, stored before this order is requested.
    let intent = IntentSpec::new(IntentPurpose::Entry, cycle_id.to_string(), 0, cycle_id);
    let client_id = intent.client_id(ctx.instance);
    let order = Order::new(
        NewOrder {
            order_id: ctx.ids.order,
            client_id,
            purpose: OrderPurpose::Entry,
            kind: OrderKind::Limit,
            entry_method: Some(method),
            limit_price: Some(limit),
            bound_price: Some(bound),
            stop_price: None,
            reference_price: reference,
            quantity,
            origin: Origin::Decision {
                cycle_id,
                record_seq: record_ref.record_seq,
                record_hash: None,
                evaluation_id: Some(approval.evaluation_id().to_owned()),
            },
            oco_group: None,
            // The close of the next Instance candle (FR-015).
            window_ends_at: Some(approving_close + ctx.interval),
            reservation,
        },
        ctx.now,
    );
    let plan = EntryPlan {
        position_id: ctx.ids.second,
        stop_price: stop,
        target_price: action.target_price,
        time_exit_at: time_exit_candles.map(|n| approving_close + ctx.interval * n),
        decision_ref: record_ref.clone(),
    };
    Ok(vec![Effect::PlaceEntry {
        order: Box::new(order),
        immediate_fill,
        plan,
        intent,
    }])
}

/// What the cycle runner may decide before the Policy Engine runs, from the published position
/// snapshot alone: data-model.md §5 checks 3, 5, 6 and 7 as far as the snapshot reaches. A stop
/// that is not below the bid needs the live book and is left to [`decide`]. `None` lets the action
/// go on to the Policy Engine.
pub fn pre_policy_discard(
    action: &Action,
    snapshot: &PositionSnapshot,
) -> Option<(DiscardReason, Option<Decimal>, Option<Decimal>)> {
    let held = snapshot.position.as_ref();
    match &action.action_type {
        ActionType::Entry => (held.is_some() || snapshot.pending_entry).then_some((
            DiscardReason::PositionExists,
            None,
            None,
        )),
        ActionType::PartialExit | ActionType::FullExit | ActionType::StopAdjust => {
            let Some(held) = held else {
                return Some((DiscardReason::NoPosition, None, None));
            };
            match action.action_type {
                ActionType::StopAdjust => action
                    .stop_price
                    .is_some_and(|stop| stop <= held.stop_price)
                    .then_some((DiscardReason::StopNotTighter, None, None)),
                _ => action
                    .quantity
                    .filter(|q| *q > held.quantity)
                    .map(|requested| {
                        (
                            DiscardReason::ExceedsHeld,
                            Some(requested),
                            Some(held.quantity),
                        )
                    }),
            }
        }
        // Operator and kill-switch actions are decided by the control desk, never by a cycle.
        ActionType::ManualClose
        | ActionType::CancelEntry
        | ActionType::TightenStop
        | ActionType::KillCancel
        | ActionType::KillSell
        | ActionType::RestoreProtection
        | ActionType::Unknown(_) => None,
    }
}

/// An approved exit or stop adjustment (FR-020, FR-021). Position actions are allowed while
/// halted: they only reduce risk. A mismatch is discarded with what was asked and what is held,
/// never clipped to fit.
fn decide_position_action(
    action: &Action,
    approval: &Approval,
    cycle_id: Uuid,
    record_ref: &RecordRef,
    ctx: &ExecContext,
) -> Result<Vec<Effect>, Rejection> {
    // Cancelling an entry needs a resting order, not a position (feature 010).
    if matches!(
        action.action_type,
        ActionType::CancelEntry | ActionType::KillCancel
    ) {
        return if ctx.pending_entry {
            Ok(vec![Effect::CancelEntryRemainder {
                decision_ref: record_ref.clone(),
            }])
        } else {
            Err(Rejection::discarded(DiscardReason::NoEntryOrder))
        };
    }
    // 5. Something to manage.
    let Some(position) = ctx.position.filter(|p| p.is_open()) else {
        return Err(Rejection::discarded(DiscardReason::NoPosition));
    };
    let rules = ctx.rules;
    if action.action_type == ActionType::RestoreProtection {
        // Re-protection is for what is still held, never more (data-model.md §10).
        let (Some(stop_price), Some(quantity)) = (action.stop_price, action.quantity) else {
            return Err(Rejection::discarded(DiscardReason::Nonconforming));
        };
        if quantity > position.quantity {
            return Err(Rejection::Discarded {
                reason: DiscardReason::ExceedsHeld,
                requested: Some(quantity),
                held: Some(position.quantity),
            });
        }
        return Ok(vec![Effect::ReplaceProtection {
            stop_price: floor_to(stop_price, rules.price_increment),
            target_price: action
                .target_price
                .map(|price| floor_to(price, rules.price_increment)),
            decision_ref: record_ref.clone(),
        }]);
    }
    if matches!(
        action.action_type,
        ActionType::StopAdjust | ActionType::TightenStop
    ) {
        // 7. Only tighter, and only below the bid, or the stop would fire at once (RP-3.4).
        let Some(requested) = action.stop_price else {
            return Err(Rejection::discarded(DiscardReason::Nonconforming));
        };
        let stop_price = floor_to(requested, rules.price_increment);
        let at_or_above_bid = ctx.book.is_some_and(|(bid, _)| stop_price >= bid);
        if stop_price <= position.stop_price || at_or_above_bid {
            return Err(Rejection::discarded(DiscardReason::StopNotTighter));
        }
        return Ok(vec![Effect::TightenStop {
            stop_price,
            decision_ref: record_ref.clone(),
        }]);
    }
    // 6. Never more than is held and not already promised to another sell.
    let available = ctx.account.base_available().min(position.quantity);
    let full = matches!(
        action.action_type,
        ActionType::FullExit | ActionType::ManualClose | ActionType::KillSell
    );
    let requested = if full {
        action.quantity.unwrap_or(position.quantity)
    } else {
        let Some(quantity) = action.quantity else {
            return Err(Rejection::discarded(DiscardReason::Nonconforming));
        };
        quantity
    };
    if requested > available
        || (action.action_type == ActionType::FullExit && position.quantity > available)
    {
        return Err(Rejection::Discarded {
            reason: DiscardReason::ExceedsHeld,
            requested: Some(requested),
            held: Some(available),
        });
    }
    // 8. A partial exit conforms to the rules; a full exit sells exactly what is held.
    let quantity = if action.action_type == ActionType::FullExit {
        position.quantity
    } else if full {
        // An Operator or kill sale names what remains; it sells exactly that, dust included.
        requested
    } else {
        floor_to(requested, rules.quantity_increment)
    };
    let reference = ctx.book.map_or(position.stop_price, |(bid, _)| bid);
    if !full && (quantity < rules.min_order_size || quantity * reference < rules.min_order_value) {
        return Err(Rejection::Discarded {
            reason: DiscardReason::Nonconforming,
            requested: Some(requested),
            held: Some(available),
        });
    }
    let fill = market_exit(quantity, reference, &ctx.costs, rules);
    // An Operator close or a kill sale is caused by its Operator Action, an agent exit by the
    // cycle's Decision Record; `sequence` tells a retried sale from the first (data-model.md §5).
    let operator = ctx.cause.unwrap_or(cycle_id);
    let intent = match action.action_type {
        ActionType::ManualClose => IntentSpec::new(
            IntentPurpose::ManualClose,
            operator.to_string(),
            ctx.sequence,
            operator,
        ),
        ActionType::KillSell => IntentSpec::new(
            IntentPurpose::KillFlatten,
            operator.to_string(),
            ctx.sequence,
            operator,
        ),
        _ => IntentSpec::new(
            IntentPurpose::Exit,
            cycle_id.to_string(),
            ctx.sequence,
            cycle_id,
        ),
    };
    let order = Order::new(
        NewOrder {
            order_id: ctx.ids.order,
            client_id: intent.client_id(ctx.instance),
            purpose: OrderPurpose::Exit,
            kind: OrderKind::Market,
            entry_method: None,
            limit_price: None,
            bound_price: None,
            stop_price: None,
            reference_price: reference,
            quantity,
            origin: Origin::Decision {
                cycle_id,
                record_seq: record_ref.record_seq,
                record_hash: None,
                evaluation_id: Some(approval.evaluation_id().to_owned()),
            },
            oco_group: None,
            window_ends_at: None,
            reservation: Decimal::ZERO,
        },
        ctx.now,
    );
    let (order, decision_ref) = (Box::new(order), record_ref.clone());
    Ok(vec![match action.action_type {
        ActionType::ManualClose => Effect::ManualExit {
            order,
            fill,
            decision_ref,
            intent,
        },
        ActionType::KillSell => Effect::KillSell {
            order,
            fill,
            decision_ref,
            intent,
        },
        _ => Effect::AgentExit {
            order,
            fill,
            decision_ref,
            intent,
        },
    }])
}

/// The stop for the whole position quantity and the target beside it (FR-016, FR-019). The ids
/// use the position's protection generation as `seq`, so a retried request is the same order.
fn place_protection(ctx: &ExecContext) -> Result<Vec<Effect>, Rejection> {
    let Some(position) = ctx.position.filter(|p| p.is_open()) else {
        return Err(Rejection::discarded(DiscardReason::NoPosition));
    };
    let digest = position.position_id.to_string();
    let origin = Origin::SystemRule {
        rule: "place_protection".to_owned(),
        entry_order_id: position.entry_order_id,
    };
    let group = position.target_price.map(|_| ctx.ids.group);
    // The first stop of a position is a placement; every later generation replaces (amends) it.
    let stop_intent = IntentSpec::new(
        if position.protection_generation == 0 {
            IntentPurpose::StopPlace
        } else {
            IntentPurpose::StopAmend
        },
        format!("{digest}:{}", position.protection_generation),
        position.protection_generation,
        position.entry_order_id,
    );
    let target_intent = IntentSpec::new(
        stop_intent.purpose,
        format!("{digest}:{}:target", position.protection_generation),
        position.protection_generation,
        position.entry_order_id,
    );
    let build = |purpose, kind, id, limit, stop, reference| {
        let intent = if purpose == OrderPurpose::ProfitTarget {
            &target_intent
        } else {
            &stop_intent
        };
        Order::new(
            NewOrder {
                order_id: id,
                client_id: intent.client_id(ctx.instance),
                purpose,
                kind,
                entry_method: None,
                limit_price: limit,
                bound_price: None,
                stop_price: stop,
                reference_price: reference,
                quantity: position.quantity,
                origin: origin.clone(),
                oco_group: group,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            ctx.now,
        )
    };
    // Prices are conformed to the pair's increment: a replacement after a rules change, or the
    // corrected retry of a rejected stop, goes out in a form the venue accepts (FR-025).
    let stop_price = floor_to(position.stop_price, ctx.rules.price_increment);
    let stop = build(
        OrderPurpose::ProtectiveStop,
        OrderKind::StopMarket,
        ctx.ids.order,
        None,
        Some(stop_price),
        stop_price,
    );
    let target = position.target_price.map(|price| {
        let price = floor_to(price, ctx.rules.price_increment);
        Box::new(build(
            OrderPurpose::ProfitTarget,
            OrderKind::Limit,
            ctx.ids.second,
            Some(price),
            None,
            price,
        ))
    });
    let target_intent = target.is_some().then_some(target_intent);
    Ok(vec![Effect::PlaceProtection {
        stop: Box::new(stop),
        target,
        stop_intent,
        target_intent,
    }])
}

/// The market sale of the whole position when protection cannot be established (FR-017): at the
/// bid less slippage, at the taker rate, filled at once.
/// A market sale of the whole position at the bid less slippage, filled at once: the forced exit
/// and the time exit differ only in purpose and the rule they record.
fn market_sale(
    ctx: &ExecContext,
    purpose: OrderPurpose,
    rule: &str,
) -> Result<(Box<Order>, FillDraft, IntentSpec), Rejection> {
    let Some(position) = ctx.position.filter(|p| p.is_open()) else {
        return Err(Rejection::discarded(DiscardReason::NoPosition));
    };
    let reference = ctx.book.map_or(position.stop_price, |(bid, _)| bid);
    let fill = market_exit(position.quantity, reference, &ctx.costs, ctx.rules);
    // `position_id:exit_seq`: the system's own exit of this position (data-model.md §5).
    let intent = IntentSpec::new(
        IntentPurpose::Exit,
        format!("{}:{}", position.position_id, ctx.sequence),
        ctx.sequence,
        position.entry_order_id,
    );
    let order = Order::new(
        NewOrder {
            order_id: ctx.ids.order,
            client_id: intent.client_id(ctx.instance),
            purpose,
            kind: OrderKind::Market,
            entry_method: None,
            limit_price: None,
            bound_price: None,
            stop_price: None,
            reference_price: reference,
            quantity: position.quantity,
            origin: Origin::SystemRule {
                rule: rule.to_owned(),
                entry_order_id: position.entry_order_id,
            },
            oco_group: None,
            window_ends_at: None,
            reservation: Decimal::ZERO,
        },
        ctx.now,
    );
    Ok((Box::new(order), fill, intent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::{FeeSchedule, FeeSource};
    use time::macros::datetime;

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
                taker: dec("0.002"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn entry(method: OrderMethod, quantity: &str) -> Action {
        Action {
            action_type: ActionType::Entry,
            method: Some(method),
            reference_price: Some(dec("100")),
            stop_price: Some(dec("95")),
            target_price: Some(dec("110")),
            tolerance: Some(dec("0.005")),
            quantity: Some(dec(quantity)),
            proposal_figures: None,
        }
    }

    fn approval_for(action: &Action, cycle: Uuid) -> Approval {
        Approval::for_test(cycle, action)
    }

    fn approved(action: Action, cycle: Uuid) -> ExecutableAction {
        ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            approval: approval_for(&action, cycle),
            action,
            cycle_id: cycle,
            record_ref: RecordRef {
                cycle_id: cycle,
                record_seq: 7,
            },
            time_exit_candles: Some(12),
            approving_close: T0,
        }
    }

    struct Fixture {
        account: PaperAccount,
        rules: TradingRules,
        position: Option<Position>,
        pending_entry: bool,
        halted: bool,
        book: Option<(Decimal, Decimal)>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                account: PaperAccount::new("USDT", "BTC", dec("1000")),
                rules: rules(),
                position: None,
                pending_entry: false,
                halted: false,
                book: Some((dec("100.1"), dec("100.2"))),
            }
        }

        fn decide(&self, action: &ExecutableAction) -> Result<Vec<Effect>, Rejection> {
            let ctx = ExecContext {
                instance: "instance",
                account: &self.account,
                position: self.position.as_ref(),
                pending_entry: self.pending_entry,
                halted: self.halted,
                book: self.book,
                rules: &self.rules,
                costs: Costs {
                    maker: self.rules.fees.maker,
                    taker: self.rules.fees.taker,
                    slippage: dec("0.001"),
                },
                interval: Duration::minutes(5),
                now: T0,
                killed: false,
                sequence: 0,
                cause: None,
                ids: FreshIds {
                    order: Uuid::from_u128(10),
                    second: Uuid::from_u128(11),
                    group: Uuid::from_u128(12),
                },
            };
            decide(action, &ctx)
        }
    }

    fn placed(effects: Vec<Effect>) -> (Order, Option<FillDraft>, EntryPlan) {
        match effects.into_iter().next() {
            Some(Effect::PlaceEntry {
                order,
                immediate_fill,
                plan,
                ..
            }) => (*order, immediate_fill, plan),
            other => panic!("expected an entry, got {other:?}"),
        }
    }

    #[test]
    fn a_limit_entry_becomes_a_resting_limit_buy_within_the_bound() {
        let cycle = Uuid::from_u128(1);
        let action = approved(entry(OrderMethod::Limit, "1.2345"), cycle);
        let (order, immediate, plan) = placed(Fixture::new().decide(&action).unwrap());
        assert_eq!(order.limit_price, Some(dec("100.20")));
        assert_eq!(order.bound_price, Some(dec("100.50")));
        assert!(order.limit_price <= order.bound_price);
        assert_eq!(order.quantity, dec("1.234"));
        assert_eq!(order.reference_price, dec("100"));
        // 1.234 × 100.20 = 123.6468, plus the maker fee of 0.1 %
        assert_eq!(order.reservation, dec("123.7704468"));
        assert_eq!(order.window_ends_at, Some(T0 + Duration::minutes(5)));
        assert_eq!(immediate, None);
        assert_eq!(plan.stop_price, dec("95"));
        assert_eq!(plan.target_price, Some(dec("110")));
        assert_eq!(plan.time_exit_at, Some(T0 + Duration::minutes(5) * 12));
    }

    #[test]
    fn a_market_entry_with_the_ask_inside_the_bound_fills_at_once_at_the_taker_rate() {
        let action = approved(entry(OrderMethod::Market, "1"), Uuid::from_u128(1));
        let (order, immediate, _) = placed(Fixture::new().decide(&action).unwrap());
        assert_eq!(order.limit_price, Some(dec("100.50")));
        let fill = immediate.expect("an immediate fill");
        assert_eq!(fill.price, dec("100.30"));
        assert_eq!(fill.quantity, dec("1"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
        // reservation uses the taker rate: 1 × 100.50 × 1.002
        assert_eq!(order.reservation, dec("100.701"));
    }

    #[test]
    fn a_market_entry_with_the_ask_above_the_bound_rests_at_the_bound() {
        let mut fixture = Fixture::new();
        fixture.book = Some((dec("100.5"), dec("100.6")));
        let action = approved(entry(OrderMethod::Market, "1"), Uuid::from_u128(1));
        let (order, immediate, _) = placed(fixture.decide(&action).unwrap());
        assert_eq!(order.limit_price, Some(dec("100.50")));
        assert_eq!(immediate, None);
    }

    #[test]
    fn the_client_id_is_deterministic_per_cycle_and_action() {
        let fixture = Fixture::new();
        let cycle = Uuid::from_u128(1);
        let a = placed(
            fixture
                .decide(&approved(entry(OrderMethod::Limit, "1"), cycle))
                .unwrap(),
        )
        .0;
        let b = placed(
            fixture
                .decide(&approved(entry(OrderMethod::Limit, "1"), cycle))
                .unwrap(),
        )
        .0;
        let c = placed(
            fixture
                .decide(&approved(
                    entry(OrderMethod::Limit, "1"),
                    Uuid::from_u128(2),
                ))
                .unwrap(),
        )
        .0;
        assert_eq!(a.client_id, b.client_id);
        assert_ne!(a.client_id, c.client_id);
    }

    #[test]
    fn an_approval_bound_to_another_action_or_cycle_is_refused() {
        let fixture = Fixture::new();
        let cycle = Uuid::from_u128(1);
        let ExecutableAction::Approved {
            approval,
            record_ref,
            approving_close,
            ..
        } = approved(entry(OrderMethod::Limit, "1"), cycle)
        else {
            unreachable!()
        };
        // The approval of a different action.
        let other = ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            action: entry(OrderMethod::Limit, "2"),
            approval: approval.clone(),
            cycle_id: cycle,
            record_ref: record_ref.clone(),
            time_exit_candles: None,
            approving_close,
        };
        assert_eq!(
            fixture.decide(&other).unwrap_err(),
            Rejection::Refused(RefuseReason::NotBound)
        );
        // The same action in a later cycle.
        let later = ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            action: entry(OrderMethod::Limit, "1"),
            approval,
            cycle_id: Uuid::from_u128(2),
            record_ref,
            time_exit_candles: None,
            approving_close,
        };
        assert_eq!(
            fixture.decide(&later).unwrap_err(),
            Rejection::Refused(RefuseReason::NotBound)
        );
    }

    #[test]
    fn an_unknown_action_type_is_refused() {
        let cycle = Uuid::from_u128(1);
        let mut action = entry(OrderMethod::Limit, "1");
        action.action_type = ActionType::Unknown("moon_shot".to_owned());
        let executable = approved(action, cycle);
        assert_eq!(
            Fixture::new().decide(&executable).unwrap_err(),
            Rejection::Refused(RefuseReason::UnknownAction)
        );
    }

    #[test]
    fn an_entry_while_halted_is_refused_even_with_an_approval() {
        let mut fixture = Fixture::new();
        fixture.halted = true;
        let action = approved(entry(OrderMethod::Limit, "1"), Uuid::from_u128(1));
        assert_eq!(
            fixture.decide(&action).unwrap_err(),
            Rejection::Refused(RefuseReason::Halted)
        );
    }

    #[test]
    fn an_entry_with_a_pending_entry_or_a_position_is_discarded() {
        let action = approved(entry(OrderMethod::Limit, "1"), Uuid::from_u128(1));
        let mut pending = Fixture::new();
        pending.pending_entry = true;
        assert_eq!(
            pending.decide(&action).unwrap_err(),
            Rejection::discarded(DiscardReason::PositionExists)
        );
    }

    #[test]
    fn an_entry_the_cash_cannot_cover_is_discarded_without_an_order() {
        let mut fixture = Fixture::new();
        fixture.account = PaperAccount::new("USDT", "BTC", dec("50"));
        let action = approved(entry(OrderMethod::Limit, "1"), Uuid::from_u128(1));
        match fixture.decide(&action).unwrap_err() {
            Rejection::Discarded { reason, held, .. } => {
                assert_eq!(reason, DiscardReason::InsufficientCash);
                assert_eq!(held, Some(dec("50")));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_nonconforming_entry_conforms_once_the_rules_are_refreshed() {
        let mut fixture = Fixture::new();
        // The cached minimum value is stale: 0.05 × 100.20 = 5.01 is below 10.
        let action = approved(entry(OrderMethod::Limit, "0.05"), Uuid::from_u128(1));
        match fixture.decide(&action).unwrap_err() {
            Rejection::Discarded { reason, .. } => {
                assert_eq!(reason, DiscardReason::Nonconforming)
            }
            other => panic!("unexpected {other:?}"),
        }
        fixture.rules.min_order_value = dec("5");
        let (order, _, _) = placed(fixture.decide(&action).unwrap());
        assert_eq!(order.quantity, dec("0.05"));
    }

    #[test]
    fn protection_covers_the_full_position_with_the_stop_and_the_target_as_one_group() {
        let mut fixture = Fixture::new();
        let entry_order = placed(
            fixture
                .decide(&approved(
                    entry(OrderMethod::Limit, "1"),
                    Uuid::from_u128(1),
                ))
                .unwrap(),
        )
        .0;
        let fill = crate::execution::order::Fill::from_draft(
            Uuid::from_u128(50),
            &entry_order,
            &FillDraft {
                price: dec("100.20"),
                quantity: dec("0.4"),
                liquidity: Liquidity::Maker,
                trigger: FillTrigger::ClosedCandle,
                gap_risk_quote: None,
            },
            dec("0.04008"),
            "USDT",
            T0,
        );
        fixture.position = Some(Position::open(
            Uuid::from_u128(11),
            entry_order.order_id,
            &fill,
            dec("95"),
            Some(dec("110")),
            None,
        ));
        let rule = ExecutableAction::SystemRule {
            rule: SystemRuleKind::PlaceProtection,
            position_id: Uuid::from_u128(11),
        };
        let effects = fixture.decide(&rule).unwrap();
        let Some(Effect::PlaceProtection { stop, target, .. }) = effects.into_iter().next() else {
            panic!("expected protection");
        };
        let target = target.expect("the proposal has a target");
        assert_eq!(stop.quantity, dec("0.4"));
        assert_eq!(target.quantity, dec("0.4"));
        assert_eq!(stop.stop_price, Some(dec("95")));
        assert_eq!(target.limit_price, Some(dec("110")));
        assert_eq!(stop.oco_group, target.oco_group);
        assert!(stop.oco_group.is_some());
        assert_ne!(stop.client_id, target.client_id);
        assert!(matches!(stop.origin, Origin::SystemRule { .. }));
    }

    #[test]
    fn protection_without_a_position_is_discarded() {
        let rule = ExecutableAction::SystemRule {
            rule: SystemRuleKind::PlaceProtection,
            position_id: Uuid::from_u128(11),
        };
        assert_eq!(
            Fixture::new().decide(&rule).unwrap_err(),
            Rejection::discarded(DiscardReason::NoPosition)
        );
    }
    fn open_position(fixture: &mut Fixture, quantity: &str, generation: u32) {
        fixture.position = None;
        let entry_order = placed(
            fixture
                .decide(&approved(
                    entry(OrderMethod::Limit, "1"),
                    Uuid::from_u128(1),
                ))
                .unwrap(),
        )
        .0;
        let fill = crate::execution::order::Fill::from_draft(
            Uuid::from_u128(50),
            &entry_order,
            &FillDraft {
                price: dec("100.20"),
                quantity: dec(quantity),
                liquidity: Liquidity::Maker,
                trigger: FillTrigger::ClosedCandle,
                gap_risk_quote: None,
            },
            dec("0.04"),
            "USDT",
            T0,
        );
        let mut position = Position::open(
            Uuid::from_u128(11),
            entry_order.order_id,
            &fill,
            dec("95"),
            Some(dec("110")),
            None,
        );
        position.protection_generation = generation;
        fixture.position = Some(position);
    }

    #[test]
    fn resizing_protection_covers_the_new_quantity_under_the_next_generation_ids() {
        let mut fixture = Fixture::new();
        open_position(&mut fixture, "0.4", 0);
        let first = fixture
            .decide(&ExecutableAction::SystemRule {
                rule: SystemRuleKind::PlaceProtection,
                position_id: Uuid::from_u128(11),
            })
            .unwrap();
        open_position(&mut fixture, "0.7", 1);
        let resize = ExecutableAction::SystemRule {
            rule: SystemRuleKind::ResizeProtection,
            position_id: Uuid::from_u128(11),
        };
        let (
            Some(Effect::PlaceProtection { stop, target, .. }),
            Some(Effect::PlaceProtection { stop: before, .. }),
        ) = (
            fixture.decide(&resize).unwrap().into_iter().next(),
            first.into_iter().next(),
        )
        else {
            panic!("expected protection");
        };
        assert_eq!(stop.quantity, dec("0.7"));
        assert_eq!(target.expect("a target").quantity, dec("0.7"));
        assert_ne!(stop.client_id, before.client_id);
    }

    #[test]
    fn protection_prices_are_conformed_to_the_increment() {
        let mut fixture = Fixture::new();
        open_position(&mut fixture, "0.4", 0);
        fixture.rules.price_increment = dec("0.3");
        let rule = ExecutableAction::SystemRule {
            rule: SystemRuleKind::ConformAfterRuleChange,
            position_id: Uuid::from_u128(11),
        };
        let Some(Effect::PlaceProtection { stop, target, .. }) =
            fixture.decide(&rule).unwrap().into_iter().next()
        else {
            panic!("expected protection");
        };
        assert_eq!(stop.stop_price, Some(dec("94.8")));
        assert_eq!(target.unwrap().limit_price, Some(dec("109.8")));
    }

    #[test]
    fn a_forced_exit_sells_everything_at_the_bid_less_slippage_as_taker() {
        let mut fixture = Fixture::new();
        open_position(&mut fixture, "0.4", 1);
        let rule = ExecutableAction::SystemRule {
            rule: SystemRuleKind::ForcedExit {
                reason: "protection failed".to_owned(),
            },
            position_id: Uuid::from_u128(11),
        };
        let Some(Effect::ForcedExit { order, fill, .. }) =
            fixture.decide(&rule).unwrap().into_iter().next()
        else {
            panic!("expected a forced exit");
        };
        assert_eq!(order.purpose, OrderPurpose::ForcedExit);
        assert_eq!(order.quantity, dec("0.4"));
        // 100.1 × (1 − 0.001) = 99.9999, floored to 0.01.
        assert_eq!(fill.price, dec("99.99"));
        assert_eq!(fill.quantity, dec("0.4"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
    }
    fn held(quantity: &str) -> Fixture {
        let mut fixture = Fixture::new();
        open_position(&mut fixture, quantity, 0);
        fixture.account.base_held = dec(quantity);
        fixture
    }

    fn position_action(
        action_type: ActionType,
        stop: Option<&str>,
        quantity: Option<&str>,
    ) -> ExecutableAction {
        approved(
            Action {
                action_type,
                method: None,
                reference_price: None,
                stop_price: stop.map(dec),
                target_price: None,
                tolerance: None,
                quantity: quantity.map(dec),
                proposal_figures: None,
            },
            Uuid::from_u128(2),
        )
    }

    fn discarded(reason: DiscardReason, requested: Option<&str>, held: Option<&str>) -> Rejection {
        Rejection::Discarded {
            reason,
            requested: requested.map(dec),
            held: held.map(dec),
        }
    }

    #[test]
    fn a_position_action_with_no_position_is_discarded() {
        let fixture = Fixture::new();
        for action in [
            position_action(ActionType::FullExit, None, None),
            position_action(ActionType::PartialExit, None, Some("0.4")),
            position_action(ActionType::StopAdjust, Some("96"), None),
        ] {
            assert_eq!(
                fixture.decide(&action).unwrap_err(),
                Rejection::discarded(DiscardReason::NoPosition)
            );
        }
    }

    #[test]
    fn an_exit_larger_than_the_holding_is_discarded_never_clipped() {
        let fixture = held("1");
        for kind in [ActionType::PartialExit, ActionType::FullExit] {
            assert_eq!(
                fixture
                    .decide(&position_action(kind, None, Some("1.5")))
                    .unwrap_err(),
                discarded(DiscardReason::ExceedsHeld, Some("1.5"), Some("1"))
            );
        }
    }

    #[test]
    fn a_sell_never_exceeds_the_holding_less_what_is_committed() {
        let mut fixture = held("1");
        fixture.account.base_committed = dec("0.7");
        assert_eq!(
            fixture
                .decide(&position_action(ActionType::PartialExit, None, Some("0.4")))
                .unwrap_err(),
            discarded(DiscardReason::ExceedsHeld, Some("0.4"), Some("0.3"))
        );
        assert_eq!(
            fixture
                .decide(&position_action(ActionType::FullExit, None, None))
                .unwrap_err(),
            discarded(DiscardReason::ExceedsHeld, Some("1"), Some("0.3"))
        );
        assert!(
            fixture
                .decide(&position_action(ActionType::PartialExit, None, Some("0.3")))
                .is_ok()
        );
    }

    #[test]
    fn a_partial_exit_sells_exactly_the_floored_quantity_at_the_bid_less_slippage() {
        let fixture = held("1");
        let Some(Effect::AgentExit { order, fill, .. }) = fixture
            .decide(&position_action(
                ActionType::PartialExit,
                None,
                Some("0.4005"),
            ))
            .unwrap()
            .into_iter()
            .next()
        else {
            panic!("expected an exit");
        };
        assert_eq!(order.purpose, OrderPurpose::Exit);
        assert_eq!(order.quantity, dec("0.400"));
        assert_eq!(fill.quantity, dec("0.400"));
        assert_eq!(fill.price, dec("99.99"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
        assert!(matches!(
            order.origin,
            Origin::Decision { record_seq: 7, .. }
        ));
    }

    #[test]
    fn a_partial_exit_below_the_pair_minimum_is_nonconforming() {
        let fixture = held("1");
        assert_eq!(
            fixture
                .decide(&position_action(
                    ActionType::PartialExit,
                    None,
                    Some("0.0004")
                ))
                .unwrap_err(),
            discarded(DiscardReason::Nonconforming, Some("0.0004"), Some("1"))
        );
    }

    #[test]
    fn a_full_exit_sells_all_that_is_held_whatever_quantity_it_names() {
        let fixture = held("0.7");
        let Some(Effect::AgentExit { order, fill, .. }) = fixture
            .decide(&position_action(ActionType::FullExit, None, None))
            .unwrap()
            .into_iter()
            .next()
        else {
            panic!("expected an exit");
        };
        assert_eq!(order.quantity, dec("0.7"));
        assert_eq!(fill.quantity, dec("0.7"));
    }

    #[test]
    fn a_stop_that_is_not_tighter_or_not_below_the_bid_is_discarded() {
        let fixture = held("1");
        for stop in ["95", "94", "100.1", "101"] {
            assert_eq!(
                fixture
                    .decide(&position_action(ActionType::StopAdjust, Some(stop), None))
                    .unwrap_err(),
                Rejection::discarded(DiscardReason::StopNotTighter),
                "stop {stop}"
            );
        }
        let Some(Effect::TightenStop { stop_price, .. }) = fixture
            .decide(&position_action(
                ActionType::StopAdjust,
                Some("96.005"),
                None,
            ))
            .unwrap()
            .into_iter()
            .next()
        else {
            panic!("expected a tighter stop");
        };
        assert_eq!(stop_price, dec("96.00"));
    }

    #[test]
    fn position_actions_are_allowed_while_halted_and_still_need_their_approval() {
        let mut fixture = held("1");
        fixture.halted = true;
        assert!(
            fixture
                .decide(&position_action(ActionType::FullExit, None, None))
                .is_ok()
        );
        let ExecutableAction::Approved {
            action, record_ref, ..
        } = position_action(ActionType::FullExit, None, None)
        else {
            unreachable!()
        };
        let other = ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            approval: approval_for(&action, Uuid::from_u128(99)),
            action,
            cycle_id: Uuid::from_u128(2),
            record_ref,
            time_exit_candles: None,
            approving_close: T0,
        };
        assert_eq!(
            fixture.decide(&other).unwrap_err(),
            Rejection::Refused(RefuseReason::NotBound)
        );
    }

    #[test]
    fn the_pre_policy_check_reads_only_the_published_snapshot() {
        use crate::execution::position::PositionView;
        let flat = PositionSnapshot {
            position: None,
            pending_entry: false,
            entry_orders: Vec::new(),
            cash_free: dec("1000"),
        };
        let open = PositionSnapshot {
            position: Some(PositionView {
                quantity: dec("1"),
                average_entry: dec("100"),
                stop_price: dec("95"),
                target_price: None,
                unrealized: Decimal::ZERO,
            }),
            pending_entry: false,
            entry_orders: Vec::new(),
            cash_free: dec("900"),
        };
        let action = |action_type, stop: Option<&str>, quantity: Option<&str>| Action {
            action_type,
            method: None,
            reference_price: None,
            stop_price: stop.map(dec),
            target_price: None,
            tolerance: None,
            quantity: quantity.map(dec),
            proposal_figures: None,
        };
        let exit = action(ActionType::PartialExit, None, Some("1.5"));
        assert_eq!(
            pre_policy_discard(&exit, &open),
            Some((DiscardReason::ExceedsHeld, Some(dec("1.5")), Some(dec("1"))))
        );
        assert_eq!(
            pre_policy_discard(&exit, &flat),
            Some((DiscardReason::NoPosition, None, None))
        );
        assert_eq!(
            pre_policy_discard(&action(ActionType::StopAdjust, Some("95"), None), &open),
            Some((DiscardReason::StopNotTighter, None, None))
        );
        assert_eq!(
            pre_policy_discard(&action(ActionType::StopAdjust, Some("96"), None), &open),
            None
        );
        assert_eq!(
            pre_policy_discard(&entry(OrderMethod::Limit, "1"), &open),
            Some((DiscardReason::PositionExists, None, None))
        );
        assert_eq!(
            pre_policy_discard(&entry(OrderMethod::Limit, "1"), &flat),
            None
        );
        assert_eq!(
            pre_policy_discard(&action(ActionType::FullExit, None, None), &open),
            None
        );
    }
}
