//! Pure state and applicability checks for each control, including the tighten-stop precheck
//! (data-model.md §9).
//!
//! `check` looks at one `ControlAction` and a `ControlFacts` snapshot and says whether the control
//! applies: go ahead, no change (already so), or refused with the what / did / next text of
//! NFR-7.4. Nothing here reads a clock, a store or the exchange; the desk fills `ControlFacts`
//! from the Instance's own records. A new stop is never rounded to the price increment: an
//! off-increment price is refused and the two nearest valid prices are named.

use rust_decimal::Decimal;
use uuid::Uuid;

use super::request::{ControlAction, KillChoice, Outcome, PeakFlag, RefusalReason};
use crate::domain::state::InstanceState;
use crate::policy::rules::RuleId;

/// Rule ids of refusals that come from the control itself rather than from the Policy Engine.
pub mod rule {
    pub const KILL_STATE: &str = "control-kill-state";
    pub const RESUME_STATE: &str = "control-resume-state";
    pub const RESUME_FLATTEN: &str = "control-resume-flatten-in-progress";
    pub const RESUME_AUDIT_HALT: &str = "control-resume-audit-halt";
    pub const RESUME_DAILY_HALT: &str = "control-resume-daily-halt";
    pub const RESUME_NO_DRAWDOWN_HALT: &str = "control-resume-no-drawdown-halt";
    pub const RESUME_DRAWDOWN: &str = "control-resume-drawdown";
    pub const CLOSE: &str = "control-close-position";
    pub const CANCEL_ENTRY: &str = "control-cancel-entry";
    pub const TIGHTEN_POSITION: &str = "control-tighten-position";
    pub const TIGHTEN_BID: &str = "control-tighten-best-bid";
    pub const TIGHTEN_INCREMENT: &str = "control-tighten-price-increment";
    pub const REQUEST_CYCLE: &str = "control-request-cycle";
    pub const RESUME_AI_SPEND_STATE: &str = "control-resume-ai-spend-state";
    pub const RESUME_UNRECONCILED: &str = "control-resume-unreconciled";
    pub const RECONCILE_STATE: &str = "control-reconcile-state";
}

/// What the Instance looks like right now, as far as the controls care. The desk builds it from
/// the Instance's own records at the moment a request is applied, never from the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFacts {
    pub state: InstanceState,
    /// The Instance's own position, base asset. Zero when flat.
    pub position_qty: Decimal,
    /// The pair's minimum order size (base asset). A position below it is dust.
    pub min_quantity: Decimal,
    /// When the position was closed, as UTC text, if it is closed and that is known.
    pub position_closed_at: Option<String>,
    /// A flatten from a kill is under way (not yet confirmed).
    pub flatten_in_progress: bool,
    /// A manual close is under way.
    pub close_in_progress: bool,
    /// Entry orders that rest on the exchange now.
    pub resting_entry_orders: Vec<Uuid>,
    /// The best bid the Instance holds, if any.
    pub best_bid: Option<Decimal>,
    /// The stop that rests now, if any.
    pub current_stop: Option<Decimal>,
    /// The pair's price increment (tick size).
    pub price_increment: Decimal,
    /// A decision cycle is running now.
    pub cycle_running: bool,
    /// The audit trail could not be written (003 FR-022). Not a policy halt.
    pub audit_halt_active: bool,
    /// A daily-loss halt is active (clears at the daily reset only).
    pub daily_halt_active: bool,
    /// What the daily halt measured, the limit and when it clears, as display text.
    pub daily_halt: Option<DailyHaltFacts>,
    /// A drawdown halt is active.
    pub drawdown_halt_active: bool,
    /// Drawdown from the peak now, in percent.
    pub drawdown_measured: Decimal,
    /// The drawdown limit in force, in percent.
    pub drawdown_limit: Decimal,
    /// The 30-day AI spend halt, while it is active (feature 012).
    pub ai_spend_halt: Option<AiSpendHaltFacts>,
    /// An unsure (`Unreconciled`) halt is active: resume does not clear it (feature 014).
    pub unreconciled_halt: bool,
}

/// The figures a resume after the 30-day AI spend halt is shown and recorded with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSpendHaltFacts {
    /// The known AI spend of the last 30 days, in the quote asset.
    pub rolling_30d: Decimal,
    /// That spend as a percent of the allocation, exact to four places.
    pub pct: Decimal,
    /// The Instance's allocation.
    pub allocation: Decimal,
    /// The halt limit, in percent of the allocation.
    pub threshold_pct: u32,
    /// Whether the spend is still above the halt limit.
    pub above: bool,
}

/// The daily-loss halt as shown in a refusal: measured, limit, reset time (display text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyHaltFacts {
    pub measured: String,
    pub limit: String,
    /// For example "automatic at 00:00 universal time, in 3 h 12 min".
    pub resets: String,
}

/// Whether a control applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applicability {
    /// The control may go ahead (the Policy Engine still evaluates tighten stop).
    Applicable,
    /// The control is already in effect; nothing to do. The text is the reason shown.
    NoChange(String),
    /// The control is not allowed now.
    Refused(RefusalReason),
}

impl Applicability {
    /// The outcome an inapplicable control is recorded with; `None` when it applies.
    pub fn outcome(&self) -> Option<Outcome> {
        match self {
            Self::Applicable => None,
            Self::NoChange(_) => Some(Outcome::NoChange),
            Self::Refused(_) => Some(Outcome::Refused),
        }
    }

