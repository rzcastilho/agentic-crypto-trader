//! Risk panel (data-model.md §5): every limit in force beside what was measured and how close it
//! is, in exact `Decimal`. The panel only shows 005's limits and stored results: "tripped"
//! follows the stored rule result (inclusive bounds), never a re-judgement made here.

use rust_decimal::Decimal;
use serde::{Serialize, Serializer};
use time::OffsetDateTime;

use crate::clock::format_rfc3339;
use crate::config::limits::{LimitKey, format_limit};
use crate::policy::risk_state::{HaltRule, InstanceRiskState};
use crate::policy::rules::RuleId;
use crate::policy::{PolicyEvaluation, ResultKind, RuleResult};

/// The pause the daily AI spend cap puts on entries, while it holds (feature 012, FR-018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpendPause {
    pub message: String,
    /// The next 00:00 UTC, when the pause ends by itself.
    pub resumes_at: String,
    pub measured: String,
    pub cap: String,
    pub what_to_do: String,
}

/// The spend pause in `state` at `now`: present only while the `ai-spend-daily-cap` halt is
/// active, so it is gone after the 00:00 UTC reset.
pub fn spend_pause(state: Option<&InstanceRiskState>, now: OffsetDateTime) -> Option<SpendPause> {
    let halt = state?
        .active_halts
        .iter()
        .find(|halt| halt.rule == HaltRule::AiSpendDailyCap)?;
    Some(SpendPause {
        message: crate::spend::guard::ENTRIES_PAUSED_STATUS.to_owned(),
        resumes_at: format_rfc3339(crate::spend::guard::next_reset(now)),
        measured: halt.measured.clone(),
        cap: halt.limit.clone(),
        what_to_do: crate::spend::guard::ENTRIES_PAUSED_WHAT_TO_DO.to_owned(),
    })
}

/// The warning that the last 30 days of AI spend are above 2 % of the allocation (feature 012,
/// FR-015, FR-018): shown only while the warning is raised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpendWarning {
    pub message: String,
    pub warning_pct: String,
    pub halt_pct: String,
}

/// The 30-day spend warning in `state`: present only while it is raised, gone once the spend is
/// back at or below the warning share.
pub fn spend_warning(state: Option<&InstanceRiskState>) -> Option<SpendWarning> {
    let state = state?;
    if !state.ai_spend_warning {
        return None;
    }
    let (warning, halt) = (crate::spend::WARN_PCT, crate::spend::HALT_PCT);
    Some(SpendWarning {
        message: format!(
            "AI spend warning: the last 30 days of AI spend are above {warning} % of the allocation. \
             Above {halt} % the Instance stops entries until you resume it."
        ),
        warning_pct: warning.to_string(),
        halt_pct: halt.to_string(),
    })
}

/// Said for a per-action limit before any trade was proposed.
pub const MEASURED_WHEN_PROPOSED: &str = "measured when a trade is proposed";

/// A limit is "close" from this share of its maximum.
const CLOSE_AT: Decimal = Decimal::from_parts(8, 0, 0, false, 1);
/// A minimum is "close" below this multiple of it.
const CLOSE_MULTIPLE: Decimal = Decimal::from_parts(125, 0, 0, false, 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Maximum,
    Minimum,
    TimeBased,
    Count,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    WellInside,
    Close,
    Tripped { detail: String },
    NotMeasured { reason: String },
}

impl Status {
    /// The machine name, as `status` in the view-state JSON.
    pub fn code(&self) -> &'static str {
        match self {
            Self::WellInside => "well_inside",
            Self::Close => "close",
            Self::Tripped { .. } => "tripped",
            Self::NotMeasured { .. } => "not_measured",
        }
    }

    /// The words the page shows beside the bar: never colour alone.
    pub fn text(&self) -> String {
        match self {
            Self::WellInside => "well inside".to_owned(),
            Self::Close => "close".to_owned(),
            Self::Tripped { detail } if detail.is_empty() => "tripped".to_owned(),
            Self::Tripped { detail } => format!("tripped — {detail}"),
            Self::NotMeasured { reason } => format!("not measured yet — {reason}"),
        }
    }
}

