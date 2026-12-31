//! Per-Instance risk state: daily counters, drawdown tracking, loss streaks, cooldowns and halts.
//!
//! Pure: state transitions take the event and the evaluation time as arguments, and use no time
//! source, file or network access.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};

use super::explain::{RESUME_DAILY_RESET, RESUME_OPERATOR};
use super::input::{PolicyLimits, decimal, decimal_opt};
use super::rules;
use crate::domain::interval::Interval;

time::serde::format_description!(day_format, Date, "[year]-[month]-[day]");

/// The sidecar format written by this version (feature 006 added the `OpenPosition` fields
/// `average_entry`, `target_price` and `opened_at`; feature 012 added `ai_spend_30d_armed` and
/// `ai_spend_warning`; feature 014 added `HaltRule::Unreconciled`, which changes no existing
/// field). Format 1 to 3 files still read, with the later fields defaulted.
pub const FORMAT: u32 = 4;

/// The first sidecar format (feature 005).
pub const FORMAT_V1: u32 = 1;

/// A rule that can halt an Instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HaltRule {
    InstanceDailyLoss,
    InstanceDrawdown,
    /// The day's known AI spend reached the daily cap (feature 012). Clears at the daily reset.
    AiSpendDailyCap,
    /// The rolling 30-day AI spend is above the halt percentage of the allocation (feature 012).
    /// Latched: only the Operator's resume clears it.
    #[serde(rename = "ai-spend-30-day")]
    AiSpend30Day,
    /// The Instance's state cannot be trusted after a restart or a failed write (feature 014):
    /// entries are held until the Operator re-runs reconciliation. Neither the daily reset nor
    /// the resume command clears it.
    Unreconciled {
        cause: UnreconciledCause,
    },
}

/// Why an Instance's state is unsure (data-model.md section 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnreconciledCause {
    /// A state file exists but cannot be read.
    StateUnreadable,
    /// A stored chain fails verification.
    IntegrityFailed,
    /// An order intent could not be settled against the venue.
    IntentUnsettled,
    /// The venue and the stored state disagree.
    VenueMismatch,
    /// A durable write failed, so no order may be sent.
    StoreUnwritable,
    /// The wall clock is behind the last recorded liveness time.
    ClockBackwards,
    /// A stored record is of a kind this version does not know.
    UnknownRecordKind,
    /// The data needed to account for the offline period is not available.
    OfflineDataUnavailable,
}

impl UnreconciledCause {
    /// Every cause, in the order of data-model.md section 13.
    pub const ALL: [Self; 8] = [
        Self::StateUnreadable,
        Self::IntegrityFailed,
        Self::IntentUnsettled,
        Self::VenueMismatch,
        Self::StoreUnwritable,
        Self::ClockBackwards,
        Self::UnknownRecordKind,
        Self::OfflineDataUnavailable,
    ];

    /// The cause id as it appears in the trail and in messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StateUnreadable => "state_unreadable",
            Self::IntegrityFailed => "integrity_failed",
            Self::IntentUnsettled => "intent_unsettled",
            Self::VenueMismatch => "venue_mismatch",
            Self::StoreUnwritable => "store_unwritable",
            Self::ClockBackwards => "clock_backwards",
            Self::UnknownRecordKind => "unknown_record_kind",
            Self::OfflineDataUnavailable => "offline_data_unavailable",
        }
    }
}

/// What clears a halt rule, as a property of the rule (the [`Halt`] itself carries the
/// [`ResumeCondition`] the 010 resume command understands).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearsBy {
    /// Automatically at the daily reset.
    DailyReset,
    /// The Operator's resume command.
    Operator,
    /// Only a reconciliation run by the Operator that finds the state consistent or corrects it.
    OperatorReconcile,
}

/// What clears a halt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeCondition {
    /// Automatically at the daily reset, 00:00 universal time.
    DailyReset,
    /// The Operator's resume command with acknowledgement.
    Operator,
}

/// An active halt on entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Halt {
    pub rule: HaltRule,
    /// The measured loss or drawdown, as a percent.
    pub measured: String,
    /// The limit in force, as a percent.
    pub limit: String,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    pub resume: ResumeCondition,
}

/// The open position the risk state tracks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenPosition {
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    /// What the position cost, fees included.
    #[serde(with = "decimal")]
    pub cost_basis: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
    /// Volume-weighted entry fill price, fees excluded (zero when read from a format 1 file).
    #[serde(default, with = "decimal")]
    pub average_entry: Decimal,
    /// The profit target in force, if any.
    #[serde(default, with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    /// First entry fill (absent when read from a format 1 file).
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub opened_at: Option<OffsetDateTime>,
}

/// What the Operator chooses for the drawdown peak when resuming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeakChoice {
    /// Start tracking the peak from the current equity.
    Reset,
    /// Keep the old peak; the halt re-trips only if equity falls below the equity at resume.
    Keep,
}

/// What a risk-state change was, for the trail's `risk_event` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskEventKind {
    HaltTripped,
    HaltCleared,
    DailyReset,
    PendingEntryCancelled,
    OperatorResume,
    ResumeRefused,
}

/// A change to the risk state, returned by the pure transitions. The orchestrator turns each into
/// a `risk_event` trail entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskEvent {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub event: RiskEventKind,
    pub rule: Option<HaltRule>,
    pub measured: Option<String>,
    pub limit: Option<String>,
    pub resume: Option<ResumeCondition>,
    /// Plain-language text.
    pub reason: String,
}

/// Per-Instance risk state, persisted as the `risk_state.json` sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceRiskState {
    /// Sidecar format, always [`FORMAT`].
    pub format: u32,
    /// The Instance capital; `None` or zero makes the percentage rules unavailable.
    #[serde(with = "decimal_opt")]
    pub capital: Option<Decimal>,
    /// Zero in this feature.
    #[serde(with = "decimal")]
    pub set_aside_gains: Decimal,
    /// The UTC day of the last reset.
    #[serde(with = "day_format")]
    pub day: Date,
    /// Capital at the last reset, or at start if later.
    #[serde(with = "decimal")]
    pub capital_day_start: Decimal,
    /// The unrealized result carried across the last reset.
    #[serde(with = "decimal")]
    pub unrealized_at_reset: Decimal,
    /// Net of fees, trades closed since the reset.
    #[serde(with = "decimal")]
    pub realized_today: Decimal,
    #[serde(with = "decimal")]
    pub peak_equity: Decimal,
    /// Set on a keep-peak resume; cleared when equity sets a new peak.
    #[serde(with = "decimal_opt")]
    pub equity_at_resume: Option<Decimal>,
    /// Entries that opened a position since the reset.
    pub entries_today: u32,
    /// A win or break-even resets it to zero.
    pub consecutive_losses: u32,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub third_loss_closed_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub cooldown_until: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_exit_fill_at: Option<OffsetDateTime>,
    pub ai_failure_streak: u32,
    pub position: Option<OpenPosition>,
    pub pending_entry: bool,
    pub active_halts: Vec<Halt>,
    /// The latest closed candle close.
    #[serde(with = "decimal_opt")]
    pub last_mark: Option<Decimal>,
    /// Whether the 30-day AI spend halt can trip: set false by a resume while the spend is above
    /// the limit, true again once it is at or below it (feature 012).
    #[serde(default = "default_armed")]
    pub ai_spend_30d_armed: bool,
    /// Whether the 30-day AI spend warning is raised (feature 012).
    #[serde(default)]
    pub ai_spend_warning: bool,
}