    pub fn is_applicable(&self) -> bool {
        matches!(self, Self::Applicable)
    }
}

/// Check one action against the facts (data-model.md §9).
pub fn check(action: &ControlAction, facts: &ControlFacts) -> Applicability {
    match action {
        ControlAction::Kill { .. } => check_kill(facts),
        ControlAction::ResumeKilled { .. } => check_resume_killed(facts),
        ControlAction::ResumeDrawdown { peak, .. } => check_resume_drawdown(*peak, facts),
        ControlAction::ClosePosition => check_close(facts),
        ControlAction::CancelEntry { order_id } => check_cancel_entry(*order_id, facts),
        ControlAction::TightenStop { new_stop } => check_tighten_stop(*new_stop, facts),
        ControlAction::RequestCycle => check_request_cycle(facts),
        ControlAction::ResumeAiSpend { .. } => check_resume_ai_spend(facts),
        ControlAction::Reconcile => check_reconcile(facts),
        // A profile is a file, not the Instance: always applicable (the desk checks the name).
        ControlAction::ConfigProfileDelete { .. } => Applicability::Applicable,
    }
}

/// Whether a kill with `choice` would have anything to sell: used by the confirmation only.
pub fn kill_sells(choice: KillChoice, facts: &ControlFacts) -> bool {
    choice == KillChoice::Flatten && has_position(facts)
}

/// The Instance is open for business: not starting, stopping, stopped or failed.
fn is_live(state: InstanceState) -> bool {
    matches!(
        state,
        InstanceState::Running | InstanceState::Halted | InstanceState::Killed
    )
}

/// A position that is more than dust.
fn has_position(facts: &ControlFacts) -> bool {
    facts.position_qty > Decimal::ZERO && facts.position_qty >= facts.min_quantity
}

fn text(value: Decimal) -> String {
    value.normalize().to_string()
}

fn refuse(
    rule: &str,
    measured: Option<String>,
    limit: Option<String>,
    what: impl Into<String>,
    next: impl Into<String>,
) -> Applicability {
    Applicability::Refused(RefusalReason {
        rule: rule.to_owned(),
        measured,
        limit,
        what: what.into(),
        did: "Nothing was changed.".to_owned(),
        next: next.into(),
    })
}

fn not_running(rule: &str, state: InstanceState, what_for: &str) -> Applicability {
    refuse(
        rule,
        Some(state.as_str().to_owned()),
        Some("Running, Halted or Killed".to_owned()),
        format!("The Instance is not running, so {what_for} was refused."),
        "Start the Instance, then try again.",
    )
}

fn check_kill(facts: &ControlFacts) -> Applicability {
    match facts.state {
        InstanceState::Running | InstanceState::Halted => Applicability::Applicable,
        InstanceState::Killed => Applicability::NoChange("already killed".to_owned()),
        InstanceState::Starting => refuse(
            rule::KILL_STATE,
            Some(facts.state.as_str().to_owned()),
            Some("Running or Halted".to_owned()),
            "The Instance is still starting — nothing to kill; stop it instead.",
            "Stop the Instance if you do not want it to start.",
        ),
        InstanceState::Stopping | InstanceState::Stopped | InstanceState::Failed => refuse(
            rule::KILL_STATE,
            Some(facts.state.as_str().to_owned()),
            Some("Running or Halted".to_owned()),
            "The Instance is not running.",
            "Nothing was cancelled or sold; start the Instance to control it.",
        ),
    }
}

/// The refusals shared by both resumes: a flatten that is not confirmed and an unwritable trail.
fn resume_blocked(facts: &ControlFacts) -> Option<Applicability> {
    if facts.audit_halt_active {
        return Some(refuse(
            rule::RESUME_AUDIT_HALT,
            None,
            None,
            "The audit trail cannot be written, and a resume cannot clear that.",
            "Stop the Instance and start a new one.",
        ));
    }
    None
}

fn check_resume_killed(facts: &ControlFacts) -> Applicability {
    match facts.state {
        InstanceState::Killed => {}
        InstanceState::Halted => {
            return refuse(
                rule::RESUME_STATE,
                Some(facts.state.as_str().to_owned()),
                Some("Killed".to_owned()),
                "The Instance is halted, not killed.",
                "Resume the halt instead.",
            );
        }
        InstanceState::Running => {
            return refuse(
                rule::RESUME_STATE,
                Some(facts.state.as_str().to_owned()),
                Some("Killed".to_owned()),
                "The Instance is running — there is nothing to resume.",
                "No action is needed.",
            );
        }
        other => return not_running(rule::RESUME_STATE, other, "the resume"),
    }
    if facts.flatten_in_progress {
        return refuse(
            rule::RESUME_FLATTEN,
            None,
            None,
            "Flatten still in progress — the position is not yet sold.",
            "Wait for the flatten to be confirmed, or stop the Instance.",
        );
    }
    resume_blocked(facts).unwrap_or(Applicability::Applicable)
}

