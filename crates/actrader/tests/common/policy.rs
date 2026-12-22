//! Shared builders for Policy Engine tests (feature 005).
//!
//! `PolicyInput` starts from an entry that sits inside every limit (capital 1000, entry 100, stop
//! 98, target 104, ATR14 1, healthy market) with proposal figures computed by the system, and has
//! one setter per input. Figures follow the action unless a test sets them on purpose.
#![allow(dead_code)]

use actrader::clock::ManualClock;
use actrader::domain::interval::Interval;
use actrader::policy::figures::recompute;
use actrader::policy::input::{
    Action, ActionType, EvaluationInput, ExchangeRules, HealthInputs, OrderMethod, Phase,
    PolicyLimits, ProposalFigures,
};
use actrader::policy::risk_state::InstanceRiskState;
use rust_decimal::Decimal;
use std::time::Duration;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

/// The fixed evaluation time every policy test starts from.
pub const T0: OffsetDateTime = datetime!(2026-06-01 12:00:00 UTC);

/// A manual clock set to [`T0`].
pub fn clock() -> ManualClock {
    ManualClock::new(T0)
}

pub fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// The eight limits at their defaults.
pub fn default_limits() -> PolicyLimits {
    PolicyLimits {
        risk_per_trade: dec("1"),
        position_value_cap: dec("100"),
        min_reward_to_risk: dec("1.5"),
        liquidity_fraction: dec("1"),
        entries_per_day: 4,
        instance_daily_loss: dec("3"),
        instance_drawdown: dec("8"),
        spread_limit: dec("0.2"),
    }
}

pub fn default_rules() -> ExchangeRules {
    ExchangeRules {
        min_quantity: dec("0.001"),
        quantity_increment: dec("0.001"),
        min_order_value: dec("10"),
        taker_fee: dec("0.001"),
    }
}

/// Health readings with every input present and inside its limit.
pub fn healthy() -> HealthInputs {
    HealthInputs {
        best_bid: Some(dec("99.99")),
        best_ask: Some(dec("100.01")),
        spread: Some(dec("0.0002")),
        book_age: Some(Duration::from_secs(1)),
        candle_missed: Some(false),
        clock_offset_ms: Some(10),
        pair_trading: Some(true),
        atr14: Some(dec("1")),
        latest_true_range: Some(dec("1")),
        atr14_prior: Some(dec("1")),
        avg_traded_value_20: Some(dec("1000000")),
        records_writable: Some(true),
    }
}

/// The figures the system computes for `action`: what a consistent proposal carries.
pub fn figures_for(
    action: &Action,
    limits: &PolicyLimits,
    rules: &ExchangeRules,
    capital: Decimal,
) -> ProposalFigures {
    let figures = recompute(action, limits, rules, Some(capital)).expect("sizable action");
    ProposalFigures {
        per_unit_risk: figures.per_unit_risk,
        max_loss: figures.max_loss,
        order_value: figures.order_value,
        reward_to_risk: figures.reward_to_risk,
        quantity: figures.quantity,
    }
}

/// An `EvaluationInput` builder.
#[derive(Clone)]
pub struct PolicyInput {
    input: EvaluationInput,
    figures: Option<Option<ProposalFigures>>,
}

impl Default for PolicyInput {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyInput {
    /// An entry inside every limit.
    pub fn new() -> Self {
        let capital = dec("1000");
        let action = Action {
            action_type: ActionType::Entry,
            method: Some(OrderMethod::Limit),
            reference_price: Some(dec("100")),
            stop_price: Some(dec("98")),
            target_price: Some(dec("104")),
            tolerance: Some(dec("0.003")),
            quantity: Some(dec("4.173")),
            proposal_figures: None,
        };
        let input = EvaluationInput {
            cycle_id: Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001),
            phase: Phase::Initial,
            evaluated_at: T0,
            action,
            limits: default_limits(),
            rules: default_rules(),
            health: healthy(),
            risk: InstanceRiskState::fresh(Some(capital), T0),
            interval: Interval::H1,
        };
        Self {
            input,
            figures: None,
        }
    }

    pub fn cycle(mut self, cycle_id: Uuid) -> Self {
        self.input.cycle_id = cycle_id;
        self
    }

    pub fn reference(mut self, price: &str) -> Self {
        self.input.action.reference_price = Some(dec(price));
        self
    }

    pub fn reference_price(mut self, price: Option<&str>) -> Self {
        self.input.action.reference_price = price.map(dec);
        self
    }

    pub fn tolerance(mut self, tolerance: Option<&str>) -> Self {
        self.input.action.tolerance = tolerance.map(dec);
        self
    }

    pub fn stop(mut self, price: Option<&str>) -> Self {
        self.input.action.stop_price = price.map(dec);
        self
    }

    pub fn target(mut self, price: Option<&str>) -> Self {
        self.input.action.target_price = price.map(dec);
        self
    }

    pub fn quantity(mut self, quantity: &str) -> Self {
        self.input.action.quantity = Some(dec(quantity));
        self
    }

    pub fn action_type(mut self, action_type: ActionType) -> Self {
        self.input.action.action_type = action_type;
        self
    }

    pub fn method(mut self, method: Option<OrderMethod>) -> Self {
        self.input.action.method = method;
        self
    }

    pub fn atr14(mut self, atr14: Option<&str>) -> Self {
        self.input.health.atr14 = atr14.map(dec);
        self
    }

    pub fn capital(mut self, capital: Option<&str>) -> Self {
        self.input.risk = InstanceRiskState::fresh(capital.map(dec), T0);
        self
    }

    pub fn limits(mut self, change: impl FnOnce(&mut PolicyLimits)) -> Self {
        change(&mut self.input.limits);
        self
    }

    pub fn rules(mut self, change: impl FnOnce(&mut ExchangeRules)) -> Self {
        change(&mut self.input.rules);
        self
    }

    pub fn health(mut self, change: impl FnOnce(&mut HealthInputs)) -> Self {
        change(&mut self.input.health);
        self
    }

    pub fn risk(mut self, change: impl FnOnce(&mut InstanceRiskState)) -> Self {
        change(&mut self.input.risk);
        self
    }

    /// Attach these figures instead of the system's (`None`: attach none).
    pub fn attached_figures(mut self, figures: Option<ProposalFigures>) -> Self {
        self.figures = Some(figures);
        self
    }

    /// The input, with figures computed for the action unless set on purpose.
    pub fn build(&self) -> EvaluationInput {
        let mut input = self.input.clone();
        input.action.proposal_figures = match &self.figures {
            Some(set) => set.clone(),
            None => input.risk.capital.and_then(|capital| {
                recompute(&input.action, &input.limits, &input.rules, Some(capital))
                    .ok()
                    .map(|_| figures_for(&input.action, &input.limits, &input.rules, capital))
            }),
        };
        input
    }
}
