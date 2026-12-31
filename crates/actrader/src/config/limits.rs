//! The RP-9 risk-limit table: display and validate only (data-model.md §2).
//!
//! Pure module: no I/O, no clock. Percent values are stored as the percent number (`1` for `1%`),
//! seconds and minutes as plain numbers, ratios and counts as themselves.

use rust_decimal::Decimal;

use crate::domain::interval::Interval;
use crate::error::ValueError;

/// A validated limit value; the unit is given by its [`LimitKey`].
pub type LimitValue = Decimal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Percent,
    Ratio,
    Seconds,
    Minutes,
    Count,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LimitKey {
    RiskPerTrade = 0,
    PositionValueCap,
    MinRewardToRisk,
    LiquidityFraction,
    PairExposure,
    PlacementWindow,
    EntriesPerDay,
    InstanceDailyLoss,
    InstanceDrawdown,
    AccountDailyLoss,
    AccountDrawdown,
    SpreadLimit,
    ApprovalExpiry,
}

#[derive(Debug, Clone, Copy)]
pub struct LimitSpec {
    pub key: LimitKey,
    /// Name used in configuration files and `--limit`.
    pub name: &'static str,
    /// Name used in output.
    pub label: &'static str,
    pub unit: Unit,
    pub tightest: Decimal,
    pub default: Decimal,
    pub loosest: Decimal,
    /// Risk-policy requirement the row comes from.
    pub rp: &'static str,
}

const fn d(num: u32, scale: u32) -> Decimal {
    Decimal::from_parts(num, 0, 0, false, scale)
}

const fn spec(
    key: LimitKey,
    name: &'static str,
    label: &'static str,
    unit: Unit,
    bounds: [Decimal; 3],
    rp: &'static str,
) -> LimitSpec {
    LimitSpec {
        key,
        name,
        label,
        unit,
        tightest: bounds[0],
        default: bounds[1],
        loosest: bounds[2],
        rp,
    }
}

/// The single table, in contract order. `approval_expiry` is bounded here by the longest
/// interval (1d = 1440 minutes); the per-Instance bound is checked by
/// [`check_approval_expiry_vs_interval`].
pub static LIMITS: [LimitSpec; 13] = [
    spec(
        LimitKey::RiskPerTrade,
        "risk_per_trade",
        "risk per trade",
        Unit::Percent,
        [d(1, 1), d(1, 0), d(2, 0)],
        "RP-2.1",
    ),
    spec(
        LimitKey::PositionValueCap,
        "position_value_cap",
        "position value cap",
        Unit::Percent,
        [d(10, 0), d(100, 0), d(100, 0)],
        "RP-2.2",
    ),
    spec(
        LimitKey::MinRewardToRisk,
        "min_reward_to_risk",
        "minimum reward-to-risk",
        Unit::Ratio,
        [d(30, 1), d(15, 1), d(10, 1)],
        "RP-2.4",
    ),
    spec(
        LimitKey::LiquidityFraction,
        "liquidity_fraction",
        "liquidity fraction",
        Unit::Percent,
        [d(1, 1), d(1, 0), d(5, 0)],
        "RP-2.7",
    ),
    spec(
        LimitKey::PairExposure,
        "pair_exposure",
        "pair exposure",
        Unit::Percent,
        [d(10, 0), d(50, 0), d(100, 0)],
        "RP-2.9",
    ),
    spec(
        LimitKey::PlacementWindow,
        "placement_window",
        "placement window",
        Unit::Seconds,
        [d(10, 0), d(60, 0), d(120, 0)],
        "RP-3.1",
    ),
    spec(
        LimitKey::EntriesPerDay,
        "entries_per_day",
        "entries per day",
        Unit::Count,
        [d(1, 0), d(4, 0), d(12, 0)],
        "RP-4.1",
    ),
    spec(
        LimitKey::InstanceDailyLoss,
        "instance_daily_loss",
        "Instance daily loss",
        Unit::Percent,
        [d(1, 0), d(3, 0), d(5, 0)],
        "RP-5.1",
    ),
    spec(
        LimitKey::InstanceDrawdown,
        "instance_drawdown",
        "Instance drawdown",
        Unit::Percent,
        [d(3, 0), d(8, 0), d(15, 0)],
        "RP-5.2",
    ),
    spec(
        LimitKey::AccountDailyLoss,
        "account_daily_loss",
        "account daily loss",
        Unit::Percent,
        [d(1, 0), d(5, 0), d(8, 0)],
        "RP-5.3",
    ),
    spec(
        LimitKey::AccountDrawdown,
        "account_drawdown",
        "account drawdown",
        Unit::Percent,
        [d(3, 0), d(10, 0), d(20, 0)],
        "RP-5.4",
    ),
    spec(
        LimitKey::SpreadLimit,
        "spread_limit",
        "spread limit",
        Unit::Percent,
        [d(5, 2), d(2, 1), d(1, 0)],
        "RP-7.2",
    ),
    spec(
        LimitKey::ApprovalExpiry,
        "approval_expiry",
        "approval expiry",
        Unit::Minutes,
        [d(1, 0), d(30, 0), d(1440, 0)],
        "FR-5.7",
    ),
];