/// A resume after the 30-day AI spend halt: it clears only that halt, so it needs that halt to be
/// active; a second concurrent screen finds it already cleared (feature 012, FR-016).
fn check_resume_ai_spend(facts: &ControlFacts) -> Applicability {
    if !is_live(facts.state) {
        return not_running(rule::RESUME_AI_SPEND_STATE, facts.state, "the resume");
    }
    if facts.ai_spend_halt.is_none() {
        return Applicability::NoChange(
            "The 30-day AI spend halt is already cleared. Nothing was changed; no action is needed.".to_owned(),
        );
    }
    Applicability::Applicable
}

fn check_resume_drawdown(peak: PeakFlag, facts: &ControlFacts) -> Applicability {
    match facts.state {
        InstanceState::Halted => {}
        InstanceState::Killed => {
            return refuse(
                rule::RESUME_STATE,
                Some(facts.state.as_str().to_owned()),
                Some("Halted".to_owned()),
                "The Instance is Killed: resume from Killed first, then resume the drawdown halt with a peak choice.",
                "Resume from Killed.",
            );
        }
        InstanceState::Running => {
            return refuse(
                rule::RESUME_STATE,
                Some(facts.state.as_str().to_owned()),
                Some("Halted".to_owned()),
                "The Instance is running — no halt is active.",
                "No action is needed.",
            );
        }
        other => return not_running(rule::RESUME_STATE, other, "the resume"),
    }
    if let Some(refusal) = resume_blocked(facts) {
        return refusal;
    }
    if !facts.drawdown_halt_active {
        if facts.unreconciled_halt {
            return refuse(
                rule::RESUME_UNRECONCILED,
                None,
                None,
                RESUME_UNRECONCILED_TEXT,
                "Run `actrader reconcile <ID>` after fixing the cause.",
            );
        }
        if facts.daily_halt_active {
            let (measured, limit, resets) = match &facts.daily_halt {
                Some(d) => (
                    Some(d.measured.clone()),
                    Some(d.limit.clone()),
                    d.resets.clone(),
                ),
                None => (None, None, "automatic at the daily reset".to_owned()),
            };
            return refuse(
                rule::RESUME_DAILY_HALT,
                measured,
                limit,
                format!(
                    "Only the daily-loss halt is active, and it cannot be resumed early: {resets}."
                ),
                "Wait for the daily reset.",
            );
        }
        return refuse(
            rule::RESUME_NO_DRAWDOWN_HALT,
            None,
            None,
            "No drawdown halt is active.",
            "No action is needed.",
        );
    }
    if peak == PeakFlag::KeepPeak && facts.drawdown_measured >= facts.drawdown_limit {
        return refuse(
            rule::RESUME_DRAWDOWN,
            Some(format!("{} %", text(facts.drawdown_measured))),
            Some(format!("{} %", text(facts.drawdown_limit))),
            format!(
                "Drawdown {} % is beyond the {} % limit.",
                text(facts.drawdown_measured),
                text(facts.drawdown_limit)
            ),
            "Wait for equity to recover, or resume and explicitly reset the peak to current equity.",
        );
    }
    Applicability::Applicable
}

fn check_close(facts: &ControlFacts) -> Applicability {
    if !is_live(facts.state) {
        return not_running(rule::CLOSE, facts.state, "the close");
    }
    if facts.flatten_in_progress {
        return refuse(
            rule::CLOSE,
            None,
            None,
            "Flatten under way — it is already closing the position.",
            "Wait for the flatten to be confirmed.",
        );
    }
    if facts.close_in_progress {
        return refuse(
            rule::CLOSE,
            None,
            None,
            "Close under way — a close at market is already in progress.",
            "Wait for it to finish.",
        );
    }
    if facts.position_qty <= Decimal::ZERO {
        let what = match &facts.position_closed_at {
            Some(at) => format!("Position already closed at {at}."),
            None => "No position is open.".to_owned(),
        };
        return refuse(rule::CLOSE, None, None, what, "No action is needed.");
    }
    if facts.position_qty < facts.min_quantity {
        return refuse(
            rule::CLOSE,
            Some(text(facts.position_qty)),
            Some(text(facts.min_quantity)),
            "The residual is below the minimum order size, so it cannot be sold.",
            "No action is needed; the residual is dust and is left out of position logic.",
        );
    }
    Applicability::Applicable
}

fn check_cancel_entry(order_id: Uuid, facts: &ControlFacts) -> Applicability {
    if !is_live(facts.state) {
        return not_running(rule::CANCEL_ENTRY, facts.state, "the cancel");
    }
    if facts.resting_entry_orders.is_empty() {
        return refuse(
            rule::CANCEL_ENTRY,
            None,
            None,
            "No entry order is resting — use Reject on the approval request.",
            "If an Approval Request is pending, reject it there.",
        );
    }
    if !facts.resting_entry_orders.contains(&order_id) {
        return refuse(
            rule::CANCEL_ENTRY,
            Some(order_id.to_string()),
            None,
            "That entry order is not resting any more.",
            "Reload the page to see the orders that rest now.",
        );
    }
    Applicability::Applicable
}