fn default_armed() -> bool {
    true
}

impl InstanceRiskState {
    /// A new Instance's state: the peak and the day-start capital both equal the capital, nothing
    /// has happened yet.
    pub fn fresh(capital: Option<Decimal>, now: OffsetDateTime) -> Self {
        let start = capital.unwrap_or(Decimal::ZERO);
        Self {
            format: FORMAT,
            capital,
            set_aside_gains: Decimal::ZERO,
            day: now.to_offset(time::UtcOffset::UTC).date(),
            capital_day_start: start,
            unrealized_at_reset: Decimal::ZERO,
            realized_today: Decimal::ZERO,
            peak_equity: start,
            equity_at_resume: None,
            entries_today: 0,
            consecutive_losses: 0,
            third_loss_closed_at: None,
            cooldown_until: None,
            last_exit_fill_at: None,
            ai_failure_streak: 0,
            position: None,
            pending_entry: false,
            active_halts: Vec::new(),
            last_mark: None,
            ai_spend_30d_armed: true,
            ai_spend_warning: false,
        }
    }
}

impl InstanceRiskState {
    /// The figures a Decision Record carries: the stored values plus equity, drawdown and the day's
    /// loss. Equity is the day-start capital plus the realized result and the open position's
    /// unrealized result (when a mark is known), less the unrealized result carried across the
    /// last reset. Percents are as the limits state them (`1` is 1 %).
    pub fn summary(&self) -> RiskStateSummary {
        let unrealized = match (&self.position, self.last_mark) {
            (Some(position), Some(mark)) => position.quantity * mark - position.cost_basis,
            _ => Decimal::ZERO,
        };
        let result_today = self.realized_today + unrealized - self.unrealized_at_reset;
        let equity = self.capital_day_start + result_today;
        let percent = |part: Decimal, whole: Decimal| {
            if whole > Decimal::ZERO {
                (part / whole * Decimal::ONE_HUNDRED).max(Decimal::ZERO)
            } else {
                Decimal::ZERO
            }
        };
        RiskStateSummary {
            capital: self.capital,
            equity,
            peak_equity: self.peak_equity,
            drawdown_pct: percent(self.peak_equity - equity, self.peak_equity),
            result_today,
            capital_day_start: self.capital_day_start,
            daily_loss_pct: percent(-result_today, self.capital_day_start),
            entries_today: self.entries_today,
            consecutive_losses: self.consecutive_losses,
            cooldown_until: self.cooldown_until,
            ai_failure_streak: self.ai_failure_streak,
            active_halts: self.active_halts.clone(),
        }
    }
}

/// The figures recorded in a Decision Record at evaluation time: the stored values plus the
/// derived ones. Money and percents as decimal strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskStateSummary {
    #[serde(with = "decimal_opt")]
    pub capital: Option<Decimal>,
    #[serde(with = "decimal")]
    pub equity: Decimal,
    #[serde(with = "decimal")]
    pub peak_equity: Decimal,
    #[serde(with = "decimal")]
    pub drawdown_pct: Decimal,
    #[serde(with = "decimal")]
    pub result_today: Decimal,
    #[serde(with = "decimal")]
    pub capital_day_start: Decimal,
    #[serde(with = "decimal")]
    pub daily_loss_pct: Decimal,
    pub entries_today: u32,
    pub consecutive_losses: u32,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub cooldown_until: Option<OffsetDateTime>,
    pub ai_failure_streak: u32,
    pub active_halts: Vec<Halt>,
}

impl ResumeCondition {
    /// What clears the halt, in plain language.
    pub fn text(self) -> &'static str {
        match self {
            Self::DailyReset => RESUME_DAILY_RESET,
            Self::Operator => RESUME_OPERATOR,
        }
    }
}

impl HaltRule {
    /// The rule id as it appears in the trail and in messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InstanceDailyLoss => "instance-daily-loss",
            Self::InstanceDrawdown => "instance-drawdown",
            Self::AiSpendDailyCap => "ai-spend-daily-cap",
            Self::AiSpend30Day => "ai-spend-30-day",
            Self::Unreconciled { .. } => "unreconciled",
        }
    }

    /// What clears a halt of this rule.
    pub fn clears_by(self) -> ClearsBy {
        match self {
            Self::InstanceDailyLoss | Self::AiSpendDailyCap => ClearsBy::DailyReset,
            Self::InstanceDrawdown | Self::AiSpend30Day => ClearsBy::Operator,
            Self::Unreconciled { .. } => ClearsBy::OperatorReconcile,
        }
    }
}

/// What one assessment of the 30-day AI spend changed (feature 012).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThirtyDayAssessment {
    /// `Some(true)` when the warning was raised, `Some(false)` when it was cleared.
    pub warning: Option<bool>,
    /// The `ai-spend-30-day` halt tripped now.
    pub tripped: bool,
    /// The risk events of the assessment, in order.
    pub events: Vec<RiskEvent>,
}

/// Whether `spend` is strictly above the warning and the halt share of `allocation`, compared
/// exactly (no rounding).
pub fn thirty_day_position(
    spend: Decimal,
    allocation: Decimal,
    thresholds: SpendThresholds,
) -> (bool, bool) {
    let scaled = spend * Decimal::ONE_HUNDRED;
    (
        scaled > allocation * Decimal::from(thresholds.warn_pct),
        scaled > allocation * Decimal::from(thresholds.halt_pct),
    )
}

/// The shares of the allocation, in percent, above which the 30-day AI spend warns and halts.
/// The caller reads them from `spend::WARN_PCT` and `spend::HALT_PCT` and nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendThresholds {
    pub warn_pct: u32,
    pub halt_pct: u32,
}

fn spend_percent_text(spend: Decimal, allocation: Decimal) -> String {
    percent_text(spend * Decimal::ONE_HUNDRED / allocation)
}

/// A resume that cannot be applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeError {
    #[error("no 30-day AI spend halt is active, so there is nothing to resume")]
    NoAiSpendHalt,
    #[error("no drawdown halt is active, so there is nothing to resume")]
    NoDrawdownHalt,
    /// Keeping the peak would trip the halt again at once: the drawdown is still at or over the
    /// limit (feature 010 FR-017). Reset the peak to current equity instead.
    #[error(
        "drawdown {measured} % is beyond the {limit} % limit; keeping the peak would halt again"
    )]
    KeepPeakBeyondLimit { measured: String, limit: String },
}

/// How a finished cycle moves the AI failure streak (research P12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreakEffect {
    /// The cycle was abandoned for a provider failure or a missed deadline.
    Failed,
    /// The cycle was skipped; the streak stays.
    Unchanged,
    /// Any other outcome.
    Cleared,
}

fn percent_text(value: Decimal) -> String {
    value.round_dp(2).normalize().to_string()
}