impl LimitKey {
    pub const ALL: [LimitKey; 13] = [
        Self::RiskPerTrade,
        Self::PositionValueCap,
        Self::MinRewardToRisk,
        Self::LiquidityFraction,
        Self::PairExposure,
        Self::PlacementWindow,
        Self::EntriesPerDay,
        Self::InstanceDailyLoss,
        Self::InstanceDrawdown,
        Self::AccountDailyLoss,
        Self::AccountDrawdown,
        Self::SpreadLimit,
        Self::ApprovalExpiry,
    ];

    pub fn spec(self) -> &'static LimitSpec {
        &LIMITS[self as usize]
    }

    /// The configuration / `--limit` name.
    pub fn key(self) -> &'static str {
        self.spec().name
    }

    pub fn from_key(name: &str) -> Option<LimitKey> {
        Self::ALL.into_iter().find(|k| k.key() == name)
    }
}

/// Where a text value came from; the count unit accepts text only on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    CommandLine,
    TomlString,
}

/// Show a value in its unit's syntax: `1%`, `1.5`, `60s`, `4`, `30m`.
pub fn format_limit(key: LimitKey, value: Decimal) -> String {
    let number = value.normalize().to_string();
    match key.spec().unit {
        Unit::Percent => format!("{number}%"),
        Unit::Ratio | Unit::Count => number,
        Unit::Seconds => format!("{number}s"),
        Unit::Minutes => format!("{number}m"),
    }
}

fn syntax_hint(unit: Unit) -> &'static str {
    match unit {
        Unit::Percent => "write a percentage such as \"1%\" or \"0.5\"",
        Unit::Ratio => "write a plain number such as \"1.5\"",
        Unit::Seconds => "write whole seconds such as \"60s\" or 60",
        Unit::Minutes => "write whole minutes such as \"30m\" or 30",
        Unit::Count => "write a whole number such as 4 (in a file, an integer, not a string)",
    }
}

fn syntax_error(key: LimitKey, text: &str) -> ValueError {
    let spec = key.spec();
    ValueError::new(
        format!("{} \"{text}\" is not a valid value", spec.label),
        syntax_hint(spec.unit),
    )
}

/// ASCII digits, optionally one `.` with digits on both sides. No sign, no padding.
pub(super) fn plain_number(s: &str, allow_fraction: bool) -> Option<Decimal> {
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) if allow_fraction => (i, Some(f)),
        Some(_) => return None,
        None => (s, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    Decimal::from_str_exact(s).ok()
}

/// Parse text in the unit's value syntax (contracts/config-file.md "Value syntax").
pub fn parse_limit(key: LimitKey, text: &str, syntax: Syntax) -> Result<LimitValue, ValueError> {
    let unit = key.spec().unit;
    let parsed = match unit {
        Unit::Percent => plain_number(text.strip_suffix('%').unwrap_or(text), true),
        Unit::Ratio => plain_number(text, true),
        Unit::Seconds => plain_number(text.strip_suffix('s').unwrap_or(text), false),
        Unit::Minutes => plain_number(text.strip_suffix('m').unwrap_or(text), false),
        Unit::Count if syntax == Syntax::CommandLine => plain_number(text, false),
        Unit::Count => None,
    };
    parsed.ok_or_else(|| syntax_error(key, text))
}

