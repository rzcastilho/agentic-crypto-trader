//! Pure halt notice and killed banner derived from risk state and the folded kill progress.
//!
//! A halted Instance says why: the rule, what it measures now, the limit, when it tripped and what
//! resumes it (data-model.md §7). A killed one says who killed it, how and how far a flatten got.
//! Nothing here is stored: the banner is rebuilt from the Instance's own records on every read,
//! so the dashboard, `status`, `risk` and a reopened page show the same thing. The clock is
//! injected through `now`; every string is meant to be rendered as escaped plain text.

use rust_decimal::Decimal;
use serde::Serialize;
use time::{Duration, OffsetDateTime};

use super::request::{KillChoice, KillStatus, Origin};
use crate::clock::format_rfc3339;
use crate::domain::state::InstanceState;
use crate::policy::risk_state::{Halt, HaltRule, RiskStateSummary};

/// What the Operator has to do, or wait for, before entries are allowed again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResumeConditionView {
    /// A daily-loss halt clears by itself at the next UTC midnight.
    DailyReset {
        at: String,
        in_seconds: i64,
        text: String,
    },
    /// A drawdown halt needs the Operator to resume and choose what happens to the peak.
    NeedsResumePeakChoice { text: String },
    /// The trail cannot be written; nothing resumes it.
    AuditUnwritable { text: String },
}

/// One halt as the banner shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HaltNotice {
    pub rule_id: String,
    pub rule_name: String,
    /// What the rule measures now (a percent), or at the trip when no live figure is known.
    pub measured: String,
    pub limit: String,
    pub tripped_at: String,
    pub resume_condition: ResumeConditionView,
    /// True while a position exists: its stop, target and manual close keep working.
    pub exits_allowed: bool,
}

/// A kill in force as the banner shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KilledBanner {
    pub choice: &'static str,
    pub origin: String,
    pub at: String,
    pub position_qty: Option<String>,
    pub open_orders: usize,
    /// `none: the positions were kept`, `confirmed`, or what is still unconfirmed.
    pub flatten: String,
    pub residual: Option<String>,
}

/// The banner over an Instance page: halts, and the kill when there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Banner {
    pub halts: Vec<HaltNotice>,
    pub killed: Option<KilledBanner>,
}

/// What the banner is derived from.
pub struct BannerInput<'a> {
    pub state: InstanceState,
    pub halts: &'a [Halt],
    /// The live figures, so `measured` follows the Instance between trips.
    pub summary: Option<&'a RiskStateSummary>,
    /// Halted with no policy halt: the trail could not be written (003 FR-022).
    pub audit_unwritable: bool,
    pub kill: Option<&'a KillStatus>,
    pub position_qty: Decimal,
    pub open_orders: usize,
    pub now: OffsetDateTime,
}

/// The next daily reset: 00:00 UTC after `now`.
pub fn next_daily_reset(now: OffsetDateTime) -> OffsetDateTime {
    now.date()
        .next_day()
        .map_or(now + Duration::days(1), |d| d.midnight().assume_utc())
}

fn percent(value: Decimal) -> String {
    value.round_dp(2).normalize().to_string()
}

