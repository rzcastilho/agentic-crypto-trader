//! The autonomy threshold: the largest order value that proceeds without asking, its default
//! per mode, and the confirmed raise of it (data-model.md `AutonomyThreshold`, `ThresholdState`,
//! `PendingRaise`).
//!
//! Pure: no clock and no random source here. Times arrive as values and confirmation tokens come
//! from an injected [`TokenSource`] (FR-031).

use std::cmp::Ordering;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::domain::mode::Mode;
use crate::exchange::types::TradingRules;

/// How long a raise confirmation token stays valid. A plan default, not an Operator setting.
pub const RAISE_TOKEN_VALIDITY: Duration = Duration::minutes(5);

/// The text of `AutonomyThreshold::Unlimited` in forms, trail entries and JSON.
pub const UNLIMITED: &str = "unlimited";

/// The largest order value an entry may have and still proceed without the Operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutonomyThreshold {
    /// Every entry proceeds.
    Unlimited,
    /// Entries whose order value is at most this amount (quote currency) proceed.
    Limit(Decimal),
}

impl AutonomyThreshold {
    /// The value an Instance starts with: paper and backtest never wait, live always waits
    /// (FR-002).
    pub fn default_for(mode: Mode) -> Self {
        match mode {
            Mode::Paper | Mode::Backtest => Self::Unlimited,
            Mode::Live => Self::Limit(Decimal::ZERO),
        }
    }

    /// Whether an entry of `order_value` proceeds without asking. Inclusive at equality (FR-001).
    pub fn admits(self, order_value: Decimal) -> bool {
        match self {
            Self::Unlimited => true,
            Self::Limit(limit) => order_value <= limit,
        }
    }

    /// Whether moving from `self` to `new` lets more entries through (FR-004).
    pub fn is_raise(self, new: Self) -> bool {
        new > self
    }

    /// Parse the Operator's input: `unlimited` (any case) or an exact decimal that is not
    /// negative and has no more decimals than the quote price precision of `rules`.
    pub fn parse(text: &str, rules: Option<&TradingRules>) -> Result<Self, ThresholdError> {
        Self::parse_with_precision(text, rules.map(quote_precision))
    }

    /// As [`Self::parse`], with the quote precision already known (the dashboard reads it from
    /// the market view, which carries the rules' increments rather than the rules themselves).
    pub fn parse_with_precision(
        text: &str,
        quote_precision: Option<u32>,
    ) -> Result<Self, ThresholdError> {
        let text = text.trim();
        if text.eq_ignore_ascii_case(UNLIMITED) {
            return Ok(Self::Unlimited);
        }
        let value = Decimal::from_str_exact(text).map_err(|_| ThresholdError::NotANumber)?;
        if value.is_sign_negative() && !value.is_zero() {
            return Err(ThresholdError::Negative);
        }
        Self::check_scale(value, quote_precision)
    }

    fn check_scale(value: Decimal, precision: Option<u32>) -> Result<Self, ThresholdError> {
        let allowed = precision.ok_or(ThresholdError::RulesNotLoaded)?;
        if value.normalize().scale() > allowed {
            return Err(ThresholdError::TooManyDecimals { allowed });
        }
        Ok(Self::Limit(value.normalize()))
    }

    /// The stored and displayed form: `unlimited`, or the decimal without trailing zeros.
    pub fn as_text(self) -> String {
        match self {
            Self::Unlimited => UNLIMITED.to_owned(),
            Self::Limit(value) => value.normalize().to_string(),
        }
    }

    /// The text shown to the Operator before a raise takes effect (FR-004). Generated here so a
    /// test can assert it; the browser only displays it.
    pub fn confirmation_text(previous: Self, new: Self, quote: &str) -> String {
        const BOUND: &str =
            "The largest single loss is still bounded by this Instance's risk limits.";
        match (previous, new) {
            (_, Self::Unlimited) => {
                format!("Every entry will be placed without asking you. {BOUND}")
            }
            (Self::Unlimited, Self::Limit(_)) => {
                format!("{} {BOUND}", new.lowering_text(quote))
            }
            (Self::Limit(before), Self::Limit(after)) => {
                let today = if before.is_zero() {
                    "today every entry waits for your approval".to_owned()
                } else {
                    format!(
                        "today only entries up to {} {quote} are",
                        before.normalize()
                    )
                };
                format!(
                    "Entries with an order value up to {} {quote} will be placed without asking \
                     you after they pass the Policy Engine; {today}. {BOUND}",
                    after.normalize()
                )
            }
        }
    }