impl InstanceRiskState {
    /// The open position's unrealized result at the latest mark; zero without one.
    fn unrealized(&self) -> Decimal {
        match (&self.position, self.last_mark) {
            (Some(position), Some(mark)) => position.quantity * mark - position.cost_basis,
            _ => Decimal::ZERO,
        }
    }

    fn equity(&self) -> Decimal {
        self.capital_day_start + self.realized_today + self.unrealized() - self.unrealized_at_reset
    }

    fn has_halt(&self, rule: HaltRule) -> bool {
        self.active_halts.iter().any(|h| h.rule == rule)
    }

    /// Whether any halt on entries is active.
    pub fn is_halted(&self) -> bool {
        !self.active_halts.is_empty()
    }

    /// Why the state is unsure, when an `Unreconciled` halt is active (feature 014, FR-022).
    pub fn unreconciled_cause(&self) -> Option<UnreconciledCause> {
        self.active_halts.iter().find_map(|h| match h.rule {
            HaltRule::Unreconciled { cause } => Some(cause),
            _ => None,
        })
    }

    /// Hold entries because the state cannot be explained. One `Unreconciled` halt at a time: a
    /// new cause replaces the old. Neither the daily reset nor the resume command clears it
    /// (`ClearsBy::OperatorReconcile`). Returns the event to record.
    pub fn hold_unreconciled(
        &mut self,
        cause: UnreconciledCause,
        now: OffsetDateTime,
    ) -> RiskEvent {
        self.active_halts
            .retain(|h| !matches!(h.rule, HaltRule::Unreconciled { .. }));
        let rule = HaltRule::Unreconciled { cause };
        self.active_halts.push(Halt {
            rule,
            measured: String::new(),
            limit: String::new(),
            since: now,
            resume: ResumeCondition::Operator,
        });
        RiskEvent {
            at: now,
            event: RiskEventKind::HaltTripped,
            rule: Some(rule),
            measured: None,
            limit: None,
            resume: Some(ResumeCondition::Operator),
            reason: format!(
                "unreconciled state ({}): entries are blocked until an Operator reconcile finds \
                 the state consistent",
                cause.as_str()
            ),
        }
    }

    /// The Operator's reconcile found the state consistent or corrected it: clear the
    /// `Unreconciled` halt. `None` when there was none. Nothing else clears it.
    pub fn clear_unreconciled(&mut self, now: OffsetDateTime) -> Option<RiskEvent> {
        let index = self
            .active_halts
            .iter()
            .position(|h| matches!(h.rule, HaltRule::Unreconciled { .. }))?;
        let halt = self.active_halts.remove(index);
        Some(RiskEvent {
            at: now,
            event: RiskEventKind::HaltCleared,
            rule: Some(halt.rule),
            measured: None,
            limit: None,
            resume: Some(halt.resume),
            reason: "the Operator's reconciliation found the state consistent".to_owned(),
        })
    }

    /// Bring the state up to `now` at the latest `mark` and return what changed, in order.
    ///
    /// A new UTC day clears the daily-loss halt and restarts the day's counters (a clock that
    /// moves backward changes nothing). The daily loss trips its halt at or above the limit; a new
    /// equity peak ends any keep-peak exemption; the drawdown trips its halt at or above the limit
    /// unless a kept peak exempts it. A halt that trips cancels a pending entry. With no capital
    /// the percentage rules cannot be measured and never trip.
    pub fn assess(
        &mut self,
        now: OffsetDateTime,
        mark: Option<Decimal>,
        limits: &PolicyLimits,
    ) -> Vec<RiskEvent> {
        let mut events = Vec::new();
        if mark.is_some() {
            self.last_mark = mark;
        }
        let today = now.to_offset(time::UtcOffset::UTC).date();
        if today > self.day {
            let equity = self.equity();
            let unrealized = self.unrealized();
            let (cleared, kept): (Vec<Halt>, Vec<Halt>) = std::mem::take(&mut self.active_halts)
                .into_iter()
                .partition(|h| h.resume == ResumeCondition::DailyReset);
            self.active_halts = kept;
            self.day = today;
            self.entries_today = 0;
            self.capital_day_start = equity;
            self.realized_today = Decimal::ZERO;
            self.unrealized_at_reset = unrealized;
            for halt in cleared {
                events.push(RiskEvent {
                    at: now,
                    event: RiskEventKind::HaltCleared,
                    rule: Some(halt.rule),
                    measured: Some(halt.measured),
                    limit: Some(halt.limit),
                    resume: Some(halt.resume),
                    reason: format!(
                        "the {} halt ended at the daily reset, 00:00 universal time",
                        halt.rule.as_str()
                    ),
                });
            }
            events.push(RiskEvent {
                at: now,
                event: RiskEventKind::DailyReset,
                rule: None,
                measured: None,
                limit: None,
                resume: None,
                reason: "daily reset: the day's entry count and loss start again".to_owned(),
            });
        }
        let measurable = self.capital.is_some_and(|c| c > Decimal::ZERO)
            && self.capital_day_start > Decimal::ZERO;
        if !measurable {
            return events;
        }
        let summary = self.summary();
        let mut tripped = false;
        if summary.daily_loss_pct >= limits.instance_daily_loss
            && limits.instance_daily_loss > Decimal::ZERO
            && !self.has_halt(HaltRule::InstanceDailyLoss)
        {
            tripped = true;
            events.push(self.trip(
                now,
                HaltRule::InstanceDailyLoss,
                summary.daily_loss_pct,
                limits.instance_daily_loss,
                ResumeCondition::DailyReset,
            ));
        }
        if summary.equity > self.peak_equity {
            self.peak_equity = summary.equity;
            self.equity_at_resume = None;
        }
        let drawdown = if self.peak_equity > Decimal::ZERO {
            ((self.peak_equity - summary.equity) / self.peak_equity * Decimal::ONE_HUNDRED)
                .max(Decimal::ZERO)
        } else {
            Decimal::ZERO
        };
        let exempt = self.equity_at_resume.is_some_and(|e| summary.equity >= e);
        if drawdown >= limits.instance_drawdown
            && limits.instance_drawdown > Decimal::ZERO
            && !exempt
            && !self.has_halt(HaltRule::InstanceDrawdown)
        {
            tripped = true;
            events.push(self.trip(
                now,
                HaltRule::InstanceDrawdown,
                drawdown,
                limits.instance_drawdown,
                ResumeCondition::Operator,
            ));
        }
        if tripped && self.pending_entry {
            self.pending_entry = false;
            events.push(RiskEvent {
                at: now,
                event: RiskEventKind::PendingEntryCancelled,
                rule: None,
                measured: None,
                limit: None,
                resume: None,
                reason: "the pending entry order was cancelled because a halt tripped; the open position and its stop stay as they are".to_owned(),
            });
        }
        events
    }