fn notice(halt: &Halt, input: &BannerInput<'_>) -> HaltNotice {
    let live = input.summary.and_then(|s| match halt.rule {
        HaltRule::InstanceDailyLoss => Some(s.daily_loss_pct),
        HaltRule::InstanceDrawdown => Some(s.drawdown_pct),
        // The spend halts measure AI spend, which the risk summary does not carry.
        HaltRule::AiSpendDailyCap | HaltRule::AiSpend30Day | HaltRule::Unreconciled { .. } => None,
    });
    let reset = next_daily_reset(input.now);
    let resume_condition = match halt.rule {
        HaltRule::InstanceDailyLoss | HaltRule::AiSpendDailyCap => ResumeConditionView::DailyReset {
            at: format_rfc3339(reset),
            in_seconds: (reset - input.now).whole_seconds(),
            text: "clears by itself at the daily reset, 00:00 universal time".to_owned(),
        },
        HaltRule::InstanceDrawdown => ResumeConditionView::NeedsResumePeakChoice {
            text: "resume as the Operator and choose: reset the peak to current equity, or keep it (only allowed once the drawdown is under the limit)".to_owned(),
        },
        // No dedicated view yet: the Operator resumes with an acknowledgement of the spend.
        HaltRule::AiSpend30Day => ResumeConditionView::NeedsResumePeakChoice {
            text: "resume as the Operator and acknowledge the AI spend of the last 30 days".to_owned(),
        },
        // Resume does not clear it; a dedicated view comes with the reconcile command (US3).
        HaltRule::Unreconciled { .. } => ResumeConditionView::AuditUnwritable {
            text: "re-run reconciliation as the Operator (actrader reconcile)".to_owned(),
        },
    };
    HaltNotice {
        rule_id: halt.rule.as_str().to_owned(),
        rule_name: match halt.rule {
            HaltRule::InstanceDailyLoss => "Daily loss limit",
            HaltRule::InstanceDrawdown => "Drawdown limit",
            HaltRule::AiSpendDailyCap => "AI daily spend cap",
            HaltRule::AiSpend30Day => "AI 30-day spend limit",
            HaltRule::Unreconciled { .. } => "Unreconciled state",
        }
        .to_owned(),
        measured: live.map_or_else(|| halt.measured.clone(), percent),
        limit: halt.limit.clone(),
        tripped_at: format_rfc3339(halt.since),
        resume_condition,
        exits_allowed: input.position_qty > Decimal::ZERO,
    }
}

fn audit_notice(input: &BannerInput<'_>) -> HaltNotice {
    HaltNotice {
        rule_id: "audit-trail-unwritable".to_owned(),
        rule_name: "Audit trail unwritable".to_owned(),
        measured: "not writable".to_owned(),
        limit: "writable".to_owned(),
        tripped_at: String::new(),
        resume_condition: ResumeConditionView::AuditUnwritable {
            text:
                "resume cannot clear this halt: stop the Instance, fix the trail, start a new one"
                    .to_owned(),
        },
        exits_allowed: input.position_qty > Decimal::ZERO,
    }
}

fn killed(kill: &KillStatus, input: &BannerInput<'_>) -> KilledBanner {
    KilledBanner {
        choice: match kill.choice {
            KillChoice::KeepPositions => "keep_positions",
            KillChoice::Flatten => "flatten",
        },
        origin: match &kill.origin {
            Origin::Dashboard { session } => format!("dashboard, session {session}"),
            Origin::CommandLine => "command line".to_owned(),
        },
        at: format_rfc3339(kill.at),
        position_qty: (input.position_qty > Decimal::ZERO)
            .then(|| input.position_qty.normalize().to_string()),
        open_orders: input.open_orders,
        flatten: kill.flatten.clone(),
        residual: kill.residual.map(|r| r.normalize().to_string()),
    }
}

