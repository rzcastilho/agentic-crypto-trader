//! Where the desk gets the inputs of a re-check on approval (research R3).
//!
//! The cycle runner publishes what it knew at its latest close (limits, rules, health readings,
//! risk state); at re-check time the desk takes that, brings the book and feed readings up to
//! date from the live market view when there is one, and the position fields up to date from the
//! Executor's risk state. The Policy Engine stays pure: it only receives the finished input.

use std::sync::{Arc, Mutex};

use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::policy_inputs;
use crate::domain::interval::Interval;
use crate::execution::task::RiskStateHandle;
use crate::market::driver::SharedMarket;
use crate::policy::input::{
    Action, EvaluationInput, ExchangeRules, HealthInputs, Phase, PolicyLimits,
};
use crate::policy::risk_state::InstanceRiskState;

/// What a re-check starts from: the cycle runner's view at its latest close.
#[derive(Debug, Clone)]
pub struct Basis {
    pub limits: PolicyLimits,
    pub rules: ExchangeRules,
    pub health: HealthInputs,
    pub risk: InstanceRiskState,
    pub interval: Interval,
}

/// The inputs of a re-check for `action` at `at`; `None` when nothing is known yet.
pub trait RecheckSource: Send + Sync + std::fmt::Debug {
    fn input(&self, cycle_id: Uuid, action: &Action, at: OffsetDateTime)
    -> Option<EvaluationInput>;
}

/// The slot the cycle runner publishes into and the desk reads from.
#[derive(Debug, Clone, Default)]
pub struct LiveRecheck {
    basis: Arc<Mutex<Option<Basis>>>,
    market: Option<SharedMarket>,
    executor_risk: Option<RiskStateHandle>,
}

impl LiveRecheck {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the book and feed from `market` at re-check time.
    #[must_use]
    pub fn with_market(mut self, market: SharedMarket) -> Self {
        self.market = Some(market);
        self
    }

    /// Read the position fields from the Executor's risk state at re-check time.
    #[must_use]
    pub fn with_executor_risk(mut self, risk: RiskStateHandle) -> Self {
        self.executor_risk = Some(risk);
        self
    }

    /// The cycle runner's latest figures.
    pub fn publish(&self, basis: Basis) {
        *self.basis.lock().unwrap_or_else(|e| e.into_inner()) = Some(basis);
    }
}

impl RecheckSource for LiveRecheck {
    fn input(
        &self,
        cycle_id: Uuid,
        action: &Action,
        at: OffsetDateTime,
    ) -> Option<EvaluationInput> {
        let mut basis = self
            .basis
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        if let Some(market) = &self.market
            && let Some(view) = market.read().unwrap_or_else(|e| e.into_inner()).as_ref()
        {
            policy_inputs::refresh_health(&mut basis.health, view, at);
            basis.rules = policy_inputs::exchange_rules_of(view);
        }
        if let Some(shared) = &self.executor_risk {
            let executor = shared.lock().unwrap_or_else(|e| e.into_inner());
            basis.risk.position.clone_from(&executor.position);
            basis.risk.pending_entry = executor.pending_entry;
            basis.risk.realized_today = executor.realized_today;
            basis.risk.entries_today = executor.entries_today;
            basis.risk.consecutive_losses = executor.consecutive_losses;
            basis.risk.third_loss_closed_at = executor.third_loss_closed_at;
            basis.risk.cooldown_until = executor.cooldown_until;
            basis.risk.last_exit_fill_at = executor.last_exit_fill_at;
        }
        Some(EvaluationInput {
            cycle_id,
            phase: Phase::ReCheckOnApproval,
            evaluated_at: at,
            action: action.clone(),
            limits: basis.limits,
            rules: basis.rules,
            health: basis.health,
            risk: basis.risk,
            interval: basis.interval,
        })
    }
}