    /// Assess the `ai-spend-daily-cap` halt against the UTC day's known AI spend (feature 012,
    /// FR-011): it trips when `day_spend` is at or above `cap` while the cap is enforced, and
    /// clears when the spend is below the cap (the day rolled over, or the cap was raised) or the
    /// cap is no longer enforced. `now` is passed in; the Policy Engine only sees the halt.
    pub fn assess_ai_spend_daily_cap(
        &mut self,
        now: OffsetDateTime,
        day_spend: Decimal,
        cap: Option<Decimal>,
        enforced: bool,
    ) -> Vec<RiskEvent> {
        let reached = enforced && cap.is_some_and(|cap| day_spend >= cap);
        let held = self.has_halt(HaltRule::AiSpendDailyCap);
        let mut events = Vec::new();
        if reached && !held {
            let cap = cap.unwrap_or_default();
            let measured = day_spend.normalize().to_string();
            let limit = cap.normalize().to_string();
            self.active_halts.push(Halt {
                rule: HaltRule::AiSpendDailyCap,
                measured: measured.clone(),
                limit: limit.clone(),
                since: now,
                resume: ResumeCondition::DailyReset,
            });
            events.push(RiskEvent {
                at: now,
                event: RiskEventKind::HaltTripped,
                rule: Some(HaltRule::AiSpendDailyCap),
                reason: format!(
                    "ai-spend-daily-cap halt: spent {measured} of the daily cap {limit}; entries are blocked until {}",
                    ResumeCondition::DailyReset.text()
                ),
                measured: Some(measured),
                limit: Some(limit),
                resume: Some(ResumeCondition::DailyReset),
            });
            if self.pending_entry {
                self.pending_entry = false;
                events.push(RiskEvent {
                    at: now,
                    event: RiskEventKind::PendingEntryCancelled,
                    rule: None,
                    measured: None,
                    limit: None,
                    resume: None,
                    reason: "the pending entry order was cancelled because the daily AI spend cap was reached; the open position and its stop stay as they are".to_owned(),
                });
            }
        } else if !reached && held {
            let (cleared, kept): (Vec<Halt>, Vec<Halt>) = std::mem::take(&mut self.active_halts)
                .into_iter()
                .partition(|h| h.rule == HaltRule::AiSpendDailyCap);
            self.active_halts = kept;
            for halt in cleared {
                events.push(RiskEvent {
                    at: now,
                    event: RiskEventKind::HaltCleared,
                    rule: Some(halt.rule),
                    measured: Some(halt.measured),
                    limit: Some(halt.limit),
                    resume: Some(halt.resume),
                    reason: "the ai-spend-daily-cap halt ended: the day's AI spend is below the daily cap"
                        .to_owned(),
                });
            }
        }
        events
    }

    /// Assess the rolling 30-day AI spend against the allocation (feature 012, FR-015, FR-016).
    ///
    /// `pct = spend / allocation × 100`, exact. The warning is raised on `≤ 2 % → > 2 %` and
    /// cleared on `→ ≤ 2 %`. The `ai-spend-30-day` halt trips only while `armed` and `pct > 5 %`,
    /// and is latched: spend falling back does not clear it, only [`Self::resume_ai_spend`] does.
    /// `armed` becomes true again once `pct ≤ 5 %`. No allocation means no percentage and nothing
    /// to assess.
    pub fn assess_ai_spend_30_day(
        &mut self,
        now: OffsetDateTime,
        spend: Decimal,
        allocation: Decimal,
        thresholds: SpendThresholds,
    ) -> ThirtyDayAssessment {
        let mut assessment = ThirtyDayAssessment::default();
        if allocation <= Decimal::ZERO {
            return assessment;
        }
        let (over_warning, over_halt) = thirty_day_position(spend, allocation, thresholds);
        if over_warning && !self.ai_spend_warning {
            self.ai_spend_warning = true;
            assessment.warning = Some(true);
        } else if !over_warning && self.ai_spend_warning {
            self.ai_spend_warning = false;
            assessment.warning = Some(false);
        }
        if !over_halt {
            self.ai_spend_30d_armed = true;
        }
        if self.ai_spend_30d_armed && over_halt && !self.has_halt(HaltRule::AiSpend30Day) {
            let measured = spend_percent_text(spend, allocation);
            let limit = thresholds.halt_pct.to_string();
            self.active_halts.push(Halt {
                rule: HaltRule::AiSpend30Day,
                measured: measured.clone(),
                limit: limit.clone(),
                since: now,
                resume: ResumeCondition::Operator,
            });
            assessment.events.push(RiskEvent {
                at: now,
                event: RiskEventKind::HaltTripped,
                rule: Some(HaltRule::AiSpend30Day),
                reason: format!(
                    "ai-spend-30-day halt: the last 30 days of AI spend are {measured} % of the allocation, over the {limit} % limit; entries are blocked until {}",
                    ResumeCondition::Operator.text()
                ),
                measured: Some(measured),
                limit: Some(limit),
                resume: Some(ResumeCondition::Operator),
            });
            assessment.tripped = true;
            if self.pending_entry {
                self.pending_entry = false;
                assessment.events.push(RiskEvent {
                    at: now,
                    event: RiskEventKind::PendingEntryCancelled,
                    rule: None,
                    measured: None,
                    limit: None,
                    resume: None,
                    reason: "the pending entry order was cancelled because the 30-day AI spend limit was passed; the open position and its stop stay as they are".to_owned(),
                });
            }
        }
        assessment
    }

    /// The Operator's acknowledged resume after the `ai-spend-30-day` halt: clears only that halt.
    /// While the spend is still above the limit the halt is disarmed, so it trips again only after
    /// the spend has fallen to the limit or below and then passed it.
    pub fn resume_ai_spend(
        &mut self,
        now: OffsetDateTime,
        spend: Decimal,
        allocation: Decimal,
        thresholds: SpendThresholds,
    ) -> Result<RiskEvent, ResumeError> {
        let Some(index) = self
            .active_halts
            .iter()
            .position(|h| h.rule == HaltRule::AiSpend30Day)
        else {
            return Err(ResumeError::NoAiSpendHalt);
        };
        let halt = self.active_halts.remove(index);
        let above =
            allocation > Decimal::ZERO && thirty_day_position(spend, allocation, thresholds).1;
        self.ai_spend_30d_armed = !above;
        Ok(RiskEvent {
            at: now,
            event: RiskEventKind::OperatorResume,
            rule: Some(halt.rule),
            measured: Some(halt.measured),
            limit: Some(halt.limit),
            resume: Some(halt.resume),
            reason: if above {
                "the Operator resumed after the 30-day AI spend halt while the spend is still above the limit; it halts again only after the spend has fallen to the limit and passed it".to_owned()
            } else {
                "the Operator resumed after the 30-day AI spend halt".to_owned()
            },
        })
    }

    pub(crate) fn trip(
        &mut self,
        now: OffsetDateTime,
        rule: HaltRule,
        measured: Decimal,
        limit: Decimal,
        resume: ResumeCondition,
    ) -> RiskEvent {
        let measured = percent_text(measured);
        let limit = limit.normalize().to_string();
        self.active_halts.push(Halt {
            rule,
            measured: measured.clone(),
            limit: limit.clone(),
            since: now,
            resume,
        });
        RiskEvent {
            at: now,
            event: RiskEventKind::HaltTripped,
            rule: Some(rule),
            reason: format!(
                "{} halt: measured {measured} %, limit {limit} %; entries are blocked until {}",
                rule.as_str(),
                resume.text()
            ),
            measured: Some(measured),
            limit: Some(limit),
            resume: Some(resume),
        }
    }