impl Serialize for Status {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.code())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Measured when a trade is proposed: the latest evaluation, with its time and record.
    PerAction {
        at: Option<String>,
        record: Option<String>,
    },
    InstanceLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RiskPanelEntry {
    pub key: String,
    pub name: String,
    pub limit: String,
    pub measured: Option<String>,
    pub kind: Kind,
    /// Bar width only, 0–100.
    pub fraction_pct: u8,
    pub status: Status,
    pub status_text: String,
    pub scope: Scope,
}

/// How close one measurement is, and the bar width that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closeness {
    pub status: Status,
    pub fraction_pct: u8,
}

/// What was read for one limit.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The measured value; `None` when it could not be measured.
    pub measured: Option<Decimal>,
    /// The stored rule result said fail: the bound was broken, whatever the arithmetic here says.
    pub stored_fail: bool,
    /// For a time-based limit: whether it is in force now, and until when.
    pub active: Option<String>,
    /// Why there is no measurement.
    pub unmeasured: String,
}

fn percent_of(part: Decimal, whole: Decimal) -> u8 {
    if whole <= Decimal::ZERO {
        return if part > Decimal::ZERO { 100 } else { 0 };
    }
    let pct = (part / whole * Decimal::ONE_HUNDRED).clamp(Decimal::ZERO, Decimal::ONE_HUNDRED);
    u8::try_from(pct.trunc().mantissa()).unwrap_or(100)
}

/// Judge `reading` against `limit` (data-model.md §5 closeness):
/// - Maximum and Count: tripped on the stored fail or above the limit; close from 80 % of it.
/// - Minimum: tripped on the stored fail or below it; close below 1.25 × it; the bar is the value
///   against twice the minimum, capped.
/// - TimeBased: tripped while in force.
///
/// Reaching a maximum exactly is the stored result's call (the bound is inclusive).
pub fn closeness(kind: Kind, limit: Decimal, reading: &Reading) -> Closeness {
    if kind == Kind::TimeBased {
        return match &reading.active {
            Some(detail) => Closeness {
                status: Status::Tripped {
                    detail: detail.clone(),
                },
                fraction_pct: 100,
            },
            None => Closeness {
                status: Status::WellInside,
                fraction_pct: 0,
            },
        };
    }
    let Some(value) = reading.measured else {
        return Closeness {
            status: Status::NotMeasured {
                reason: reading.unmeasured.clone(),
            },
            fraction_pct: 0,
        };
    };
    match kind {
        Kind::Maximum | Kind::Count => {
            let tripped = reading.stored_fail || value > limit;
            let close = limit > Decimal::ZERO && value >= limit * CLOSE_AT;
            let status = if tripped {
                Status::Tripped {
                    detail: String::new(),
                }
            } else if close {
                Status::Close
            } else {
                Status::WellInside
            };
            Closeness {
                status,
                fraction_pct: if tripped {
                    percent_of(value, limit).max(100)
                } else {
                    percent_of(value, limit)
                },
            }
        }
        Kind::Minimum => {
            let status = if reading.stored_fail || value < limit {
                Status::Tripped {
                    detail: String::new(),
                }
            } else if value < limit * CLOSE_MULTIPLE {
                Status::Close
            } else {
                Status::WellInside
            };
            Closeness {
                status,
                fraction_pct: percent_of(value, limit * Decimal::TWO),
            }
        }
        Kind::TimeBased => unreachable!("handled above"),
    }
}

/// Everything the panel reads.
pub struct Inputs<'a> {
    /// The limit in force for a key (the Instance's own settings).
    pub limit_of: &'a dyn Fn(LimitKey) -> Decimal,
    pub state: Option<&'a InstanceRiskState>,
    pub latest: Option<&'a PolicyEvaluation>,
    pub now: OffsetDateTime,
}