fn check_tighten_stop(new_stop: Decimal, facts: &ControlFacts) -> Applicability {
    if !is_live(facts.state) {
        return not_running(rule::TIGHTEN_POSITION, facts.state, "the stop change");
    }
    if facts.state == InstanceState::Killed {
        return refuse(
            rule::TIGHTEN_POSITION,
            Some(facts.state.as_str().to_owned()),
            Some("Running or Halted".to_owned()),
            "The Instance is Killed; its stop stays as it is.",
            "Resume the Instance first.",
        );
    }
    if !has_position(facts) {
        return refuse(
            rule::TIGHTEN_POSITION,
            None,
            None,
            "No position is open, so there is no stop to tighten.",
            "No action is needed.",
        );
    }
    let Some(bid) = facts.best_bid else {
        return refuse(
            rule::TIGHTEN_BID,
            None,
            Some("new stop below the best bid".to_owned()),
            "There is no best bid right now, so the stop cannot be checked against it.",
            "Try again when a price is available.",
        );
    };
    let Some(current) = facts.current_stop else {
        return refuse(
            RuleId::StopTightensOnly.as_str(),
            None,
            None,
            "The position has no stop to compare with.",
            "Wait for the Position Monitor to place the stop.",
        );
    };
    if new_stop == current {
        return Applicability::NoChange("unchanged — nothing to do".to_owned());
    }
    if let Some(refusal) = check_increment(new_stop, facts.price_increment) {
        return refusal;
    }
    if new_stop < current {
        return refuse(
            RuleId::StopTightensOnly.as_str(),
            Some(format!("new stop {}", text(new_stop))),
            Some(format!("above the current stop {}", text(current))),
            "A stop may only move closer to the price, never away from it.",
            "Choose a stop above the current stop.",
        );
    }
    if new_stop >= bid {
        return refuse(
            RuleId::StopBelowBid.as_str(),
            Some(format!(
                "new stop {}, best bid {}",
                text(new_stop),
                text(bid)
            )),
            Some("new stop below the best bid".to_owned()),
            "The new stop is at or above the best bid, so the exchange would reject it.",
            "Choose a stop below the best bid.",
        );
    }
    Applicability::Applicable
}

/// Whether `price` is an exact multiple of `increment`.
pub fn is_on_increment(price: Decimal, increment: Decimal) -> bool {
    increment > Decimal::ZERO && (price % increment).is_zero()
}

/// The valid prices just below and just above `price`: `(floor, ceil)` on the increment. For a
/// price on the increment both are the price itself. `None` when the increment is not positive.
pub fn nearest_valid_prices(price: Decimal, increment: Decimal) -> Option<(Decimal, Decimal)> {
    if increment <= Decimal::ZERO {
        return None;
    }
    let rem = price % increment;
    if rem.is_zero() {
        return Some((price, price));
    }
    // `%` keeps the sign of the dividend, so a negative price needs the floor one step lower.
    let floor = if rem < Decimal::ZERO {
        price - rem - increment
    } else {
        price - rem
    };
    Some((floor, floor + increment))
}

/// The tighten-stop increment precheck on its own: `None` when `price` is on the increment,
/// otherwise the refusal naming the two nearest valid prices. A price is never rounded.
pub fn check_increment(price: Decimal, increment: Decimal) -> Option<Applicability> {
    let Some((floor, ceil)) = nearest_valid_prices(price, increment) else {
        return Some(refuse(
            rule::TIGHTEN_INCREMENT,
            None,
            None,
            "The pair's price increment is not known, so the price cannot be checked.",
            "Try again when the pair's trading rules are loaded.",
        ));
    };
    if floor == ceil {
        return None;
    }
    Some(refuse(
        rule::TIGHTEN_INCREMENT,
        Some(text(price)),
        Some(format!("a multiple of {}", text(increment))),
        format!(
            "{} is not on the price increment {}. The nearest valid prices are {} and {}.",
            text(price),
            text(increment),
            text(floor),
            text(ceil)
        ),
        format!(
            "Enter {} or {}; the price is never rounded for you.",
            text(floor),
            text(ceil)
        ),
    ))
}

/// Reconciliation runs on a live Instance, halted or not; what it finds decides the halt.
fn check_reconcile(facts: &ControlFacts) -> Applicability {
    if is_live(facts.state) {
        Applicability::Applicable
    } else {
        not_running(rule::RECONCILE_STATE, facts.state, "the reconciliation")
    }
}

/// The text a resume of an unsure halt is refused with (contracts/cli.md).
pub const RESUME_UNRECONCILED_TEXT: &str = "This halt is an unreconciled-state halt; resume does not clear it. Run `actrader reconcile <ID>` after fixing the cause, or stop and `start --fresh`.";