    /// Apply the Operator's resume of a drawdown halt. A reset peak starts tracking from the
    /// current equity; a kept peak stays and is refused while the drawdown is at or over the limit,
    /// so it never re-trips on the spot (feature 010 FR-017).
    pub fn apply_resume(
        &mut self,
        choice: PeakChoice,
        now: OffsetDateTime,
    ) -> Result<RiskEvent, ResumeError> {
        let Some(index) = self
            .active_halts
            .iter()
            .position(|h| h.rule == HaltRule::InstanceDrawdown)
        else {
            return Err(ResumeError::NoDrawdownHalt);
        };
        let equity = self.equity();
        if choice == PeakChoice::Keep {
            let halt = &self.active_halts[index];
            let drawdown = if self.peak_equity > Decimal::ZERO {
                ((self.peak_equity - equity) / self.peak_equity * Decimal::ONE_HUNDRED)
                    .max(Decimal::ZERO)
            } else {
                Decimal::ZERO
            };
            let limit = halt.limit.parse::<Decimal>().unwrap_or_default();
            if drawdown >= limit {
                return Err(ResumeError::KeepPeakBeyondLimit {
                    measured: percent_text(drawdown),
                    limit: halt.limit.clone(),
                });
            }
        }
        let halt = self.active_halts.remove(index);
        match choice {
            PeakChoice::Reset => {
                self.peak_equity = equity;
                self.equity_at_resume = None;
            }
            PeakChoice::Keep => self.equity_at_resume = Some(equity),
        }
        Ok(RiskEvent {
            at: now,
            event: RiskEventKind::OperatorResume,
            rule: Some(halt.rule),
            measured: Some(halt.measured),
            limit: Some(halt.limit),
            resume: Some(halt.resume),
            reason: match choice {
                PeakChoice::Reset => {
                    "the Operator resumed after the drawdown halt and reset the peak".to_owned()
                }
                PeakChoice::Keep => {
                    "the Operator resumed after the drawdown halt and kept the peak".to_owned()
                }
            },
        })
    }

    /// Update the cycle-driven counters after a cycle: the AI failure streak.
    pub fn after_cycle(&mut self, effect: StreakEffect) {
        match effect {
            StreakEffect::Failed => {
                self.ai_failure_streak = self.ai_failure_streak.saturating_add(1)
            }
            StreakEffect::Unchanged => {}
            StreakEffect::Cleared => self.ai_failure_streak = 0,
        }
    }

    /// The loss-streak step when a trade closes: a loss counts, a win or break-even resets it, and
    /// the third consecutive loss starts the cooldown `max(12 × interval, 24 h)`.
    pub fn record_closed_trade(
        &mut self,
        result: Decimal,
        closed_at: OffsetDateTime,
        interval: Interval,
    ) {
        self.realized_today += result;
        self.last_exit_fill_at = Some(closed_at);
        if result < Decimal::ZERO {
            self.consecutive_losses = self.consecutive_losses.saturating_add(1);
            if self.consecutive_losses == rules::COOLDOWN_LOSS_COUNT {
                self.third_loss_closed_at = Some(closed_at);
                self.cooldown_until = Some(
                    closed_at
                        + time::Duration::try_from(rules::cooldown_duration(interval))
                            .unwrap_or_default(),
                );
            }
        } else {
            self.consecutive_losses = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dec(n: i64) -> Decimal {
        Decimal::from(n)
    }
    use time::macros::datetime;

    #[test]
    fn fresh_state_starts_the_peak_and_day_capital_at_the_capital() {
        let now = datetime!(2026-06-01 12:00:00 UTC);
        let s = InstanceRiskState::fresh(Some(dec(1000)), now);
        assert_eq!(s.peak_equity, dec(1000));
        assert_eq!(s.capital_day_start, dec(1000));
        assert_eq!(s.day, now.date());
        assert_eq!(s.format, FORMAT);
        assert!(s.active_halts.is_empty());
        assert!(!s.pending_entry && s.position.is_none());
    }

    #[test]
    fn the_state_round_trips_through_json() {
        let now = datetime!(2026-06-01 12:00:00 UTC);
        let s = InstanceRiskState::fresh(Some(dec(1000)), now);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"day\":\"2026-06-01\""), "{json}");
        let back: InstanceRiskState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn a_missing_capital_gives_a_zero_peak() {
        let s = InstanceRiskState::fresh(None, datetime!(2026-06-01 00:00:00 UTC));
        assert_eq!(s.peak_equity, Decimal::ZERO);
        assert_eq!(s.capital, None);
    }

    fn limits() -> PolicyLimits {
        PolicyLimits {
            risk_per_trade: dec(1),
            position_value_cap: dec(20),
            min_reward_to_risk: dec(2),
            liquidity_fraction: dec(1),
            entries_per_day: 4,
            instance_daily_loss: dec(3),
            instance_drawdown: dec(8),
            spread_limit: dec(1),
        }
    }

    /// 1 unit bought at 1000 (cost 1000) on a 2000 Instance, so each unit of price moves equity 1.
    fn holding() -> InstanceRiskState {
        let mut s = InstanceRiskState::fresh(Some(dec(2000)), datetime!(2026-06-01 10:00:00 UTC));
        s.position = Some(OpenPosition {
            quantity: dec(1),
            cost_basis: dec(1000),
            stop_price: dec(900),
            ..OpenPosition::default()
        });
        s
    }

    const NOON: time::OffsetDateTime = datetime!(2026-06-01 12:00:00 UTC);

    #[test]
    fn daily_loss_trips_at_exactly_the_limit_and_not_below() {
        // 3 % of 2000 = 60: a mark of 940 is exactly 3 %.
        let mut below = holding();
        assert!(below.assess(NOON, Some(dec(941)), &limits()).is_empty());
        assert!(below.active_halts.is_empty());
        let mut at = holding();
        let events = at.assess(NOON, Some(dec(940)), &limits());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, RiskEventKind::HaltTripped);
        assert_eq!(at.active_halts.len(), 1);
        let halt = &at.active_halts[0];
        assert_eq!(halt.rule, HaltRule::InstanceDailyLoss);
        assert_eq!((halt.measured.as_str(), halt.limit.as_str()), ("3", "3"));
        assert_eq!(halt.resume, ResumeCondition::DailyReset);
        // Assessing again does not stack a second halt.
        assert!(at.assess(NOON, Some(dec(930)), &limits()).is_empty());
        assert_eq!(at.active_halts.len(), 1);
    }

    #[test]
    fn drawdown_trips_at_the_limit_and_tracks_the_peak() {
        let mut s = holding();
        // Equity rises to 2200, then falls to 2024: 8 % under the peak of 2200.
        assert!(s.assess(NOON, Some(dec(1200)), &limits()).is_empty());
        assert_eq!(s.peak_equity, dec(2200));
        assert!(s.assess(NOON, Some(dec(1025)), &limits()).is_empty());
        let events = s.assess(NOON, Some(dec(1024)), &limits());
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(s.active_halts[0].rule, HaltRule::InstanceDrawdown);
        assert_eq!(s.active_halts[0].resume, ResumeCondition::Operator);
    }