/// A TOML integer, read in the unit of its key (`60` is 60 seconds, `30` is 30 minutes).
pub fn parse_limit_integer(key: LimitKey, value: i64) -> Result<LimitValue, ValueError> {
    if value < 0 {
        return Err(syntax_error(key, &value.to_string()));
    }
    Ok(Decimal::from(value))
}

/// Error for a TOML float, which is never accepted for a decimal value.
pub fn float_error(key: LimitKey) -> ValueError {
    ValueError::new(
        format!("{} is written as a TOML float", key.spec().label),
        "write decimal values in quotes, e.g. \"1.5\"",
    )
}

/// Inclusive bounds check against the table row.
pub fn check_bounds(key: LimitKey, value: LimitValue) -> Result<(), ValueError> {
    let spec = key.spec();
    let low = spec.tightest.min(spec.loosest);
    let high = spec.tightest.max(spec.loosest);
    if (low..=high).contains(&value) {
        return Ok(());
    }
    Err(ValueError::new(
        format!(
            "{} {} is outside the allowed range",
            spec.label,
            format_limit(key, value)
        ),
        format!(
            "use a value from {} to {}",
            format_limit(key, low),
            format_limit(key, high)
        ),
    ))
}

fn interval_minutes(interval: Interval) -> Decimal {
    Decimal::from(interval.duration().as_secs() / 60)
}

/// Default approval expiry for an Instance: the shorter of 30 minutes and one interval, in minutes.
pub fn effective_approval_expiry_default(interval: Interval) -> Decimal {
    ApprovalDefault::MINUTES.min(interval_minutes(interval))
}

struct ApprovalDefault;

impl ApprovalDefault {
    const MINUTES: Decimal = LIMITS[LimitKey::ApprovalExpiry as usize].default;
}

/// Cross-key rule: approval expiry (minutes) may not exceed one interval.
pub fn check_approval_expiry_vs_interval(
    expiry_minutes: LimitValue,
    interval: Interval,
) -> Result<(), ValueError> {
    let longest = interval_minutes(interval);
    if expiry_minutes <= longest {
        return Ok(());
    }
    let key = LimitKey::ApprovalExpiry;
    Err(ValueError::new(
        format!(
            "approval expiry {} is longer than interval {interval} ({})",
            format_limit(key, expiry_minutes),
            format_limit(key, longest)
        ),
        format!(
            "use an approval expiry of at most {}, or a longer interval",
            format_limit(key, longest)
        ),
    ))
}

/// The ten per-Instance keys shown on the settings page and kept in a page-saved profile
/// (data-model.md §1), in display order.
pub const INSTANCE_KEYS: [LimitKey; 10] = [
    LimitKey::RiskPerTrade,
    LimitKey::PositionValueCap,
    LimitKey::MinRewardToRisk,
    LimitKey::LiquidityFraction,
    LimitKey::EntriesPerDay,
    LimitKey::InstanceDailyLoss,
    LimitKey::InstanceDrawdown,
    LimitKey::SpreadLimit,
    LimitKey::PlacementWindow,
    LimitKey::ApprovalExpiry,
];

/// Bounds and default of one limit for one Instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstanceBounds {
    pub tightest: Decimal,
    pub default: Decimal,
    pub loosest: Decimal,
}

impl InstanceBounds {
    fn low(&self) -> Decimal {
        self.tightest.min(self.loosest)
    }

    fn high(&self) -> Decimal {
        self.tightest.max(self.loosest)
    }
}

/// The table row, with the approval-expiry bound narrowed to the interval (FR-005).
pub fn bounds_for(key: LimitKey, interval: Interval) -> InstanceBounds {
    let spec = key.spec();
    if key == LimitKey::ApprovalExpiry {
        return InstanceBounds {
            tightest: spec.tightest,
            default: effective_approval_expiry_default(interval),
            loosest: interval_minutes(interval).min(spec.loosest),
        };
    }
    InstanceBounds {
        tightest: spec.tightest,
        default: spec.default,
        loosest: spec.loosest,
    }
}

/// Why a settings form field was not read as a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormError {
    #[error("enter a number")]
    NotANumber,
    #[error("enter a whole number")]
    NotWhole,
    #[error("use at most {max} decimal places")]
    TooPrecise { max: u32 },
}