fn check_request_cycle(facts: &ControlFacts) -> Applicability {
    if facts.cycle_running {
        return refuse(
            rule::REQUEST_CYCLE,
            None,
            None,
            "A decision cycle is already running.",
            "Wait for it to finish.",
        );
    }
    match facts.state {
        InstanceState::Running => Applicability::Applicable,
        InstanceState::Halted if has_position(facts) => Applicability::Applicable,
        InstanceState::Halted => refuse(
            rule::REQUEST_CYCLE,
            Some(facts.state.as_str().to_owned()),
            Some("Running, or Halted with a position".to_owned()),
            "The Instance is halted and holds no position, so a cycle could do nothing.",
            "Wait for the halt to clear.",
        ),
        InstanceState::Killed => refuse(
            rule::REQUEST_CYCLE,
            Some(facts.state.as_str().to_owned()),
            Some("Running, or Halted with a position".to_owned()),
            "The Instance is Killed and runs no cycles.",
            "Resume the Instance first.",
        ),
        other => not_running(rule::REQUEST_CYCLE, other, "the cycle request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn facts() -> ControlFacts {
        ControlFacts {
            state: InstanceState::Running,
            position_qty: dec("0.5"),
            min_quantity: dec("0.001"),
            position_closed_at: None,
            flatten_in_progress: false,
            close_in_progress: false,
            resting_entry_orders: Vec::new(),
            best_bid: Some(dec("100")),
            current_stop: Some(dec("90")),
            price_increment: dec("0.01"),
            cycle_running: false,
            audit_halt_active: false,
            daily_halt_active: false,
            daily_halt: None,
            drawdown_halt_active: false,
            ai_spend_halt: None,
            drawdown_measured: dec("0"),
            drawdown_limit: dec("8"),
            unreconciled_halt: false,
        }
    }

    fn refused(a: Applicability) -> RefusalReason {
        match a {
            Applicability::Refused(r) => r,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn kill() -> ControlAction {
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        }
    }

    fn tighten(new_stop: Decimal) -> ControlAction {
        ControlAction::TightenStop { new_stop }
    }

    #[test]
    fn kill_applies_to_running_and_halted() {
        for state in [InstanceState::Running, InstanceState::Halted] {
            let f = ControlFacts { state, ..facts() };
            assert!(check(&kill(), &f).is_applicable(), "{state}");
        }
    }

    #[test]
    fn kill_of_a_killed_instance_is_no_change() {
        let f = ControlFacts {
            state: InstanceState::Killed,
            ..facts()
        };
        let a = check(&kill(), &f);
        assert_eq!(a.outcome(), Some(Outcome::NoChange));
    }

    #[test]
    fn kill_of_a_starting_instance_says_stop_it_instead() {
        let f = ControlFacts {
            state: InstanceState::Starting,
            ..facts()
        };
        let r = refused(check(&kill(), &f));
        assert!(r.what.contains("still starting"));
        assert!(r.what.contains("stop it instead"));
    }

    #[test]
    fn kill_of_an_ended_instance_says_not_running() {
        for state in [
            InstanceState::Stopping,
            InstanceState::Stopped,
            InstanceState::Failed,
        ] {
            let f = ControlFacts { state, ..facts() };
            let r = refused(check(&kill(), &f));
            assert!(r.what.contains("not running"), "{state}");
        }
    }

    #[test]
    fn resume_killed_needs_a_killed_instance() {
        let action = ControlAction::ResumeKilled { acknowledged: true };
        let killed = ControlFacts {
            state: InstanceState::Killed,
            ..facts()
        };
        assert!(check(&action, &killed).is_applicable());
        assert_eq!(check(&action, &facts()).outcome(), Some(Outcome::Refused));
    }

    #[test]
    fn resume_killed_is_refused_while_a_flatten_is_unconfirmed() {
        let action = ControlAction::ResumeKilled { acknowledged: true };
        let f = ControlFacts {
            state: InstanceState::Killed,
            flatten_in_progress: true,
            ..facts()
        };
        let r = refused(check(&action, &f));
        assert!(r.what.starts_with("Flatten still in progress"));
        assert!(r.next.contains("stop the Instance"));
    }

    #[test]
    fn resume_is_refused_when_the_trail_is_unwritable() {
        let f = ControlFacts {
            state: InstanceState::Killed,
            audit_halt_active: true,
            ..facts()
        };
        let r = refused(check(
            &ControlAction::ResumeKilled { acknowledged: true },
            &f,
        ));
        assert_eq!(r.rule, rule::RESUME_AUDIT_HALT);
        assert!(r.next.contains("start a new one"));
    }

    fn drawdown(peak: PeakFlag) -> ControlAction {
        ControlAction::ResumeDrawdown {
            peak,
            acknowledged: true,
        }
    }

    fn drawdown_facts() -> ControlFacts {
        ControlFacts {
            state: InstanceState::Halted,
            drawdown_halt_active: true,
            drawdown_measured: dec("9.2"),
            drawdown_limit: dec("8"),
            ..facts()
        }
    }

    #[test]
    fn keep_peak_beyond_the_limit_is_refused_with_the_figures() {
        let r = refused(check(&drawdown(PeakFlag::KeepPeak), &drawdown_facts()));
        assert_eq!(r.what, "Drawdown 9.2 % is beyond the 8 % limit.");
        assert_eq!(r.measured.as_deref(), Some("9.2 %"));
        assert_eq!(r.limit.as_deref(), Some("8 %"));
        assert!(r.next.contains("reset the peak"));
    }

    #[test]
    fn keep_peak_at_the_limit_is_refused_and_below_it_is_accepted() {
        let mut f = drawdown_facts();
        f.drawdown_measured = dec("8");
        assert!(!check(&drawdown(PeakFlag::KeepPeak), &f).is_applicable());
        f.drawdown_measured = dec("7.99");
        assert!(check(&drawdown(PeakFlag::KeepPeak), &f).is_applicable());
    }

    #[test]
    fn reset_peak_is_accepted_beyond_the_limit() {
        assert!(check(&drawdown(PeakFlag::ResetPeak), &drawdown_facts()).is_applicable());
    }

    #[test]
    fn daily_halt_only_is_refused_with_measured_limit_and_reset() {
        let f = ControlFacts {
            drawdown_halt_active: false,
            daily_halt_active: true,
            daily_halt: Some(DailyHaltFacts {
                measured: "3.4 %".to_owned(),
                limit: "3 %".to_owned(),
                resets: "automatic at 00:00 universal time, in 3 h 12 min".to_owned(),
            }),
            ..drawdown_facts()
        };
        let r = refused(check(&drawdown(PeakFlag::ResetPeak), &f));
        assert_eq!(r.rule, rule::RESUME_DAILY_HALT);
        assert_eq!(r.measured.as_deref(), Some("3.4 %"));
        assert_eq!(r.limit.as_deref(), Some("3 %"));
        assert!(r.what.contains("3 h 12 min"));
    }

    #[test]
    fn resume_drawdown_of_a_running_or_killed_instance_is_refused() {
        assert!(!check(&drawdown(PeakFlag::ResetPeak), &facts()).is_applicable());
        let killed = ControlFacts {
            state: InstanceState::Killed,
            ..drawdown_facts()
        };
        let r = refused(check(&drawdown(PeakFlag::ResetPeak), &killed));
        assert!(r.what.contains("resume from Killed first"));
    }

    #[test]
    fn close_applies_with_a_position_in_any_live_state() {
        for state in [
            InstanceState::Running,
            InstanceState::Halted,
            InstanceState::Killed,
        ] {
            let f = ControlFacts { state, ..facts() };
            assert!(
                check(&ControlAction::ClosePosition, &f).is_applicable(),
                "{state}"
            );
        }
    }

    #[test]
    fn close_refusals_carry_the_spec_reasons() {
        let c = ControlAction::ClosePosition;
        let dust = ControlFacts {
            position_qty: dec("0.0004"),
            ..facts()
        };
        assert!(
            refused(check(&c, &dust))
                .what
                .contains("below the minimum order size")
        );
        let flatten = ControlFacts {
            flatten_in_progress: true,
            ..facts()
        };
        assert!(
            refused(check(&c, &flatten))
                .what
                .starts_with("Flatten under way")
        );
        let closing = ControlFacts {
            close_in_progress: true,
            ..facts()
        };
        assert!(
            refused(check(&c, &closing))
                .what
                .starts_with("Close under way")
        );
        let closed = ControlFacts {
            position_qty: Decimal::ZERO,
            position_closed_at: Some("2026-12-28T10:00:00Z".to_owned()),
            ..facts()
        };
        assert_eq!(
            refused(check(&c, &closed)).what,
            "Position already closed at 2026-12-28T10:00:00Z."
        );
        let flat = ControlFacts {
            position_qty: Decimal::ZERO,
            ..facts()
        };
        assert!(refused(check(&c, &flat)).what.contains("No position"));
    }

    #[test]
    fn cancel_entry_needs_a_resting_order() {
        let id = Uuid::now_v7();
        let c = ControlAction::CancelEntry { order_id: id };
        let r = refused(check(&c, &facts()));
        assert!(r.what.contains("use Reject on the approval request"));
        let resting = ControlFacts {
            resting_entry_orders: vec![id],
            ..facts()
        };
        assert!(check(&c, &resting).is_applicable());
        let other = ControlFacts {
            resting_entry_orders: vec![Uuid::now_v7()],
            ..facts()
        };
        assert!(
            refused(check(&c, &other))
                .what
                .contains("not resting any more")
        );
    }

    #[test]
    fn tighten_to_the_current_stop_is_no_change() {
        let a = check(&tighten(dec("90")), &facts());
        assert_eq!(
            a,
            Applicability::NoChange("unchanged — nothing to do".to_owned())
        );
        // The same value written with another scale is still unchanged.
        assert_eq!(
            check(&tighten(dec("90.00")), &facts()).outcome(),
            Some(Outcome::NoChange)
        );
    }

    #[test]
    fn tighten_off_the_increment_names_both_nearest_prices_and_never_rounds() {
        let r = refused(check(&tighten(dec("95.005")), &facts()));
        assert_eq!(r.rule, rule::TIGHTEN_INCREMENT);
        assert!(r.what.contains("95 and 95.01"));
        assert!(r.what.contains("95.005"));
    }

    #[test]
    fn tighten_applies_for_a_higher_on_increment_stop_below_the_bid() {
        assert!(check(&tighten(dec("95.5")), &facts()).is_applicable());
    }

    #[test]
    fn tighten_below_the_current_stop_names_rp_3_4_rule() {
        let r = refused(check(&tighten(dec("89")), &facts()));
        assert_eq!(r.rule, "stop-tightens-only");
        assert!(r.measured.unwrap().contains("89"));
        assert!(r.limit.unwrap().contains("90"));
    }

    #[test]
    fn tighten_at_or_above_the_bid_names_the_bid_rule() {
        for stop in [dec("100"), dec("101")] {
            let r = refused(check(&tighten(stop), &facts()));
            assert_eq!(r.rule, "stop-below-bid");
        }
    }

    #[test]
    fn tighten_without_a_bid_or_position_is_refused() {
        let no_bid = ControlFacts {
            best_bid: None,
            ..facts()
        };
        assert_eq!(
            refused(check(&tighten(dec("95")), &no_bid)).rule,
            rule::TIGHTEN_BID
        );
        let flat = ControlFacts {
            position_qty: Decimal::ZERO,
            ..facts()
        };
        assert_eq!(
            refused(check(&tighten(dec("95")), &flat)).rule,
            rule::TIGHTEN_POSITION
        );
    }

    #[test]
    fn tighten_is_refused_while_killed() {
        let f = ControlFacts {
            state: InstanceState::Killed,
            ..facts()
        };
        assert!(!check(&tighten(dec("95")), &f).is_applicable());
    }

    #[test]
    fn request_cycle_rules() {
        let c = ControlAction::RequestCycle;
        assert!(check(&c, &facts()).is_applicable());
        let running = ControlFacts {
            cycle_running: true,
            ..facts()
        };
        assert!(
            refused(check(&c, &running))
                .what
                .contains("already running")
        );
        let halted_with = ControlFacts {
            state: InstanceState::Halted,
            ..facts()
        };
        assert!(check(&c, &halted_with).is_applicable());
        let halted_flat = ControlFacts {
            state: InstanceState::Halted,
            position_qty: Decimal::ZERO,
            ..facts()
        };
        assert!(!check(&c, &halted_flat).is_applicable());
        for state in [
            InstanceState::Killed,
            InstanceState::Starting,
            InstanceState::Stopping,
            InstanceState::Stopped,
            InstanceState::Failed,
        ] {
            let f = ControlFacts { state, ..facts() };
            assert!(!check(&c, &f).is_applicable(), "{state}");
        }
    }

    #[test]
    fn every_refusal_says_what_did_and_next() {
        let r = refused(check(
            &kill(),
            &ControlFacts {
                state: InstanceState::Stopped,
                ..facts()
            },
        ));
        assert!(!r.what.is_empty() && !r.did.is_empty() && !r.next.is_empty());
    }

    #[test]
    fn non_positive_increment_is_refused_not_accepted() {
        assert!(nearest_valid_prices(dec("1"), Decimal::ZERO).is_none());
        let f = ControlFacts {
            price_increment: Decimal::ZERO,
            ..facts()
        };
        assert_eq!(
            refused(check(&tighten(dec("95")), &f)).rule,
            rule::TIGHTEN_INCREMENT
        );
    }

    #[test]
    fn kill_sells_only_with_flatten_and_a_position() {
        assert!(kill_sells(KillChoice::Flatten, &facts()));
        assert!(!kill_sells(KillChoice::KeepPositions, &facts()));
        let flat = ControlFacts {
            position_qty: Decimal::ZERO,
            ..facts()
        };
        assert!(!kill_sells(KillChoice::Flatten, &flat));
    }

    proptest! {
        /// Every exact multiple of the increment is accepted.
        #[test]
        fn multiples_of_the_increment_are_accepted(
            steps in 1i64..10_000_000,
            inc_units in 1i64..10_000,
            scale in 0u32..6,
        ) {
            let inc = Decimal::new(inc_units, scale);
            let price = inc * Decimal::from(steps);
            prop_assert!(is_on_increment(price, inc));
            prop_assert!(check_increment(price, inc).is_none());
            prop_assert_eq!(nearest_valid_prices(price, inc), Some((price, price)));
        }

        /// Anything else is refused, never rounded, and the two nearest prices bracket the input
        /// one increment apart, both on the increment.
        #[test]
        fn off_increment_prices_are_refused_and_bracketed(
            steps in 0i64..10_000_000,
            inc_units in 2i64..10_000,
            scale in 0u32..6,
            off in 1i64..10_000,
        ) {
            let inc = Decimal::new(inc_units, scale);
            let offset = inc * Decimal::from(off) / Decimal::from(10_000 + 1);
            prop_assume!(!offset.is_zero() && offset < inc);
            let price = inc * Decimal::from(steps) + offset;
            prop_assert!(!is_on_increment(price, inc));
            let (floor, ceil) = nearest_valid_prices(price, inc).unwrap();
            prop_assert!(floor < price && price < ceil);
            prop_assert_eq!(ceil - floor, inc);
            prop_assert!(is_on_increment(floor, inc));
            prop_assert!(is_on_increment(ceil, inc));
            let refusal = check_increment(price, inc).expect("refused");
            match refusal {
                Applicability::Refused(r) => {
                    prop_assert!(r.what.contains(&text(floor)));
                    prop_assert!(r.what.contains(&text(ceil)));
                }
                other => prop_assert!(false, "unexpected {:?}", other),
            }
        }
    }

    /// Every refusal the control itself can give, reached once, with the rule that names it and
    /// the what / did / next text of NFR-7.4 (Constitution VI: every refusal reason has a test).
    #[test]
    fn every_refusal_reason_is_reachable_and_says_what_it_did_and_what_next() {
        use InstanceState::{Halted, Killed, Running, Starting, Stopped};
        let resume_killed = ControlAction::ResumeKilled { acknowledged: true };
        let resume_drawdown = |peak| ControlAction::ResumeDrawdown {
            peak,
            acknowledged: true,
        };
        let with = |state| ControlFacts { state, ..facts() };
        let no_position = ControlFacts {
            position_qty: Decimal::ZERO,
            ..facts()
        };
        let cases: Vec<(&str, ControlAction, ControlFacts)> = vec![
            (rule::KILL_STATE, kill(), with(Starting)),
            (rule::KILL_STATE, kill(), with(Stopped)),
            (rule::RESUME_STATE, resume_killed.clone(), with(Halted)),
            (rule::RESUME_STATE, resume_killed.clone(), with(Running)),
            (rule::RESUME_STATE, resume_killed.clone(), with(Stopped)),
            (
                rule::RESUME_STATE,
                resume_drawdown(PeakFlag::ResetPeak),
                with(Killed),
            ),
            (
                rule::RESUME_STATE,
                resume_drawdown(PeakFlag::ResetPeak),
                with(Running),
            ),
            (
                rule::RESUME_FLATTEN,
                resume_killed.clone(),
                ControlFacts {
                    flatten_in_progress: true,
                    ..with(Killed)
                },
            ),
            (
                rule::RESUME_AUDIT_HALT,
                resume_killed,
                ControlFacts {
                    audit_halt_active: true,
                    ..with(Killed)
                },
            ),
            (
                rule::RESUME_DAILY_HALT,
                resume_drawdown(PeakFlag::ResetPeak),
                ControlFacts {
                    daily_halt_active: true,
                    ..with(Halted)
                },
            ),
            (
                rule::RESUME_NO_DRAWDOWN_HALT,
                resume_drawdown(PeakFlag::ResetPeak),
                with(Halted),
            ),
            (
                rule::RESUME_DRAWDOWN,
                resume_drawdown(PeakFlag::KeepPeak),
                ControlFacts {
                    drawdown_halt_active: true,
                    drawdown_measured: dec("9"),
                    ..with(Halted)
                },
            ),
            (rule::CLOSE, ControlAction::ClosePosition, with(Stopped)),
            (
                rule::CLOSE,
                ControlAction::ClosePosition,
                ControlFacts {
                    flatten_in_progress: true,
                    ..facts()
                },
            ),
            (
                rule::CLOSE,
                ControlAction::ClosePosition,
                ControlFacts {
                    close_in_progress: true,
                    ..facts()
                },
            ),
            (
                rule::CLOSE,
                ControlAction::ClosePosition,
                no_position.clone(),
            ),
            (
                rule::CLOSE,
                ControlAction::ClosePosition,
                ControlFacts {
                    position_qty: dec("0.0004"),
                    ..facts()
                },
            ),
            (
                rule::CANCEL_ENTRY,
                ControlAction::CancelEntry {
                    order_id: Uuid::nil(),
                },
                facts(),
            ),
            (
                rule::CANCEL_ENTRY,
                ControlAction::CancelEntry {
                    order_id: Uuid::nil(),
                },
                ControlFacts {
                    resting_entry_orders: vec![Uuid::from_u128(1)],
                    ..facts()
                },
            ),
            (rule::TIGHTEN_POSITION, tighten(dec("95")), with(Killed)),
            (rule::TIGHTEN_POSITION, tighten(dec("95")), no_position),
            (
                rule::TIGHTEN_BID,
                tighten(dec("95")),
                ControlFacts {
                    best_bid: None,
                    ..facts()
                },
            ),
            (
                RuleId::StopTightensOnly.as_str(),
                tighten(dec("95")),
                ControlFacts {
                    current_stop: None,
                    ..facts()
                },
            ),
            (rule::TIGHTEN_INCREMENT, tighten(dec("95.005")), facts()),
            (
                rule::TIGHTEN_INCREMENT,
                tighten(dec("95")),
                ControlFacts {
                    price_increment: Decimal::ZERO,
                    ..facts()
                },
            ),
            (
                rule::REQUEST_CYCLE,
                ControlAction::RequestCycle,
                ControlFacts {
                    cycle_running: true,
                    ..facts()
                },
            ),
            (
                rule::REQUEST_CYCLE,
                ControlAction::RequestCycle,
                ControlFacts {
                    position_qty: Decimal::ZERO,
                    ..with(Halted)
                },
            ),
            (
                rule::REQUEST_CYCLE,
                ControlAction::RequestCycle,
                with(Killed),
            ),
            (
                rule::REQUEST_CYCLE,
                ControlAction::RequestCycle,
                with(Stopped),
            ),
        ];
        let mut reached = std::collections::BTreeSet::new();
        for (expected, action, facts) in cases {
            let reason = refused(check(&action, &facts));
            assert_eq!(reason.rule, expected, "{action:?} in {:?}", facts.state);
            for (part, text) in [
                ("what", &reason.what),
                ("did", &reason.did),
                ("next", &reason.next),
            ] {
                assert!(!text.trim().is_empty(), "{expected}: {part} is empty");
            }
            reached.insert(reason.rule);
        }
        for all in [
            rule::KILL_STATE,
            rule::RESUME_STATE,
            rule::RESUME_FLATTEN,
            rule::RESUME_AUDIT_HALT,
            rule::RESUME_DAILY_HALT,
            rule::RESUME_NO_DRAWDOWN_HALT,
            rule::RESUME_DRAWDOWN,
            rule::CLOSE,
            rule::CANCEL_ENTRY,
            rule::TIGHTEN_POSITION,
            rule::TIGHTEN_BID,
            rule::TIGHTEN_INCREMENT,
            rule::REQUEST_CYCLE,
        ] {
            assert!(reached.contains(all), "{all} has no test");
        }
    }
}