    #[test]
    fn both_halts_can_trip_in_one_assessment_and_cancel_the_pending_entry() {
        let mut s = holding();
        s.pending_entry = true;
        let events = s.assess(NOON, Some(dec(700)), &limits());
        let kinds: Vec<_> = events.iter().map(|e| e.event).collect();
        assert_eq!(
            kinds,
            [
                RiskEventKind::HaltTripped,
                RiskEventKind::HaltTripped,
                RiskEventKind::PendingEntryCancelled
            ]
        );
        assert_eq!(s.active_halts.len(), 2);
        assert!(!s.pending_entry);
        // The position and its stop are untouched.
        assert_eq!(s.position.as_ref().unwrap().stop_price, dec(900));
    }

    #[test]
    fn the_daily_reset_clears_only_daily_loss_halts_and_the_day_counters() {
        let mut s = holding();
        s.entries_today = 4;
        s.assess(NOON, Some(dec(700)), &limits());
        assert_eq!(s.active_halts.len(), 2);
        let next = datetime!(2026-06-02 00:00:00 UTC);
        let events = s.assess(next, Some(dec(700)), &limits());
        let kinds: Vec<_> = events.iter().map(|e| e.event).collect();
        assert!(kinds.contains(&RiskEventKind::HaltCleared), "{kinds:?}");
        assert!(kinds.contains(&RiskEventKind::DailyReset), "{kinds:?}");
        assert_eq!(s.active_halts.len(), 1);
        assert_eq!(s.active_halts[0].rule, HaltRule::InstanceDrawdown);
        assert_eq!(s.entries_today, 0);
        assert_eq!(s.day, next.date());
        // The day starts from the equity it ends with, and carries the open loss.
        assert_eq!(s.capital_day_start, dec(1700));
        assert_eq!(s.unrealized_at_reset, dec(-300));
    }

    #[test]
    fn a_clock_that_moves_backward_causes_no_reset() {
        let mut s = holding();
        s.entries_today = 2;
        let events = s.assess(
            datetime!(2026-05-31 23:00:00 UTC),
            Some(dec(1000)),
            &limits(),
        );
        assert!(events.is_empty());
        assert_eq!(s.entries_today, 2);
        assert_eq!(s.day, datetime!(2026-06-01 0:00 UTC).date());
    }

    #[test]
    fn resume_reset_peak_starts_the_peak_at_the_current_equity() {
        let mut wide = limits();
        wide.instance_daily_loss = dec(50);
        let mut s = holding();
        s.assess(NOON, Some(dec(700)), &wide);
        let event = s.apply_resume(PeakChoice::Reset, NOON).unwrap();
        assert_eq!(event.event, RiskEventKind::OperatorResume);
        assert!(s.active_halts.is_empty());
        assert_eq!(s.peak_equity, dec(1700));
        assert_eq!(s.equity_at_resume, None);
        // Equity unchanged: no drawdown against the new peak, so no new halt.
        assert!(s.assess(NOON, Some(dec(700)), &wide).is_empty());
    }

    fn drawn_down_to_900() -> InstanceRiskState {
        let mut s = InstanceRiskState::fresh(Some(dec(1000)), datetime!(2026-06-01 10:00:00 UTC));
        s.position = Some(OpenPosition {
            quantity: dec(1),
            cost_basis: dec(1000),
            stop_price: dec(800),
            ..OpenPosition::default()
        });
        // Equity 900 on a peak of 1000 is a 10 % drawdown.
        s.assess(NOON, Some(dec(900)), &wide_limits());
        assert_eq!(s.active_halts.len(), 1);
        s
    }

    fn wide_limits() -> PolicyLimits {
        let mut wide = limits();
        wide.instance_daily_loss = dec(50);
        wide
    }

    #[test]
    fn resume_keep_peak_is_refused_while_the_drawdown_is_at_or_over_the_limit() {
        let mut s = drawn_down_to_900();
        let before = s.clone();
        assert_eq!(
            s.apply_resume(PeakChoice::Keep, NOON),
            Err(ResumeError::KeepPeakBeyondLimit {
                measured: "10".to_owned(),
                limit: "8".to_owned(),
            })
        );
        assert_eq!(s, before, "a refused resume changes nothing");
        // Exactly at the limit is refused too: 920 on a peak of 1000 is 8 %.
        s.assess(NOON, Some(dec(920)), &wide_limits());
        assert!(matches!(
            s.apply_resume(PeakChoice::Keep, NOON),
            Err(ResumeError::KeepPeakBeyondLimit { .. })
        ));
    }

    #[test]
    fn resume_keep_peak_is_accepted_below_the_limit_and_trips_again_beyond_it() {
        let mut s = drawn_down_to_900();
        // Equity recovers to 950: a 5 % drawdown, below the 8 % limit.
        s.assess(NOON, Some(dec(950)), &wide_limits());
        s.apply_resume(PeakChoice::Keep, NOON).unwrap();
        assert_eq!(s.peak_equity, dec(1000));
        assert_eq!(s.equity_at_resume, Some(dec(950)));
        assert!(s.active_halts.is_empty());
        assert!(s.assess(NOON, Some(dec(950)), &wide_limits()).is_empty());
        assert_eq!(s.assess(NOON, Some(dec(899)), &wide_limits()).len(), 1);
    }

    #[test]
    fn a_new_peak_after_a_keep_peak_resume_ends_the_exemption() {
        let mut s = drawn_down_to_900();
        s.assess(NOON, Some(dec(950)), &wide_limits());
        s.apply_resume(PeakChoice::Keep, NOON).unwrap();
        assert!(s.assess(NOON, Some(dec(1100)), &wide_limits()).is_empty());
        assert_eq!(s.peak_equity, dec(1100));
        assert_eq!(s.equity_at_resume, None);
        // 1000 on a peak of 1100 is a 9.1 % drawdown.
        let events = s.assess(NOON, Some(dec(1000)), &wide_limits());
        assert_eq!(events.len(), 1);
        assert_eq!(s.active_halts[0].measured, "9.09");
    }

    #[test]
    fn resume_without_a_drawdown_halt_is_refused() {
        let mut s = holding();
        assert_eq!(
            s.apply_resume(PeakChoice::Reset, NOON),
            Err(ResumeError::NoDrawdownHalt)
        );
        s.assess(NOON, Some(dec(940)), &limits());
        assert_eq!(
            s.apply_resume(PeakChoice::Keep, NOON),
            Err(ResumeError::NoDrawdownHalt)
        );
        assert_eq!(s.active_halts.len(), 1);
    }

    #[test]
    fn without_capital_the_percentage_rules_never_trip() {
        for capital in [None, Some(Decimal::ZERO)] {
            let mut s = InstanceRiskState::fresh(capital, datetime!(2026-06-01 10:00:00 UTC));
            s.realized_today = dec(-500);
            assert!(s.assess(NOON, Some(dec(1)), &limits()).is_empty());
            assert!(s.active_halts.is_empty());
        }
    }