/// Largest number of decimal places a form value of this key may carry.
fn form_scale(key: LimitKey) -> u32 {
    match key.spec().unit {
        Unit::Percent | Unit::Ratio => 2,
        Unit::Seconds | Unit::Minutes | Unit::Count => 0,
    }
}

/// Read a settings form field: the number alone, no unit suffix, sign, exponent or padding
/// (FR-007). Bounds are not checked here.
pub fn parse_form(key: LimitKey, text: &str) -> Result<LimitValue, FormError> {
    let max = form_scale(key);
    if max == 0
        && text.contains('.')
        && plain_number(text.split('.').next().unwrap_or(""), false).is_some()
    {
        return Err(FormError::NotWhole);
    }
    let value = plain_number(text, max > 0).ok_or(FormError::NotANumber)?;
    if value.scale() > max {
        return Err(FormError::TooPrecise { max });
    }
    Ok(value)
}

/// A value outside the bounds, naming the bound it crossed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundRefusal {
    pub key: LimitKey,
    pub value: Decimal,
    /// The violated edge: the loosest bound when too loose, the tightest when too tight.
    pub bound: Decimal,
}

/// Inclusive bounds check against the Instance's interval-adjusted bounds.
pub fn check_bounds_at(
    key: LimitKey,
    value: LimitValue,
    interval: Interval,
) -> Result<(), BoundRefusal> {
    let bounds = bounds_for(key, interval);
    if (bounds.low()..=bounds.high()).contains(&value) {
        return Ok(());
    }
    let bound = if value > bounds.high() {
        bounds.high()
    } else {
        bounds.low()
    };
    Err(BoundRefusal { key, value, bound })
}

/// How a change moves a limit relative to the value in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Loosen,
    Tighten,
    Unchanged,
}

/// Loosening is moving toward the loosest bound, whichever way that points (R3, R4).
pub fn direction(key: LimitKey, in_force: LimitValue, new: LimitValue) -> ChangeKind {
    let spec = key.spec();
    let higher_is_looser = spec.loosest > spec.tightest;
    match new.cmp(&in_force) {
        std::cmp::Ordering::Equal => ChangeKind::Unchanged,
        std::cmp::Ordering::Greater if higher_is_looser => ChangeKind::Loosen,
        std::cmp::Ordering::Less if !higher_is_looser => ChangeKind::Loosen,
        _ => ChangeKind::Tighten,
    }
}