/// The banner for `input`; `None` unless the Instance is Halted or Killed.
pub fn derive(input: &BannerInput<'_>) -> Option<Banner> {
    match input.state {
        InstanceState::Halted => {
            let mut halts: Vec<HaltNotice> = input.halts.iter().map(|h| notice(h, input)).collect();
            if input.audit_unwritable || halts.is_empty() {
                halts.push(audit_notice(input));
            }
            Some(Banner {
                halts,
                killed: None,
            })
        }
        InstanceState::Killed => Some(Banner {
            halts: input.halts.iter().map(|h| notice(h, input)).collect(),
            killed: input.kill.map(|k| killed(k, input)),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::risk_state::ResumeCondition;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-06-01 21:30:00 UTC);

    fn halt(rule: HaltRule) -> Halt {
        Halt {
            rule,
            measured: "9.1".to_owned(),
            limit: "8".to_owned(),
            since: datetime!(2026-06-01 12:00:00 UTC),
            resume: match rule {
                HaltRule::InstanceDailyLoss | HaltRule::AiSpendDailyCap => {
                    ResumeCondition::DailyReset
                }
                HaltRule::InstanceDrawdown
                | HaltRule::AiSpend30Day
                | HaltRule::Unreconciled { .. } => ResumeCondition::Operator,
            },
        }
    }

    fn input<'a>(state: InstanceState, halts: &'a [Halt]) -> BannerInput<'a> {
        BannerInput {
            state,
            halts,
            summary: None,
            audit_unwritable: false,
            kill: None,
            position_qty: Decimal::ZERO,
            open_orders: 0,
            now: NOW,
        }
    }

    #[test]
    fn absent_unless_halted_or_killed() {
        let halts = [halt(HaltRule::InstanceDrawdown)];
        for state in [
            InstanceState::Starting,
            InstanceState::Running,
            InstanceState::Stopping,
            InstanceState::Stopped,
            InstanceState::Failed,
        ] {
            assert_eq!(derive(&input(state, &halts)), None, "{state:?}");
        }
    }

    #[test]
    fn a_drawdown_halt_names_rule_measured_limit_time_and_condition() {
        let halts = [halt(HaltRule::InstanceDrawdown)];
        let banner = derive(&input(InstanceState::Halted, &halts)).unwrap();
        let notice = &banner.halts[0];
        assert_eq!(notice.rule_id, "instance-drawdown");
        assert_eq!(notice.measured, "9.1");
        assert_eq!(notice.limit, "8");
        assert_eq!(notice.tripped_at, "2026-06-01T12:00:00Z");
        assert!(matches!(
            notice.resume_condition,
            ResumeConditionView::NeedsResumePeakChoice { .. }
        ));
        assert!(!notice.exits_allowed, "no position");
    }

    #[test]
    fn a_daily_halt_counts_down_to_the_next_utc_midnight() {
        let halts = [halt(HaltRule::InstanceDailyLoss)];
        let mut i = input(InstanceState::Halted, &halts);
        i.position_qty = Decimal::ONE;
        let banner = derive(&i).unwrap();
        let notice = &banner.halts[0];
        assert!(notice.exits_allowed);
        match &notice.resume_condition {
            ResumeConditionView::DailyReset { at, in_seconds, .. } => {
                assert_eq!(at, "2026-06-02T00:00:00Z");
                assert_eq!(*in_seconds, 2 * 3600 + 30 * 60);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_live_figure_replaces_the_figure_at_the_trip() {
        let halts = [halt(HaltRule::InstanceDrawdown)];
        let mut state = crate::policy::risk_state::InstanceRiskState::fresh(
            Some(Decimal::from(1000)),
            datetime!(2026-06-01 10:00:00 UTC),
        );
        state.peak_equity = Decimal::from(1100);
        state.capital_day_start = Decimal::from(1000);
        let summary = state.summary();
        let mut i = input(InstanceState::Halted, &halts);
        i.summary = Some(&summary);
        let banner = derive(&i).unwrap();
        assert_eq!(banner.halts[0].measured, "9.09");
    }

    #[test]
    fn a_halted_instance_with_no_policy_halt_is_the_audit_halt() {
        let banner = derive(&input(InstanceState::Halted, &[])).unwrap();
        assert!(matches!(
            banner.halts[0].resume_condition,
            ResumeConditionView::AuditUnwritable { .. }
        ));
    }

    #[test]
    fn a_killed_instance_shows_the_kill() {
        let kill = KillStatus {
            choice: KillChoice::Flatten,
            origin: Origin::CommandLine,
            at: datetime!(2026-06-01 20:00:00 UTC),
            flatten: "unconfirmed: waiting for a price".to_owned(),
            residual: None,
        };
        let mut i = input(InstanceState::Killed, &[]);
        i.kill = Some(&kill);
        i.position_qty = Decimal::new(4173, 3);
        i.open_orders = 2;
        let banner = derive(&i).unwrap();
        let killed = banner.killed.unwrap();
        assert_eq!(killed.choice, "flatten");
        assert_eq!(killed.origin, "command line");
        assert_eq!(killed.position_qty.as_deref(), Some("4.173"));
        assert_eq!(killed.open_orders, 2);
        assert!(killed.flatten.starts_with("unconfirmed"));
    }
}