    #[test]
    fn the_ai_streak_counts_failures_holds_on_skips_and_clears() {
        let mut s = holding();
        s.after_cycle(StreakEffect::Failed);
        s.after_cycle(StreakEffect::Failed);
        s.after_cycle(StreakEffect::Unchanged);
        assert_eq!(s.ai_failure_streak, 2);
        s.after_cycle(StreakEffect::Cleared);
        assert_eq!(s.ai_failure_streak, 0);
    }

    #[test]
    fn the_third_consecutive_loss_starts_the_cooldown() {
        let mut s = holding();
        let interval: Interval = "1h".parse().unwrap();
        for hour in 0..3 {
            s.record_closed_trade(dec(-1), NOON + time::Duration::hours(hour), interval);
        }
        let closed = NOON + time::Duration::hours(2);
        assert_eq!(s.third_loss_closed_at, Some(closed));
        assert_eq!(s.cooldown_until, Some(closed + time::Duration::hours(24)));
        s.record_closed_trade(dec(5), closed, interval);
        assert_eq!(s.consecutive_losses, 0);
    }

    #[test]
    fn spend_halt_rules_have_ids_and_resume_conditions() {
        assert_eq!(HaltRule::AiSpendDailyCap.as_str(), "ai-spend-daily-cap");
        assert_eq!(HaltRule::AiSpend30Day.as_str(), "ai-spend-30-day");
        for rule in [HaltRule::AiSpendDailyCap, HaltRule::AiSpend30Day] {
            let json = serde_json::to_string(&rule).unwrap();
            assert_eq!(json, format!("\"{}\"", rule.as_str()));
            assert_eq!(serde_json::from_str::<HaltRule>(&json).unwrap(), rule);
        }
    }

    #[test]
    fn a_fresh_state_has_the_30_day_halt_armed_and_no_warning() {
        let s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        assert!(s.ai_spend_30d_armed);
        assert!(!s.ai_spend_warning);
        assert_eq!(s.format, 4);
    }

    #[test]
    fn an_unreconciled_hold_blocks_entries_and_the_daily_reset_does_not_clear_it() {
        let mut s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        assert!(!s.is_halted());
        s.hold_unreconciled(UnreconciledCause::VenueMismatch, NOON);
        assert!(s.is_halted());
        assert_eq!(
            s.unreconciled_cause(),
            Some(UnreconciledCause::VenueMismatch)
        );
        let next_day = NOON + time::Duration::days(1);
        s.assess(next_day, None, &limits());
        assert_eq!(
            s.unreconciled_cause(),
            Some(UnreconciledCause::VenueMismatch)
        );
    }

    #[test]
    fn an_unreconciled_hold_survives_the_sidecar_and_one_cause_replaces_another() {
        let mut s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        s.hold_unreconciled(UnreconciledCause::IntentUnsettled, NOON);
        s.hold_unreconciled(UnreconciledCause::ClockBackwards, NOON);
        assert_eq!(s.active_halts.len(), 1);
        let back: InstanceRiskState =
            serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(
            back.unreconciled_cause(),
            Some(UnreconciledCause::ClockBackwards)
        );
    }

    #[test]
    fn only_the_reconcile_clear_lifts_an_unreconciled_hold() {
        let mut s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        assert!(s.clear_unreconciled(NOON).is_none());
        s.hold_unreconciled(UnreconciledCause::StoreUnwritable, NOON);
        let event = s.clear_unreconciled(NOON).expect("cleared");
        assert_eq!(event.event, RiskEventKind::HaltCleared);
        assert!(!s.is_halted());
    }

