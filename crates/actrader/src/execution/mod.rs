//! Paper execution and position management (feature 006). Pure core plus one I/O shell.
//!
//! Everything but `task.rs` takes time and market data as arguments (contracts/execution.md).

pub mod account;
pub mod client_id;
pub mod executor;
pub mod fill_model;
pub mod monitor;
pub mod order;
pub mod paper;
pub mod position;
pub mod task;
pub mod venue_log;

use rust_decimal::Decimal;

use crate::domain::interval::Interval;
use crate::domain::pair::Pair;

pub use account::{AccountError, PaperAccount};
pub use client_id::{ClientOrderId, IntentPurpose};
pub use order::{
    Fill, FillDraft, FillTrigger, IllegalTransition, Liquidity, NewOrder, Order, OrderKind,
    OrderPurpose, OrderStatus, Origin, Side,
};
pub use paper::{
    Boundary, CancelOutcome, FaultPlan, InjectedCrash, PaperVenue, PlaceOutcome, RuleViolation,
};
pub use position::{ExitType, Position, PositionSnapshot, PositionStatus, PositionView, RecordRef};
pub use venue_log::{VenueLog, VenueLogError};

/// The rates a fill is charged at: fractions, so `0.001` is 0.1 % (contracts/execution.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Costs {
    pub maker: Decimal,
    pub taker: Decimal,
    /// Simulated slippage on market-type fills (`ExecutionConfig::slippage`).
    pub slippage: Decimal,
}

/// What an Instance's execution task is started with (the allocation is the Instance's capital,
/// FR-001; `slippage` and `event_move` are the Operator's start settings, research E10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionConfig {
    pub pair: Pair,
    /// The Instance candle interval: the entry window and time exits count in it.
    pub interval: Interval,
    pub allocation: Decimal,
    /// Fraction, `0 ≤ x < 0.05`.
    pub slippage: Decimal,
    /// Fraction, `0.01 ≤ x ≤ 0.10`.
    pub event_move: Decimal,
}