    fn lowering_text(self, quote: &str) -> String {
        format!(
            "Entries with an order value up to {} {quote} will be placed without asking you.",
            self.as_text()
        )
    }
}

impl PartialOrd for AutonomyThreshold {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AutonomyThreshold {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Unlimited, Self::Unlimited) => Ordering::Equal,
            (Self::Unlimited, Self::Limit(_)) => Ordering::Greater,
            (Self::Limit(_), Self::Unlimited) => Ordering::Less,
            (Self::Limit(a), Self::Limit(b)) => a.cmp(b),
        }
    }
}

impl fmt::Display for AutonomyThreshold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_text())
    }
}

impl Serialize for AutonomyThreshold {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AutonomyThreshold {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.eq_ignore_ascii_case(UNLIMITED) {
            return Ok(Self::Unlimited);
        }
        let value = Decimal::from_str_exact(&text).map_err(serde::de::Error::custom)?;
        if value.is_sign_negative() && !value.is_zero() {
            return Err(serde::de::Error::custom("a threshold is not negative"));
        }
        Ok(Self::Limit(value))
    }
}

/// Decimal places the quote price allows: the scale of the pair's price increment.
pub fn quote_precision(rules: &TradingRules) -> u32 {
    rules.price_increment.normalize().scale()
}

/// Why the Operator's input is not a threshold (FR-005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ThresholdError {
    #[error("a threshold cannot be negative")]
    Negative,
    #[error("a threshold is `unlimited` or a number")]
    NotANumber,
    #[error("a threshold has at most {allowed} decimal places")]
    TooManyDecimals { allowed: u32 },
    #[error("the pair's trading rules are not loaded yet")]
    RulesNotLoaded,
}

impl ThresholdError {
    /// The machine-readable reason of the HTTP body.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Negative => "negative",
            Self::NotANumber => "not_a_number",
            Self::TooManyDecimals { .. } => "too_many_decimals",
            Self::RulesNotLoaded => "data_unavailable",
        }
    }

    /// What happened, what the system did, and what to do (NFR-7.4); names the value in force.
    pub fn message(self, in_force: AutonomyThreshold) -> String {
        let what = match self {
            Self::Negative => "The threshold cannot be negative.".to_owned(),
            Self::NotANumber => {
                "The threshold must be a number such as 50 or the word unlimited.".to_owned()
            }
            Self::TooManyDecimals { allowed } => {
                format!("The threshold may have at most {allowed} decimal places.")
            }
            Self::RulesNotLoaded => {
                "The pair's trading rules are not loaded yet, so the allowed decimal places are unknown."
                    .to_owned()
            }
        };
        let next = match self {
            Self::RulesNotLoaded => "Try again once market data is flowing.",
            _ => "Enter a valid value and save again.",
        };
        format!("{what} Nothing changed: the threshold stays {in_force}. {next}")
    }
}

/// Where the threshold in force came from (shown by `actrader status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThresholdSource {
    Default(Mode),
    Dashboard { at: OffsetDateTime },
}

/// One applied change (`approval` entry `threshold_changed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdChange {
    pub at: OffsetDateTime,
    pub previous: AutonomyThreshold,
    pub new: AutonomyThreshold,
    /// Always `Operator`.
    pub initiator: &'static str,
    /// Opaque session id (never the session secret).
    pub session: String,
    /// True for a raise: the Operator confirmed it.
    pub confirmed: bool,
}

/// The threshold in force and how it got there. Held by the desk; folded from the trail on reopen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdState {
    pub current: AutonomyThreshold,
    pub source: ThresholdSource,
    pub history: Vec<ThresholdChange>,
    pending_raise: Option<PendingRaise>,
}

impl ThresholdState {
    /// A fresh Instance: the default for its mode, no history.
    pub fn new(mode: Mode) -> Self {
        Self {
            current: AutonomyThreshold::default_for(mode),
            source: ThresholdSource::Default(mode),
            history: Vec::new(),
            pending_raise: None,
        }
    }