    #[test]
    fn an_unreconciled_halt_round_trips_for_every_cause() {
        for cause in UnreconciledCause::ALL {
            let rule = HaltRule::Unreconciled { cause };
            let json = serde_json::to_value(rule).unwrap();
            assert_eq!(json["unreconciled"]["cause"], cause.as_str());
            assert_eq!(serde_json::from_value::<HaltRule>(json).unwrap(), rule);
            assert_eq!(rule.as_str(), "unreconciled");
            assert_eq!(rule.clears_by(), ClearsBy::OperatorReconcile);

            let halt = Halt {
                rule,
                measured: String::new(),
                limit: String::new(),
                since: NOON,
                resume: ResumeCondition::Operator,
            };
            let mut s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
            s.active_halts.push(halt);
            let text = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<InstanceRiskState>(&text).unwrap(), s);
        }
    }

    #[test]
    fn the_other_rules_keep_their_clearing_and_their_wire_form() {
        assert_eq!(
            HaltRule::InstanceDailyLoss.clears_by(),
            ClearsBy::DailyReset
        );
        assert_eq!(HaltRule::AiSpendDailyCap.clears_by(), ClearsBy::DailyReset);
        assert_eq!(HaltRule::InstanceDrawdown.clears_by(), ClearsBy::Operator);
        assert_eq!(HaltRule::AiSpend30Day.clears_by(), ClearsBy::Operator);
        let json = serde_json::to_string(&HaltRule::InstanceDrawdown).unwrap();
        assert_eq!(json, "\"instance-drawdown\"");
    }

    #[test]
    fn a_format_3_file_reads_as_format_4_unchanged() {
        let mut s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        s.format = 3;
        s.active_halts.push(Halt {
            rule: HaltRule::InstanceDrawdown,
            measured: "9.1".to_owned(),
            limit: "8".to_owned(),
            since: NOON,
            resume: ResumeCondition::Operator,
        });
        let text = serde_json::to_string(&s).unwrap();
        let back: InstanceRiskState = serde_json::from_str(&text).unwrap();
        assert_eq!(
            back, s,
            "the v3 shape deserialises without any field change"
        );
        assert_eq!(back.active_halts[0].rule, HaltRule::InstanceDrawdown);
    }

    #[test]
    fn the_new_fields_default_when_absent_from_json() {
        let s = InstanceRiskState::fresh(Some(dec(1000)), NOON);
        let mut json = serde_json::to_value(&s).unwrap();
        let object = json.as_object_mut().unwrap();
        assert!(object.remove("ai_spend_30d_armed").is_some());
        assert!(object.remove("ai_spend_warning").is_some());
        let back: InstanceRiskState = serde_json::from_value(json).unwrap();
        assert!(back.ai_spend_30d_armed);
        assert!(!back.ai_spend_warning);
    }

    fn trip_spend(s: &mut InstanceRiskState, rule: HaltRule, resume: ResumeCondition) {
        s.trip(NOON, rule, dec(100), dec(5), resume);
    }

    #[test]
    fn the_daily_cap_halt_clears_at_the_daily_reset_and_the_30_day_halt_stays() {
        let mut s = holding();
        trip_spend(
            &mut s,
            HaltRule::AiSpendDailyCap,
            ResumeCondition::DailyReset,
        );
        trip_spend(&mut s, HaltRule::AiSpend30Day, ResumeCondition::Operator);
        assert!(s.is_halted());
        let events = s.assess(
            datetime!(2026-06-02 00:00:00 UTC),
            Some(dec(1000)),
            &limits(),
        );
        let cleared: Vec<_> = events
            .iter()
            .filter(|e| e.event == RiskEventKind::HaltCleared)
            .map(|e| e.rule)
            .collect();
        assert_eq!(cleared, [Some(HaltRule::AiSpendDailyCap)]);
        assert_eq!(s.active_halts.len(), 1);
        assert_eq!(s.active_halts[0].rule, HaltRule::AiSpend30Day);
        assert_eq!(s.active_halts[0].resume, ResumeCondition::Operator);
    }

    #[test]
    fn spend_halts_and_risk_halts_are_independent_reasons() {
        let mut s = holding();
        s.assess(NOON, Some(dec(700)), &limits());
        let risk: Vec<_> = s.active_halts.iter().map(|h| h.rule).collect();
        assert_eq!(
            risk,
            [HaltRule::InstanceDailyLoss, HaltRule::InstanceDrawdown]
        );
        trip_spend(
            &mut s,
            HaltRule::AiSpendDailyCap,
            ResumeCondition::DailyReset,
        );
        trip_spend(&mut s, HaltRule::AiSpend30Day, ResumeCondition::Operator);
        assert_eq!(s.active_halts.len(), 4);
        // Re-assessing neither duplicates nor drops any of them.
        assert!(s.assess(NOON, Some(dec(700)), &limits()).is_empty());
        assert_eq!(s.active_halts.len(), 4);
        // Resuming the drawdown halt leaves both spend halts and the daily-loss halt in place.
        s.apply_resume(PeakChoice::Reset, NOON).unwrap();
        let left: Vec<_> = s.active_halts.iter().map(|h| h.rule).collect();
        assert_eq!(
            left,
            [
                HaltRule::InstanceDailyLoss,
                HaltRule::AiSpendDailyCap,
                HaltRule::AiSpend30Day
            ]
        );
        // The daily reset clears the daily-loss and daily-cap halts together, not the latched one.
        s.assess(
            datetime!(2026-06-02 00:00:00 UTC),
            Some(dec(700)),
            &limits(),
        );
        assert_eq!(s.active_halts.len(), 1);
        assert_eq!(s.active_halts[0].rule, HaltRule::AiSpend30Day);
    }

    #[test]
    fn a_spend_halt_alone_does_not_touch_the_drawdown_tracking() {
        let mut s = holding();
        trip_spend(&mut s, HaltRule::AiSpend30Day, ResumeCondition::Operator);
        s.assess(NOON, Some(dec(1000)), &limits());
        assert!(!s.has_halt(HaltRule::InstanceDrawdown));
        assert!(!s.has_halt(HaltRule::InstanceDailyLoss));
        assert_eq!(
            s.apply_resume(PeakChoice::Reset, NOON),
            Err(ResumeError::NoDrawdownHalt)
        );
        assert!(s.has_halt(HaltRule::AiSpend30Day));
    }

    proptest::proptest! {
        #[test]
        fn assess_is_idempotent_and_halts_never_duplicate(mark in 1i64..3000, hours in 0i64..72) {
            let now = NOON + time::Duration::hours(hours);
            let mut s = holding();
            s.assess(now, Some(dec(mark)), &limits());
            let after_first = s.clone();
            let again = s.assess(now, Some(dec(mark)), &limits());
            proptest::prop_assert!(again.is_empty());
            proptest::prop_assert_eq!(&s, &after_first);
            let rules: Vec<_> = s.active_halts.iter().map(|h| h.rule).collect();
            let mut unique = rules.clone();
            unique.dedup();
            proptest::prop_assert_eq!(rules.len(), unique.len());
        }
    }

    #[test]
    fn the_daily_cap_halt_trips_at_the_cap_and_clears_when_spend_falls_below_it() {
        let mut s = holding();
        let below = s.assess_ai_spend_daily_cap(NOON, dec(299) / dec(100), Some(dec(3)), true);
        assert!(below.is_empty() && !s.is_halted());
        let at = s.assess_ai_spend_daily_cap(NOON, dec(3), Some(dec(3)), true);
        assert_eq!(at[0].event, RiskEventKind::HaltTripped);
        assert_eq!(s.active_halts[0].rule, HaltRule::AiSpendDailyCap);
        assert_eq!(s.active_halts[0].resume, ResumeCondition::DailyReset);
        // Held, not tripped twice.
        assert!(
            s.assess_ai_spend_daily_cap(NOON, dec(4), Some(dec(3)), true)
                .is_empty()
        );
        // The cap raised above the spend clears it.
        let cleared = s.assess_ai_spend_daily_cap(NOON, dec(4), Some(dec(5)), true);
        assert_eq!(cleared[0].event, RiskEventKind::HaltCleared);
        assert!(!s.is_halted());
        // A cap that cannot be enforced never trips.
        assert!(
            s.assess_ai_spend_daily_cap(NOON, dec(9), Some(dec(3)), false)
                .is_empty()
        );
    }

    const T: SpendThresholds = SpendThresholds {
        warn_pct: 2,
        halt_pct: 5,
    };

    #[test]
    fn the_thirty_day_warning_and_halt_trip_only_at_strict_crossings_and_latch() {
        let mut s = holding();
        let allocation = dec(1000);
        let step = |s: &mut InstanceRiskState, spend: &str| {
            s.assess_ai_spend_30_day(NOON, spend.parse().unwrap(), allocation, T)
        };
        assert_eq!(step(&mut s, "19.99").warning, None);
        assert_eq!(step(&mut s, "20.00").warning, None);
        assert_eq!(step(&mut s, "20.01").warning, Some(true));
        assert_eq!(step(&mut s, "50.00").warning, None);
        assert!(!s.is_halted());
        let tripped = step(&mut s, "50.01");
        assert!(tripped.tripped && s.has_halt(HaltRule::AiSpend30Day));
        // Latched: the spend falling clears the warning, not the halt.
        assert_eq!(step(&mut s, "10").warning, Some(false));
        assert!(s.has_halt(HaltRule::AiSpend30Day));
        // A resume while above the limit disarms; no re-trip until it falls to 5 % and passes it.
        let mut s = holding();
        step(&mut s, "60");
        s.resume_ai_spend(NOON, dec(60), allocation, T).unwrap();
        assert!(!s.ai_spend_30d_armed && !s.is_halted());
        assert!(!step(&mut s, "70").tripped && !s.is_halted());
        assert!(!step(&mut s, "50.00").tripped);
        assert!(s.ai_spend_30d_armed);
        assert!(step(&mut s, "50.01").tripped);
        assert_eq!(
            s.resume_ai_spend(NOON, dec(10), allocation, T).map(|_| ()),
            Ok(())
        );
        assert!(s.ai_spend_30d_armed);
        assert_eq!(
            s.resume_ai_spend(NOON, dec(10), allocation, T),
            Err(ResumeError::NoAiSpendHalt)
        );
    }

    #[test]
    fn the_thirty_day_halt_cancels_a_pending_entry_and_keeps_the_position() {
        let mut s = holding();
        s.pending_entry = true;
        let tripped = s.assess_ai_spend_30_day(NOON, dec(51), dec(1000), T);
        assert!(tripped.tripped);
        assert!(!s.pending_entry);
        assert!(
            tripped
                .events
                .iter()
                .any(|e| e.event == RiskEventKind::PendingEntryCancelled)
        );
        assert!(s.position.is_some(), "the open position and its stop stay");
    }
}