#[cfg(test)]
mod settings_tests {
    //! Expected bounds, defaults and precision are literals transcribed from spec.md FR-005
    //! (RP-9); they are never read from `LIMITS`, so a wrong table value fails here (SC-001).
    use super::*;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    /// (key, tightest, default, loosest, one step inside tight, one inside loose,
    /// one beyond tight, one beyond loose)
    type Row = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    );

    const ROWS: [Row; 10] = [
        (
            "risk_per_trade",
            "0.1",
            "1",
            "2",
            "0.11",
            "1.99",
            "0.09",
            "2.01",
        ),
        (
            "position_value_cap",
            "10",
            "100",
            "100",
            "10.01",
            "99.99",
            "9.99",
            "100.01",
        ),
        (
            "min_reward_to_risk",
            "3.0",
            "1.5",
            "1.0",
            "2.99",
            "1.01",
            "3.01",
            "0.99",
        ),
        (
            "liquidity_fraction",
            "0.1",
            "1",
            "5",
            "0.11",
            "4.99",
            "0.09",
            "5.01",
        ),
        ("entries_per_day", "1", "4", "12", "2", "11", "0", "13"),
        (
            "instance_daily_loss",
            "1",
            "3",
            "5",
            "1.01",
            "4.99",
            "0.99",
            "5.01",
        ),
        (
            "instance_drawdown",
            "3",
            "8",
            "15",
            "3.01",
            "14.99",
            "2.99",
            "15.01",
        ),
        (
            "spread_limit",
            "0.05",
            "0.2",
            "1",
            "0.06",
            "0.99",
            "0.04",
            "1.01",
        ),
        (
            "placement_window",
            "10",
            "60",
            "120",
            "11",
            "119",
            "9",
            "121",
        ),
        (
            "approval_expiry",
            "1",
            "30",
            "1440",
            "2",
            "1439",
            "0",
            "1441",
        ),
    ];

    #[test]
    fn instance_keys_are_the_ten_per_instance_limits() {
        let names: Vec<_> = INSTANCE_KEYS.iter().map(|k| k.key()).collect();
        let want: Vec<_> = ROWS.iter().map(|r| r.0).collect();
        let mut a = names.clone();
        let mut b = want.clone();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b);
    }

    #[test]
    fn bounds_hold_on_both_sides_of_every_limit() {
        for (name, tight, default, loose, in_tight, in_loose, out_tight, out_loose) in ROWS {
            let key = LimitKey::from_key(name).unwrap();
            // a daily interval leaves approval_expiry at its widest
            let b = bounds_for(key, Interval::D1);
            assert_eq!(b.tightest, dec(tight), "{name} tightest");
            assert_eq!(b.default, dec(default), "{name} default");
            assert_eq!(b.loosest, dec(loose), "{name} loosest");
            for ok in [tight, loose, in_tight, in_loose] {
                assert!(
                    check_bounds_at(key, dec(ok), Interval::D1).is_ok(),
                    "{name} {ok}"
                );
            }
            for (bad, edge) in [(out_tight, tight), (out_loose, loose)] {
                let refusal = check_bounds_at(key, dec(bad), Interval::D1).unwrap_err();
                assert_eq!(refusal.bound, dec(edge), "{name} {bad}");
                assert_eq!(refusal.value, dec(bad));
            }
        }
    }

    #[test]
    fn approval_expiry_bound_follows_the_interval() {
        let key = LimitKey::ApprovalExpiry;
        let b = bounds_for(key, Interval::M5);
        assert_eq!(
            (b.tightest, b.default, b.loosest),
            (dec("1"), dec("5"), dec("5"))
        );
        assert!(check_bounds_at(key, dec("5"), Interval::M5).is_ok());
        assert_eq!(
            check_bounds_at(key, dec("6"), Interval::M5)
                .unwrap_err()
                .bound,
            dec("5")
        );
        let b = bounds_for(key, Interval::H1);
        assert_eq!((b.default, b.loosest), (dec("30"), dec("60")));
    }

    #[test]
    fn form_rejects_everything_but_a_plain_number() {
        let key = LimitKey::RiskPerTrade;
        for bad in [
            "", "abc", "-1", "0.123", "1e2", "1%", " 1", "1.", ".5", "+1",
        ] {
            assert!(parse_form(key, bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_form(key, "0.123"),
            Err(FormError::TooPrecise { max: 2 })
        );
        assert_eq!(parse_form(key, "0.12"), Ok(dec("0.12")));
        assert_eq!(parse_form(key, "1"), Ok(dec("1")));
    }

    #[test]
    fn form_scale_follows_the_limit_precision() {
        let ratio = LimitKey::MinRewardToRisk;
        assert_eq!(parse_form(ratio, "1.25"), Ok(dec("1.25")));
        assert_eq!(
            parse_form(ratio, "1.255"),
            Err(FormError::TooPrecise { max: 2 })
        );
        for key in [
            LimitKey::EntriesPerDay,
            LimitKey::PlacementWindow,
            LimitKey::ApprovalExpiry,
        ] {
            assert_eq!(parse_form(key, "12"), Ok(dec("12")));
            assert_eq!(parse_form(key, "1.5"), Err(FormError::NotWhole), "{key:?}");
            assert_eq!(parse_form(key, "abc"), Err(FormError::NotANumber));
        }
        assert_eq!(parse_form(LimitKey::SpreadLimit, "0.05"), Ok(dec("0.05")));
    }

    #[test]
    fn direction_follows_the_loosest_bound() {
        let rr = LimitKey::MinRewardToRisk;
        assert_eq!(direction(rr, dec("1.5"), dec("1.2")), ChangeKind::Loosen);
        assert_eq!(direction(rr, dec("1.5"), dec("2.0")), ChangeKind::Tighten);
        assert_eq!(
            direction(rr, dec("1.5"), dec("1.50")),
            ChangeKind::Unchanged
        );
        let risk = LimitKey::RiskPerTrade;
        assert_eq!(direction(risk, dec("1"), dec("1.5")), ChangeKind::Loosen);
        assert_eq!(direction(risk, dec("1"), dec("0.5")), ChangeKind::Tighten);
        // the default of the position cap is already its loosest value
        let cap = LimitKey::PositionValueCap;
        assert_eq!(direction(cap, dec("100"), dec("50")), ChangeKind::Tighten);
        assert_eq!(direction(cap, dec("50"), dec("100")), ChangeKind::Loosen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::interval::Interval;
    use proptest::prelude::*;
    use rust_decimal::Decimal;

    /// (key, tightest edge, in bounds, loosest edge, out of bounds)
    const ROWS: [(&str, &str, &str, &str, &str); 13] = [
        ("risk_per_trade", "0.1%", "1%", "2%", "3%"),
        ("position_value_cap", "10%", "50%", "100%", "101%"),
        ("min_reward_to_risk", "3.0", "1.5", "1.0", "0.9"),
        ("liquidity_fraction", "0.1%", "1%", "5%", "5.1%"),
        ("pair_exposure", "10%", "50%", "100%", "9%"),
        ("placement_window", "10s", "60s", "120s", "121s"),
        ("entries_per_day", "1", "4", "12", "13"),
        ("instance_daily_loss", "1%", "3%", "5%", "6%"),
        ("instance_drawdown", "3%", "8%", "15%", "16%"),
        ("account_daily_loss", "1%", "5%", "8%", "9%"),
        ("account_drawdown", "3%", "10%", "20%", "21%"),
        ("spread_limit", "0.05%", "0.2%", "1%", "1.1%"),
        ("approval_expiry", "1m", "30m", "1440m", "1441m"),
    ];

    fn key(name: &str) -> LimitKey {
        LimitKey::from_key(name).unwrap_or_else(|| panic!("unknown key {name}"))
    }

    fn check(name: &str, text: &str) -> Result<Decimal, ValueError> {
        let k = key(name);
        let v = parse_limit(k, text, Syntax::CommandLine)?;
        check_bounds(k, v)?;
        Ok(v)
    }

    #[test]
    fn table_has_thirteen_distinct_keys_in_contract_order() {
        assert_eq!(LIMITS.len(), 13);
        assert_eq!(LimitKey::ALL.len(), 13);
        for (i, (name, ..)) in ROWS.iter().enumerate() {
            assert_eq!(LimitKey::ALL[i].key(), *name);
            assert_eq!(LimitKey::ALL[i].spec().key, LimitKey::ALL[i]);
            assert_eq!(LIMITS[i].key, LimitKey::ALL[i]);
        }
    }

    #[test]
    fn unknown_key_is_none() {
        assert!(LimitKey::from_key("risk per trade").is_none());
        assert!(LimitKey::from_key("Risk_Per_Trade").is_none());
        assert!(LimitKey::from_key("").is_none());
    }

    #[test]
    fn labels_match_the_contract() {
        let labels: Vec<_> = LimitKey::ALL.iter().map(|k| k.spec().label).collect();
        assert_eq!(
            labels,
            [
                "risk per trade",
                "position value cap",
                "minimum reward-to-risk",
                "liquidity fraction",
                "pair exposure",
                "placement window",
                "entries per day",
                "Instance daily loss",
                "Instance drawdown",
                "account daily loss",
                "account drawdown",
                "spread limit",
                "approval expiry",
            ]
        );
    }

    #[test]
    fn defaults_match_the_table_and_display_in_value_syntax() {
        let shown: Vec<_> = LimitKey::ALL
            .iter()
            .map(|k| format_limit(*k, k.spec().default))
            .collect();
        assert_eq!(
            shown,
            [
                "1%", "100%", "1.5", "1%", "50%", "60s", "4", "3%", "8%", "5%", "10%", "0.2%",
                "30m"
            ]
        );
    }

    #[test]
    fn every_row_accepts_both_inclusive_edges_and_an_inner_value() {
        for (name, tight, inner, loose, _) in ROWS {
            for v in [tight, inner, loose] {
                assert!(check(name, v).is_ok(), "{name} should accept {v}");
            }
        }
    }

    #[test]
    fn every_row_refuses_an_out_of_bounds_value() {
        for (name, _, _, _, outside) in ROWS {
            let e = check(name, outside).expect_err(name);
            assert!(e.problem.contains(key(name).spec().label), "{}", e.problem);
        }
    }

    #[test]
    fn just_beyond_the_tight_edge_is_refused_too() {
        for (name, below) in [
            ("risk_per_trade", "0.09%"),
            ("position_value_cap", "9.99%"),
            ("min_reward_to_risk", "3.01"),
            ("liquidity_fraction", "0.09%"),
            ("pair_exposure", "9.9%"),
            ("placement_window", "9s"),
            ("entries_per_day", "0"),
            ("instance_daily_loss", "0.9%"),
            ("instance_drawdown", "2.9%"),
            ("account_daily_loss", "0.9%"),
            ("account_drawdown", "2.9%"),
            ("spread_limit", "0.04%"),
            ("approval_expiry", "0m"),
        ] {
            assert!(check(name, below).is_err(), "{name} should refuse {below}");
        }
    }

    #[test]
    fn bounds_error_states_the_allowed_range_and_a_fix() {
        let e = check("risk_per_trade", "3%").unwrap_err();
        assert!(e.problem.contains("3%"));
        assert!(e.fix.contains("0.1%") && e.fix.contains("2%"), "{}", e.fix);
        let e = check("min_reward_to_risk", "0.5").unwrap_err();
        assert!(e.fix.contains("1") && e.fix.contains("3"), "{}", e.fix);
    }

    #[test]
    fn percent_syntax() {
        let k = key("risk_per_trade");
        for (s, want) in [("1%", "1"), ("0.05%", "0.05"), ("1", "1"), ("1.5", "1.5")] {
            assert_eq!(
                parse_limit(k, s, Syntax::CommandLine).unwrap(),
                want.parse::<Decimal>().unwrap()
            );
            assert_eq!(
                parse_limit(k, s, Syntax::TomlString).unwrap(),
                want.parse::<Decimal>().unwrap()
            );
        }
        for s in [
            "1 %", " 1%", "1% ", "-1%", "+1%", "1e0", "%", "", "1%%", "1.%", ".5%", "one",
        ] {
            assert!(
                parse_limit(k, s, Syntax::CommandLine).is_err(),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn ratio_syntax() {
        let k = key("min_reward_to_risk");
        assert_eq!(
            parse_limit(k, "1.5", Syntax::TomlString).unwrap(),
            Decimal::new(15, 1)
        );
        assert_eq!(
            parse_limit(k, "2", Syntax::TomlString).unwrap(),
            Decimal::from(2)
        );
        for s in ["1.5%", "-1", "1,5", " 1.5", "1.5x", ""] {
            assert!(
                parse_limit(k, s, Syntax::CommandLine).is_err(),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn seconds_syntax() {
        let k = key("placement_window");
        assert_eq!(
            parse_limit(k, "60s", Syntax::CommandLine).unwrap(),
            Decimal::from(60)
        );
        assert_eq!(
            parse_limit(k, "60", Syntax::CommandLine).unwrap(),
            Decimal::from(60)
        );
        for s in ["1m", "60 s", "6.5s", "-60s", "s", "", "60S"] {
            assert!(
                parse_limit(k, s, Syntax::CommandLine).is_err(),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn minutes_syntax() {
        let k = key("approval_expiry");
        assert_eq!(
            parse_limit(k, "30m", Syntax::CommandLine).unwrap(),
            Decimal::from(30)
        );
        assert_eq!(
            parse_limit(k, "30", Syntax::CommandLine).unwrap(),
            Decimal::from(30)
        );
        for s in ["1h", "30 m", "2.5m", "-5m", "m", "", "30M"] {
            assert!(
                parse_limit(k, s, Syntax::CommandLine).is_err(),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn count_syntax_allows_text_only_on_the_command_line() {
        let k = key("entries_per_day");
        assert_eq!(
            parse_limit(k, "4", Syntax::CommandLine).unwrap(),
            Decimal::from(4)
        );
        assert!(parse_limit(k, "4", Syntax::TomlString).is_err());
        for s in ["4.0", "-1", "4a", " 4", "", "4%"] {
            assert!(
                parse_limit(k, s, Syntax::CommandLine).is_err(),
                "accepted {s:?}"
            );
        }
    }

    #[test]
    fn toml_integers_are_accepted_when_non_negative() {
        let expect = [
            ("risk_per_trade", 1),
            ("min_reward_to_risk", 2),
            ("placement_window", 60),
            ("entries_per_day", 4),
            ("approval_expiry", 30),
        ];
        for (name, n) in expect {
            assert_eq!(parse_limit_integer(key(name), n).unwrap(), Decimal::from(n));
        }
        assert!(parse_limit_integer(key("entries_per_day"), -1).is_err());
    }

    #[test]
    fn toml_floats_are_refused_with_a_quote_hint() {
        let e = float_error(key("risk_per_trade"));
        assert!(e.problem.contains("risk per trade"));
        assert!(e.fix.contains("quotes"), "{}", e.fix);
    }

    #[test]
    fn display_uses_the_value_syntax_of_the_unit() {
        assert_eq!(
            format_limit(key("risk_per_trade"), "1.00".parse().unwrap()),
            "1%"
        );
        assert_eq!(
            format_limit(key("spread_limit"), "0.20".parse().unwrap()),
            "0.2%"
        );
        assert_eq!(
            format_limit(key("placement_window"), Decimal::from(60)),
            "60s"
        );
        assert_eq!(format_limit(key("approval_expiry"), Decimal::from(5)), "5m");
        assert_eq!(format_limit(key("entries_per_day"), Decimal::from(4)), "4");
        assert_eq!(
            format_limit(key("min_reward_to_risk"), Decimal::new(150, 2)),
            "1.5"
        );
    }

    #[test]
    fn effective_approval_expiry_default_is_the_shorter_of_30m_and_one_interval() {
        for (i, want) in [
            (Interval::M5, 5),
            (Interval::M15, 15),
            (Interval::M30, 30),
            (Interval::H1, 30),
            (Interval::H4, 30),
            (Interval::D1, 30),
        ] {
            assert_eq!(
                effective_approval_expiry_default(i),
                Decimal::from(want),
                "{i}"
            );
        }
    }

    #[test]
    fn approval_expiry_longer_than_the_interval_is_inconsistent() {
        assert!(check_approval_expiry_vs_interval(Decimal::from(15), Interval::M15).is_ok());
        assert!(check_approval_expiry_vs_interval(Decimal::from(5), Interval::M5).is_ok());
        let e = check_approval_expiry_vs_interval(Decimal::from(20), Interval::M15).unwrap_err();
        assert!(e.problem.contains("approval expiry") && e.problem.contains("interval"));
        assert!(
            e.problem.contains("20m") && e.problem.contains("15m"),
            "{}",
            e.problem
        );
        assert!(check_approval_expiry_vs_interval(Decimal::from(61), Interval::H1).is_err());
        assert!(check_approval_expiry_vs_interval(Decimal::from(60), Interval::H1).is_ok());
    }

    proptest! {
        /// risk_per_trade is valid exactly for 0.1%..=2% (thousandths of a percent: 100..=2000).
        #[test]
        fn decimal_bounds_are_inclusive_and_exact(thousandths in 0i64..5000) {
            let v = Decimal::new(thousandths, 3);
            let k = key("risk_per_trade");
            prop_assert_eq!(check_bounds(k, v).is_ok(), (100..=2000).contains(&thousandths));
        }

        /// Text round trip: format then parse gives the same value, for every in-range value.
        #[test]
        fn formatted_values_parse_back(thousandths in 100i64..=2000) {
            let v = Decimal::new(thousandths, 3);
            let k = key("risk_per_trade");
            let text = format_limit(k, v);
            prop_assert_eq!(parse_limit(k, &text, Syntax::CommandLine).unwrap(), v);
        }

        /// Reversed tight/loose ordering (reward-to-risk) is still an inclusive interval.
        #[test]
        fn reversed_bounds_are_inclusive(hundredths in 0i64..500) {
            let v = Decimal::new(hundredths, 2);
            let k = key("min_reward_to_risk");
            prop_assert_eq!(check_bounds(k, v).is_ok(), (100..=300).contains(&hundredths));
        }
    }
}
