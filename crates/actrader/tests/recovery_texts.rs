//! Feature 014, Operator-facing texts (NFR-7.4): every error and halt message recovery adds says
//! what happened, what the system did and what the Operator does, each as its own sentence part.
//! The three-part shape of `AppError` and the control refusal is enforced by their constructors
//! taking three arguments; this checks that none of them is empty or repeats another part, and
//! that the halt message of `recovery::unsure` names the command that clears it.

use actrader::control::request::{ControlAction, KillChoice, PeakFlag, RefusalReason};
use actrader::control::validate::{Applicability, ControlFacts, check};
use actrader::domain::state::InstanceState;
use actrader::error::AppError;
use actrader::policy::risk_state::UnreconciledCause;
use actrader::recovery::unsure::{self, Unsure};
use rust_decimal::Decimal;
use time::macros::datetime;

fn three_parts(what: &str, did: &str, next: &str, label: &str) {
    for (name, part) in [("what", what), ("did", did), ("next", next)] {
        assert!(!part.trim().is_empty(), "{label}: the {name} part is empty");
    }
    assert!(
        what != did && did != next && what != next,
        "{label}: two parts are the same text"
    );
}

fn app_error(error: &AppError, label: &str) {
    let detail = error.detail();
    three_parts(&detail.what, &detail.done, &detail.fix, label);
}

fn refusal(reason: &RefusalReason, label: &str) {
    three_parts(&reason.what, &reason.did, &reason.next, label);
}

fn facts(state: InstanceState) -> ControlFacts {
    ControlFacts {
        state,
        position_qty: Decimal::ZERO,
        min_quantity: Decimal::new(1, 3),
        position_closed_at: None,
        flatten_in_progress: false,
        close_in_progress: false,
        resting_entry_orders: Vec::new(),
        best_bid: None,
        current_stop: None,
        price_increment: Decimal::new(1, 2),
        cycle_running: false,
        audit_halt_active: false,
        daily_halt_active: false,
        daily_halt: None,
        drawdown_halt_active: false,
        drawdown_measured: Decimal::ZERO,
        drawdown_limit: Decimal::new(10, 0),
        ai_spend_halt: None,
        unreconciled_halt: false,
    }
}

#[test]
fn every_unsure_cause_gives_a_halt_message_in_three_parts() {
    let causes = [
        unsure::from_differences(&[actrader::audit::record::ReconciliationDifference {
            field: "intent".to_owned(),
            records: "act-1".to_owned(),
            venue: "unsettled".to_owned(),
        }])
        .unwrap(),
        unsure::from_differences(&[actrader::audit::record::ReconciliationDifference {
            field: "position.quantity".to_owned(),
            records: "0.010".to_owned(),
            venue: "0.005".to_owned(),
        }])
        .unwrap(),
        unsure::protection_not_confirmed("act-2"),
        unsure::clock_backwards(
            datetime!(2026-12-30 08:00:00 UTC),
            datetime!(2026-12-30 07:00:00 UTC),
        )
        .unwrap(),
        unsure::offline_data_unavailable("the exchange did not answer"),
        Unsure::new(
            UnreconciledCause::StateUnreadable,
            "reading the position record",
            "state/position.json",
            "the file is not valid",
        ),
    ];
    for found in &causes {
        let label = found.cause.as_str();
        three_parts(
            &found.what_happened(),
            &found.what_system_did(),
            &found.what_operator_does("INST"),
            label,
        );
        assert!(
            found
                .what_operator_does("INST")
                .contains("actrader reconcile INST"),
            "{label}: the Operator part must name the command"
        );
        assert!(
            found.what_system_did().contains("No new entry"),
            "{label}: the system part must say entries are held"
        );
        let whole = found.message("INST");
        assert!(whole.contains(&found.what_happened()), "{label}: {whole}");
    }
}

#[test]
fn the_fresh_option_refusal_in_live_mode_is_three_parts() {
    let error = actrader::recovery::choice::check_fresh_allowed(actrader::domain::mode::Mode::Live)
        .unwrap_err();
    app_error(&error, "--fresh in live mode");
}

#[test]
fn every_control_refusal_the_validator_gives_is_three_parts() {
    let states = [
        InstanceState::Starting,
        InstanceState::Running,
        InstanceState::Halted,
        InstanceState::Killed,
        InstanceState::Stopping,
        InstanceState::Stopped,
        InstanceState::Failed,
    ];
    let actions = [
        ControlAction::Reconcile,
        ControlAction::ResumeKilled { acknowledged: true },
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::KeepPeak,
            acknowledged: true,
        },
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        },
        ControlAction::RequestCycle,
    ];
    let mut refused = 0;
    for state in states {
        for action in &actions {
            for (unreconciled, audit) in [(false, false), (true, false), (false, true)] {
                let mut f = facts(state);
                f.unreconciled_halt = unreconciled;
                f.audit_halt_active = audit;
                if let Applicability::Refused(reason) = check(action, &f) {
                    refused += 1;
                    refusal(&reason, &format!("{action:?} in {state:?}"));
                }
            }
        }
    }
    assert!(refused > 0, "the sweep found no refusal to check");
}

#[test]
fn a_resume_of_an_unreconciled_halt_is_refused_with_the_reconcile_command() {
    let mut f = facts(InstanceState::Halted);
    f.unreconciled_halt = true;
    let action = ControlAction::ResumeDrawdown {
        peak: PeakFlag::KeepPeak,
        acknowledged: true,
    };
    let Applicability::Refused(reason) = check(&action, &f) else {
        panic!("an unreconciled halt must refuse a resume");
    };
    refusal(&reason, "resume of an unreconciled halt");
    let whole = format!("{} {}", reason.what, reason.next);
    assert!(whole.contains("actrader reconcile"), "{whole}");
}