/// Where a limit's measurement comes from.
enum Source {
    /// A rule of the latest evaluation and the name of the measured figure in it.
    Rule(RuleId, &'static str),
    EntriesToday,
    DailyLoss,
    Drawdown,
    /// Not measured by this Instance on its own, with the reason.
    Never(&'static str),
}

fn source_of(key: LimitKey) -> (Kind, Source) {
    match key {
        LimitKey::RiskPerTrade => (
            Kind::Maximum,
            Source::Rule(RuleId::RiskPerTrade, "max_loss_percent"),
        ),
        LimitKey::PositionValueCap => (
            Kind::Maximum,
            Source::Rule(RuleId::PositionValue, "order_value_percent"),
        ),
        LimitKey::MinRewardToRisk => (
            Kind::Minimum,
            Source::Rule(RuleId::RewardToRisk, "reward_to_risk"),
        ),
        LimitKey::LiquidityFraction => (
            Kind::Maximum,
            Source::Rule(RuleId::Liquidity, "order_value_percent"),
        ),
        LimitKey::SpreadLimit => (
            Kind::Maximum,
            Source::Rule(RuleId::Spread, "spread_percent"),
        ),
        LimitKey::EntriesPerDay => (Kind::Count, Source::EntriesToday),
        LimitKey::InstanceDailyLoss => (Kind::Maximum, Source::DailyLoss),
        LimitKey::InstanceDrawdown => (Kind::Maximum, Source::Drawdown),
        LimitKey::PairExposure => (
            Kind::Maximum,
            Source::Never("measured when a trade is proposed"),
        ),
        LimitKey::PlacementWindow => (
            Kind::Maximum,
            Source::Never("checked each time an order is placed"),
        ),
        LimitKey::ApprovalExpiry => (
            Kind::Maximum,
            Source::Never("checked each time an approval is used"),
        ),
        LimitKey::AccountDailyLoss | LimitKey::AccountDrawdown => (
            Kind::Maximum,
            Source::Never("an account-wide limit, not measured by one Instance"),
        ),
    }
}

fn is_per_action(source: &Source) -> bool {
    matches!(source, Source::Rule(..))
}

fn rule_result(evaluation: &PolicyEvaluation, rule: RuleId) -> Option<&RuleResult> {
    evaluation.results.iter().find(|r| r.rule == rule)
}

fn limit_text(kind: Kind, key: LimitKey, value: Decimal) -> String {
    let text = format_limit(key, value);
    match kind {
        Kind::Maximum | Kind::Count => format!("≤ {text}"),
        Kind::Minimum => format!("≥ {text}"),
        Kind::TimeBased => text,
    }
}

fn reading_of(source: &Source, inputs: &Inputs<'_>) -> (Reading, Option<String>) {
    let unmeasured = |reason: &str| Reading {
        unmeasured: reason.to_owned(),
        ..Reading::default()
    };
    match source {
        Source::Rule(rule, figure) => {
            let Some(result) = inputs.latest.and_then(|e| rule_result(e, *rule)) else {
                return (unmeasured(MEASURED_WHEN_PROPOSED), None);
            };
            let stored_fail = result.result == ResultKind::Fail;
            let value = result
                .measured
                .get(*figure)
                .and_then(|v| v.parse::<Decimal>().ok());
            let reading = match (value, &result.unavailable) {
                (Some(value), _) => Reading {
                    measured: Some(value),
                    stored_fail,
                    ..Reading::default()
                },
                (None, Some(why)) => unmeasured(why),
                (None, None) => unmeasured("the last evaluation did not measure it"),
            };
            (reading, value.map(|v| v.normalize().to_string()))
        }
        Source::EntriesToday => match inputs.state {
            Some(state) => {
                let value = Decimal::from(state.entries_today);
                (
                    Reading {
                        measured: Some(value),
                        ..Reading::default()
                    },
                    Some(value.to_string()),
                )
            }
            None => (unmeasured("no risk evaluation yet"), None),
        },
        Source::DailyLoss | Source::Drawdown => match inputs.state {
            Some(state) => {
                let summary = state.summary();
                let (value, rule) = if matches!(source, Source::DailyLoss) {
                    (summary.daily_loss_pct, HaltRule::InstanceDailyLoss)
                } else {
                    (summary.drawdown_pct, HaltRule::InstanceDrawdown)
                };
                let stored_fail = state.active_halts.iter().any(|h| h.rule == rule);
                (
                    Reading {
                        measured: Some(value),
                        stored_fail,
                        ..Reading::default()
                    },
                    Some(format!("{}%", value.round_dp(2).normalize())),
                )
            }
            None => (unmeasured("no risk evaluation yet"), None),
        },
        Source::Never(reason) => (unmeasured(reason), None),
    }
}

fn entry(key: LimitKey, inputs: &Inputs<'_>) -> RiskPanelEntry {
    let (kind, source) = source_of(key);
    let limit = (inputs.limit_of)(key);
    let (reading, shown) = reading_of(&source, inputs);
    let Closeness {
        status,
        fraction_pct,
    } = closeness(kind, limit, &reading);
    let scope = if is_per_action(&source) {
        Scope::PerAction {
            at: inputs
                .latest
                .filter(
                    |e| matches!(&source, Source::Rule(rule, _) if rule_result(e, *rule).is_some()),
                )
                .map(|e| format_rfc3339(e.evaluated_at)),
            record: inputs
                .latest
                .filter(
                    |e| matches!(&source, Source::Rule(rule, _) if rule_result(e, *rule).is_some()),
                )
                .map(|e| format!("/records/{}", e.cycle_id)),
        }
    } else {
        Scope::InstanceLevel
    };
    RiskPanelEntry {
        key: key.key().to_owned(),
        name: key.spec().label.to_owned(),
        limit: limit_text(kind, key, limit),
        measured: shown,
        kind,
        fraction_pct,
        status_text: status.text(),
        status,
        scope,
    }
}

/// The loss cooldown after repeated losses: time-based, in force until `cooldown_until`.
fn cooldown(inputs: &Inputs<'_>) -> RiskPanelEntry {
    let until = inputs
        .state
        .and_then(|s| s.cooldown_until)
        .filter(|at| *at > inputs.now);
    let reading = Reading {
        active: until.map(|at| format!("until {}", format_rfc3339(at))),
        ..Reading::default()
    };
    let Closeness {
        status,
        fraction_pct,
    } = closeness(Kind::TimeBased, Decimal::ZERO, &reading);
    RiskPanelEntry {
        key: "loss_cooldown".to_owned(),
        name: "loss cooldown".to_owned(),
        limit: "no new entry after repeated losses".to_owned(),
        measured: Some(until.map_or_else(|| "none".to_owned(), format_rfc3339)),
        kind: Kind::TimeBased,
        fraction_pct,
        status_text: status.text(),
        status,
        scope: Scope::InstanceLevel,
    }
}

/// One entry per [`LimitKey`] in table order, then the loss cooldown. Nothing is ever omitted: a
/// limit that cannot be measured says why.
pub fn entries(inputs: &Inputs<'_>) -> Vec<RiskPanelEntry> {
    let mut out: Vec<RiskPanelEntry> = LimitKey::ALL.iter().map(|k| entry(*k, inputs)).collect();
    out.push(cooldown(inputs));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn d(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn read(value: &str) -> Reading {
        Reading {
            measured: Some(d(value)),
            ..Reading::default()
        }
    }

    fn judge(kind: Kind, limit: &str, value: &str) -> Closeness {
        closeness(kind, d(limit), &read(value))
    }

    fn tripped(status: &Status) -> bool {
        matches!(status, Status::Tripped { .. })
    }

    #[test]
    fn a_maximum_is_well_inside_below_80_percent_and_close_from_80() {
        assert_eq!(judge(Kind::Maximum, "1", "0.79").status, Status::WellInside);
        assert_eq!(judge(Kind::Maximum, "1", "0.8").status, Status::Close);
        let c = judge(Kind::Maximum, "1", "0.85");
        assert_eq!(c.status, Status::Close);
        assert_eq!(c.fraction_pct, 85);
        assert_eq!(judge(Kind::Maximum, "1", "0.79").fraction_pct, 79);
    }

    #[test]
    fn exactly_at_the_maximum_follows_the_stored_result() {
        // The bound is inclusive: equal is a pass unless the stored rule result says fail.
        let pass = closeness(Kind::Maximum, d("1"), &read("1"));
        assert_eq!(pass.status, Status::Close);
        assert_eq!(pass.fraction_pct, 100);
        let fail = closeness(
            Kind::Maximum,
            d("1"),
            &Reading {
                stored_fail: true,
                ..read("1")
            },
        );
        assert!(tripped(&fail.status));
        assert_eq!(fail.fraction_pct, 100);
    }

    #[test]
    fn over_the_maximum_is_tripped_and_the_bar_is_capped() {
        let c = judge(Kind::Maximum, "1", "1.7");
        assert!(tripped(&c.status));
        assert_eq!(c.fraction_pct, 100);
    }

    #[test]
    fn a_minimum_is_tripped_below_close_below_125_percent_and_the_bar_is_against_twice_it() {
        let low = judge(Kind::Minimum, "1.5", "1.49");
        assert!(tripped(&low.status));
        assert_eq!(judge(Kind::Minimum, "1.5", "1.5").status, Status::Close);
        assert_eq!(judge(Kind::Minimum, "1.5", "1.87").status, Status::Close);
        assert_eq!(
            judge(Kind::Minimum, "1.5", "1.875").status,
            Status::WellInside
        );
        assert_eq!(judge(Kind::Minimum, "1.5", "3").fraction_pct, 100);
        assert_eq!(judge(Kind::Minimum, "1.5", "6").fraction_pct, 100, "capped");
        assert_eq!(judge(Kind::Minimum, "1.5", "1.5").fraction_pct, 50);
        let stored = closeness(
            Kind::Minimum,
            d("1.5"),
            &Reading {
                stored_fail: true,
                ..read("2")
            },
        );
        assert!(tripped(&stored.status), "the stored fail wins");
    }

    #[test]
    fn a_time_based_limit_is_tripped_while_active() {
        let on = closeness(
            Kind::TimeBased,
            Decimal::ZERO,
            &Reading {
                active: Some("until 2026-12-21T11:00:00Z".into()),
                ..Reading::default()
            },
        );
        assert!(tripped(&on.status));
        assert!(on.status.text().contains("until 2026-12-21T11:00:00Z"));
        let off = closeness(Kind::TimeBased, Decimal::ZERO, &Reading::default());
        assert_eq!(off.status, Status::WellInside);
    }

    #[test]
    fn a_count_is_judged_as_a_maximum() {
        assert_eq!(judge(Kind::Count, "4", "2").status, Status::WellInside);
        assert_eq!(judge(Kind::Count, "4", "4").status, Status::Close);
        let over = closeness(
            Kind::Count,
            d("4"),
            &Reading {
                stored_fail: true,
                ..read("4")
            },
        );
        assert!(tripped(&over.status));
        assert_eq!(judge(Kind::Count, "4", "3").fraction_pct, 75);
    }

    #[test]
    fn unmeasured_says_why_and_never_looks_safe() {
        let c = closeness(
            Kind::Maximum,
            d("1"),
            &Reading {
                unmeasured: "no price".into(),
                ..Reading::default()
            },
        );
        assert_eq!(
            c.status,
            Status::NotMeasured {
                reason: "no price".into()
            }
        );
        assert_eq!(c.fraction_pct, 0);
        assert_eq!(c.status.text(), "not measured yet — no price");
    }

    fn limit_of(key: LimitKey) -> Decimal {
        key.spec().default
    }

    #[test]
    fn every_limit_is_present_even_with_no_state_and_no_evaluation() {
        let list = entries(&Inputs {
            limit_of: &limit_of,
            state: None,
            latest: None,
            now: datetime!(2026-12-21 10:00:00 UTC),
        });
        for key in LimitKey::ALL {
            let entry = list.iter().find(|e| e.key == key.key()).expect("present");
            assert!(
                matches!(entry.status, Status::NotMeasured { .. }),
                "{}: {:?}",
                entry.key,
                entry.status
            );
        }
        assert_eq!(list.len(), LimitKey::ALL.len() + 1);
        let risk = list.iter().find(|e| e.key == "risk_per_trade").unwrap();
        assert_eq!(risk.limit, "≤ 1%");
        assert_eq!(
            risk.scope,
            Scope::PerAction {
                at: None,
                record: None
            }
        );
        assert!(risk.status_text.contains(MEASURED_WHEN_PROPOSED));
        let rr = list.iter().find(|e| e.key == "min_reward_to_risk").unwrap();
        assert_eq!(rr.limit, "≥ 1.5");
    }

    #[test]
    fn the_spend_pause_shows_only_while_the_daily_cap_halt_holds() {
        use crate::policy::risk_state::{Halt, ResumeCondition};
        use time::macros::datetime;
        let now = datetime!(2026-12-20 21:30:00 UTC);
        let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), now);
        assert_eq!(spend_pause(Some(&state), now), None);
        state.active_halts.push(Halt {
            rule: HaltRule::AiSpendDailyCap,
            measured: "3.02".to_owned(),
            limit: "3".to_owned(),
            since: now,
            resume: ResumeCondition::DailyReset,
        });
        let pause = spend_pause(Some(&state), now).expect("a pause");
        assert!(pause.message.contains("resumes at 00:00 UTC"));
        assert_eq!(pause.resumes_at, "2026-12-21T00:00:00Z");
        assert!(pause.what_to_do.contains("raise the daily AI spend cap"));
        state.active_halts.clear();
        assert_eq!(spend_pause(Some(&state), now), None);
    }

    #[test]
    fn instance_level_limits_read_the_risk_state_and_halts_trip_them() {
        use crate::policy::risk_state::{Halt, ResumeCondition};
        let now = datetime!(2026-12-21 10:00:00 UTC);
        let mut state = InstanceRiskState::fresh(Some(d("1000")), now);
        state.entries_today = 4;
        state.realized_today = d("-31.2");
        state.active_halts.push(Halt {
            rule: HaltRule::InstanceDailyLoss,
            measured: "3.12".into(),
            limit: "3".into(),
            since: now,
            resume: ResumeCondition::DailyReset,
        });
        let list = entries(&Inputs {
            limit_of: &limit_of,
            state: Some(&state),
            latest: None,
            now,
        });
        let by = |key: &str| list.iter().find(|e| e.key == key).unwrap();
        assert_eq!(by("entries_per_day").measured.as_deref(), Some("4"));
        assert_eq!(by("entries_per_day").status, Status::Close);
        assert!(tripped(&by("instance_daily_loss").status));
        assert_eq!(by("instance_daily_loss").scope, Scope::InstanceLevel);
        assert_eq!(by("instance_drawdown").status, Status::WellInside);
    }

    #[test]
    fn a_cooldown_in_the_future_trips_the_cooldown_entry() {
        let now = datetime!(2026-12-21 10:00:00 UTC);
        let mut state = InstanceRiskState::fresh(Some(d("1000")), now);
        state.cooldown_until = Some(datetime!(2026-12-21 12:00:00 UTC));
        let list = entries(&Inputs {
            limit_of: &limit_of,
            state: Some(&state),
            latest: None,
            now,
        });
        let c = list.iter().find(|e| e.key == "loss_cooldown").unwrap();
        assert!(tripped(&c.status));
    }
}