    /// Record an applied change: the value in force, its source, and the history. A raise
    /// confirmation outstanding at that moment is void.
    pub fn apply(&mut self, change: ThresholdChange) {
        self.current = change.new;
        self.source = ThresholdSource::Dashboard { at: change.at };
        self.history.push(change);
        self.pending_raise = None;
    }

    /// Start a raise to `new`: draws a token, remembers it, and replaces any earlier one.
    pub fn begin_raise(
        &mut self,
        tokens: &dyn TokenSource,
        new: AutonomyThreshold,
        now: OffsetDateTime,
    ) -> &PendingRaise {
        self.pending_raise
            .insert(PendingRaise::issue(tokens, self.current, new, now))
    }

    /// Present a confirmation token for a raise to `new`. A good token is consumed; a stale one
    /// (expired, or void because the value changed) is dropped; an unknown or mismatched one
    /// leaves the outstanding token in place.
    pub fn confirm_raise(
        &mut self,
        token: &str,
        new: AutonomyThreshold,
        now: OffsetDateTime,
    ) -> Result<(), RaiseError> {
        let pending = self.pending_raise.as_ref().ok_or(RaiseError::Unknown)?;
        if pending.token != token {
            return Err(RaiseError::Unknown);
        }
        if pending.new != new {
            return Err(RaiseError::Mismatch);
        }
        let verdict = pending.check(self.current, now);
        // Single use: a presented token never works twice.
        self.pending_raise = None;
        verdict
    }
}

/// A raise waiting for the Operator's confirmation (in memory only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRaise {
    pub token: String,
    pub previous: AutonomyThreshold,
    pub new: AutonomyThreshold,
    pub issued_at: OffsetDateTime,
    pub valid_until: OffsetDateTime,
}

impl PendingRaise {
    pub fn issue(
        tokens: &dyn TokenSource,
        previous: AutonomyThreshold,
        new: AutonomyThreshold,
        now: OffsetDateTime,
    ) -> Self {
        Self {
            token: tokens.next_token(),
            previous,
            new,
            issued_at: now,
            valid_until: now + RAISE_TOKEN_VALIDITY,
        }
    }

    /// Whether the raise may still be applied: not at or after `valid_until`, and the value in
    /// force is still the one it was issued against.
    pub fn check(&self, current: AutonomyThreshold, now: OffsetDateTime) -> Result<(), RaiseError> {
        if now >= self.valid_until {
            return Err(RaiseError::Expired);
        }
        if current != self.previous {
            return Err(RaiseError::Void);
        }
        Ok(())
    }
}

/// Why a raise confirmation was refused (`409 confirmation_stale`); nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RaiseError {
    #[error("the confirmation is unknown or already used")]
    Unknown,
    #[error("the confirmation was issued for another value")]
    Mismatch,
    #[error("the confirmation has expired")]
    Expired,
    #[error("the threshold changed since the confirmation was issued")]
    Void,
}

/// Where confirmation tokens come from. Never generated inline (FR-031).
pub trait TokenSource: Send + Sync {
    /// A fresh 128-bit token in lower-case hex.
    fn next_token(&self) -> String;
}

/// Production source: random UUID v4 (OS random source), hex without hyphens.
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomTokenSource;

impl TokenSource for RandomTokenSource {
    fn next_token(&self) -> String {
        Uuid::new_v4().simple().to_string()
    }
}

/// Deterministic source for tests: `00…01`, `00…02`, … as 32 hex digits.
#[derive(Debug, Default)]
pub struct SequenceTokenSource {
    counter: AtomicU64,
}

impl SequenceTokenSource {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TokenSource for SequenceTokenSource {
    fn next_token(&self) -> String {
        let n = self.counter.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        format!("{n:032x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::pair::Pair;
    use crate::exchange::types::{FeeSchedule, FeeSource};
    use time::macros::datetime;

    use AutonomyThreshold::{Limit, Unlimited};

    const T0: OffsetDateTime = datetime!(2026-12-27 10:00:00 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn rules(price_increment: &str) -> TradingRules {
        TradingRules {
            pair: "BTC/USDT".parse::<Pair>().unwrap(),
            price_increment: dec(price_increment),
            quantity_increment: dec("0.001"),
            min_order_size: dec("0.001"),
            max_order_size: dec("100"),
            min_order_value: dec("5"),
            fees: FeeSchedule {
                maker: dec("0.001"),
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    #[test]
    fn unlimited_is_the_highest_and_limits_order_by_amount() {
        assert!(Limit(dec("0")) < Limit(dec("0.01")));
        assert!(Limit(dec("1000000000")) < Unlimited);
        assert!(Unlimited > Limit(Decimal::MAX));
        assert_eq!(Unlimited.cmp(&Unlimited), Ordering::Equal);
        assert_eq!(Limit(dec("50.0")), Limit(dec("50")));
        let mut all = [
            Unlimited,
            Limit(dec("500")),
            Limit(dec("0")),
            Limit(dec("50")),
        ];
        all.sort();
        assert_eq!(
            all,
            [
                Limit(dec("0")),
                Limit(dec("50")),
                Limit(dec("500")),
                Unlimited
            ]
        );
    }

    #[test]
    fn admits_is_inclusive_at_equality() {
        assert!(Limit(dec("50")).admits(dec("50")));
        assert!(Limit(dec("50")).admits(dec("49.99")));
        assert!(!Limit(dec("50")).admits(dec("50.01")));
        assert!(!Limit(dec("0")).admits(dec("0.01")));
        assert!(Limit(dec("0")).admits(dec("0")));
        assert!(Unlimited.admits(Decimal::MAX));
    }

    #[test]
    fn the_default_follows_the_mode() {
        assert_eq!(AutonomyThreshold::default_for(Mode::Paper), Unlimited);
        assert_eq!(AutonomyThreshold::default_for(Mode::Backtest), Unlimited);
        assert_eq!(AutonomyThreshold::default_for(Mode::Live), Limit(dec("0")));
    }

    #[test]
    fn a_raise_is_a_strictly_higher_value() {
        assert!(Limit(dec("50")).is_raise(Limit(dec("500"))));
        assert!(Limit(dec("50")).is_raise(Unlimited));
        assert!(!Limit(dec("50")).is_raise(Limit(dec("50"))));
        assert!(!Limit(dec("50")).is_raise(Limit(dec("40"))));
        assert!(!Unlimited.is_raise(Unlimited));
        assert!(!Unlimited.is_raise(Limit(dec("1"))));
    }

    #[test]
    fn parsing_reads_unlimited_and_decimals() {
        let r = rules("0.01");
        assert_eq!(
            AutonomyThreshold::parse("unlimited", Some(&r)),
            Ok(Unlimited)
        );
        assert_eq!(
            AutonomyThreshold::parse("  UnLimited ", None),
            Ok(Unlimited)
        );
        assert_eq!(
            AutonomyThreshold::parse(" 50 ", Some(&r)),
            Ok(Limit(dec("50")))
        );
        assert_eq!(AutonomyThreshold::parse("0", Some(&r)), Ok(Limit(dec("0"))));
        assert_eq!(
            AutonomyThreshold::parse("12.50", Some(&r)),
            Ok(Limit(dec("12.5")))
        );
        assert_eq!(
            AutonomyThreshold::parse("-0", Some(&r)),
            Ok(Limit(dec("0")))
        );
    }

    #[test]
    fn parsing_names_each_kind_of_mistake() {
        let r = rules("0.01");
        assert_eq!(
            AutonomyThreshold::parse("-1", Some(&r)),
            Err(ThresholdError::Negative)
        );
        for bad in ["", "abc", "1e3", "1,5", "50 USDT", "NaN", "inf"] {
            assert_eq!(
                AutonomyThreshold::parse(bad, Some(&r)),
                Err(ThresholdError::NotANumber),
                "{bad:?}"
            );
        }
        assert_eq!(
            AutonomyThreshold::parse("1.234", Some(&r)),
            Err(ThresholdError::TooManyDecimals { allowed: 2 })
        );
        assert_eq!(
            AutonomyThreshold::parse("1.5", None),
            Err(ThresholdError::RulesNotLoaded)
        );
    }

    #[test]
    fn the_decimal_bound_is_the_quote_price_precision() {
        assert_eq!(quote_precision(&rules("0.01")), 2);
        assert_eq!(quote_precision(&rules("0.0001")), 4);
        assert_eq!(quote_precision(&rules("1")), 0);
        assert_eq!(quote_precision(&rules("0.10")), 1);
        assert!(AutonomyThreshold::parse("1.2345", Some(&rules("0.0001"))).is_ok());
        assert_eq!(
            AutonomyThreshold::parse("1.5", Some(&rules("1"))),
            Err(ThresholdError::TooManyDecimals { allowed: 0 })
        );
        // Trailing zeros are not decimals.
        assert!(AutonomyThreshold::parse("1.50", Some(&rules("0.1"))).is_ok());
    }

    #[test]
    fn every_error_message_names_the_value_that_stays_in_force() {
        for error in [
            ThresholdError::Negative,
            ThresholdError::NotANumber,
            ThresholdError::TooManyDecimals { allowed: 2 },
            ThresholdError::RulesNotLoaded,
        ] {
            let text = error.message(Limit(dec("50")));
            assert!(text.contains("stays 50"), "{text}");
        }
        assert!(
            ThresholdError::NotANumber
                .message(Unlimited)
                .contains("stays unlimited")
        );
        assert_eq!(ThresholdError::Negative.reason(), "negative");
        assert_eq!(ThresholdError::NotANumber.reason(), "not_a_number");
    }

    #[test]
    fn the_text_form_round_trips_through_json() {
        assert_eq!(Limit(dec("50.00")).as_text(), "50");
        assert_eq!(Unlimited.as_text(), "unlimited");
        assert_eq!(
            serde_json::to_string(&Limit(dec("0.50"))).unwrap(),
            "\"0.5\""
        );
        assert_eq!(serde_json::to_string(&Unlimited).unwrap(), "\"unlimited\"");
        for value in [Unlimited, Limit(dec("0")), Limit(dec("12.5"))] {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(
                serde_json::from_str::<AutonomyThreshold>(&json).unwrap(),
                value
            );
        }
        assert!(serde_json::from_str::<AutonomyThreshold>("\"-1\"").is_err());
        assert!(serde_json::from_str::<AutonomyThreshold>("\"x\"").is_err());
    }

    #[test]
    fn the_confirmation_text_says_what_will_be_placed_unasked() {
        assert_eq!(
            AutonomyThreshold::confirmation_text(Limit(dec("50")), Limit(dec("500")), "USDT"),
            "Entries with an order value up to 500 USDT will be placed without asking you after \
             they pass the Policy Engine; today only entries up to 50 USDT are. The largest \
             single loss is still bounded by this Instance's risk limits."
        );
        assert_eq!(
            AutonomyThreshold::confirmation_text(Limit(dec("50")), Unlimited, "USDT"),
            "Every entry will be placed without asking you. The largest single loss is still \
             bounded by this Instance's risk limits."
        );
        assert!(
            AutonomyThreshold::confirmation_text(Limit(dec("0")), Limit(dec("10")), "USDT")
                .contains("today every entry waits for your approval")
        );
    }

    #[test]
    fn a_fresh_state_holds_the_mode_default_with_its_source() {
        let paper = ThresholdState::new(Mode::Paper);
        assert_eq!(paper.current, Unlimited);
        assert_eq!(paper.source, ThresholdSource::Default(Mode::Paper));
        assert!(paper.history.is_empty());
        let live = ThresholdState::new(Mode::Live);
        assert_eq!(live.current, Limit(dec("0")));
        assert_eq!(live.source, ThresholdSource::Default(Mode::Live));
    }

    #[test]
    fn an_applied_change_sets_the_value_and_the_dashboard_source() {
        let mut state = ThresholdState::new(Mode::Live);
        let change = ThresholdChange {
            at: T0,
            previous: Limit(dec("0")),
            new: Limit(dec("50")),
            initiator: "Operator",
            session: "abc".to_owned(),
            confirmed: true,
        };
        state.apply(change.clone());
        assert_eq!(state.current, Limit(dec("50")));
        assert_eq!(state.source, ThresholdSource::Dashboard { at: T0 });
        assert_eq!(state.history, vec![change]);
    }

    fn raise_state() -> (ThresholdState, SequenceTokenSource) {
        let mut state = ThresholdState::new(Mode::Live);
        state.current = Limit(dec("50"));
        (state, SequenceTokenSource::new())
    }

    #[test]
    fn a_raise_token_works_once() {
        let (mut state, tokens) = raise_state();
        let token = state
            .begin_raise(&tokens, Limit(dec("500")), T0)
            .token
            .clone();
        assert_eq!(token.len(), 32);
        assert_eq!(state.confirm_raise(&token, Limit(dec("500")), T0), Ok(()));
        assert_eq!(
            state.confirm_raise(&token, Limit(dec("500")), T0),
            Err(RaiseError::Unknown)
        );
    }

    #[test]
    fn a_raise_token_is_refused_at_or_after_five_minutes() {
        let (mut state, tokens) = raise_state();
        let pending = state.begin_raise(&tokens, Limit(dec("500")), T0).clone();
        assert_eq!(pending.valid_until, T0 + Duration::minutes(5));
        let just_before = pending.valid_until - Duration::nanoseconds(1);
        assert_eq!(pending.check(Limit(dec("50")), just_before), Ok(()));
        assert_eq!(
            pending.check(Limit(dec("50")), pending.valid_until),
            Err(RaiseError::Expired)
        );
        assert_eq!(
            state.confirm_raise(&pending.token, Limit(dec("500")), pending.valid_until),
            Err(RaiseError::Expired)
        );
        // Dropped: it cannot be tried again.
        assert_eq!(
            state.confirm_raise(&pending.token, Limit(dec("500")), T0),
            Err(RaiseError::Unknown)
        );
    }

    #[test]
    fn a_raise_token_is_bound_to_its_two_values() {
        let (mut state, tokens) = raise_state();
        let token = state
            .begin_raise(&tokens, Limit(dec("500")), T0)
            .token
            .clone();
        assert_eq!(
            state.confirm_raise(&token, Unlimited, T0),
            Err(RaiseError::Mismatch)
        );
        assert_eq!(
            state.confirm_raise("not-the-token", Limit(dec("500")), T0),
            Err(RaiseError::Unknown)
        );
        // A refusal for the wrong value or token does not burn the right one.
        assert_eq!(state.confirm_raise(&token, Limit(dec("500")), T0), Ok(()));
    }

    #[test]
    fn a_raise_token_is_void_once_the_value_in_force_changed() {
        let (mut state, tokens) = raise_state();
        let token = state
            .begin_raise(&tokens, Limit(dec("500")), T0)
            .token
            .clone();
        state.current = Limit(dec("40"));
        assert_eq!(
            state.confirm_raise(&token, Limit(dec("500")), T0),
            Err(RaiseError::Void)
        );
    }

    #[test]
    fn applying_a_change_voids_the_outstanding_token() {
        let (mut state, tokens) = raise_state();
        let token = state
            .begin_raise(&tokens, Limit(dec("500")), T0)
            .token
            .clone();
        state.apply(ThresholdChange {
            at: T0,
            previous: Limit(dec("50")),
            new: Limit(dec("40")),
            initiator: "Operator",
            session: "s".to_owned(),
            confirmed: false,
        });
        assert_eq!(
            state.confirm_raise(&token, Limit(dec("500")), T0),
            Err(RaiseError::Unknown)
        );
    }

    #[test]
    fn a_new_raise_replaces_the_earlier_token() {
        let (mut state, tokens) = raise_state();
        let first = state
            .begin_raise(&tokens, Limit(dec("500")), T0)
            .token
            .clone();
        let second = state.begin_raise(&tokens, Unlimited, T0).token.clone();
        assert_ne!(first, second);
        assert_eq!(
            state.confirm_raise(&first, Limit(dec("500")), T0),
            Err(RaiseError::Unknown)
        );
        assert_eq!(state.confirm_raise(&second, Unlimited, T0), Ok(()));
    }

    #[test]
    fn the_sequence_source_is_deterministic_and_the_random_one_is_hex() {
        let a = SequenceTokenSource::new();
        let b = SequenceTokenSource::new();
        assert_eq!(a.next_token(), b.next_token());
        assert_ne!(a.next_token(), a.next_token());
        let token = RandomTokenSource.next_token();
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, RandomTokenSource.next_token());
    }
}
