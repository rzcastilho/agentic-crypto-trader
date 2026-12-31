//! Provenance and configuration types (data-model.md §3). Resolution itself lives in `resolve`.

pub mod ai;
pub mod execution;
pub mod file;
pub mod limits;
pub mod resolve;
pub mod settings;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::agents::strategy_profiles::StrategyProfile;
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::error::ValueError;
use execution::{ExecKey, format_fraction};
use limits::{LimitKey, LimitValue, effective_approval_expiry_default, format_limit};

/// Where a resolved value came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Default,
    AccountConfig {
        path: PathBuf,
    },
    Profile {
        #[serde(rename = "profile")]
        name: ProfileName,
        path: PathBuf,
    },
    /// An environment variable (feature 006: `ACTRADER_SLIPPAGE`, `ACTRADER_EVENT_MOVE`).
    Environment {
        var: String,
    },
    CommandLine,
    /// Changed by the Operator on the dashboard settings page, in force from `at`.
    Operator {
        #[serde(with = "rfc3339_utc")]
        at: OffsetDateTime,
    },
}

/// `OffsetDateTime` as UTC RFC 3339 `Z` text, the form every trail and record uses.
mod rfc3339_utc {
    use serde::{Deserialize, Deserializer, Serializer};
    use time::OffsetDateTime;

    use crate::clock::{format_rfc3339, parse_rfc3339};

    pub fn serialize<S: Serializer>(at: &OffsetDateTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_rfc3339(*at))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<OffsetDateTime, D::Error> {
        let text = String::deserialize(d)?;
        parse_rfc3339(&text).map_err(serde::de::Error::custom)
    }
}

impl Source {
    /// The label shown to the Operator (contracts/cli.md "Source labels").
    pub fn label(&self) -> String {
        match self {
            Self::Default => "default".to_owned(),
            Self::AccountConfig { path } => {
                format!("account configuration ({})", path.display())
            }
            Self::Profile { name, path } => format!("profile {name} ({})", path.display()),
            Self::Environment { var } => format!("environment ({var})"),
            Self::CommandLine => "command line".to_owned(),
            Self::Operator { at } => format!(
                "Operator, dashboard ({:04}-{:02}-{:02} {:02}:{:02} UTC)",
                at.year(),
                u8::from(at.month()),
                at.day(),
                at.hour(),
                at.minute()
            ),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sourced<T> {
    pub value: T,
    pub source: Source,
}

impl<T> Sourced<T> {
    pub fn new(value: T, source: Source) -> Self {
        Self { value, source }
    }

    pub fn default_value(value: T) -> Self {
        Self::new(value, Source::Default)
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Positive amount in quote-asset units, at most 8 fractional digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Allocation(Decimal);

impl Allocation {
    pub const DEFAULT: Allocation = Allocation(Decimal::from_parts(1000, 0, 0, false, 0));

    fn error(text: &str) -> ValueError {
        ValueError::new(
            format!("allocation \"{text}\" is not valid"),
            "use a positive amount with at most 8 decimal places, e.g. 1000 or 0.5",
        )
    }

    /// A TOML integer.
    pub fn from_integer(value: i64) -> Result<Self, ValueError> {
        if value <= 0 {
            return Err(Self::error(&value.to_string()));
        }
        Ok(Self(Decimal::from(value)))
    }

    pub fn get(self) -> Decimal {
        self.0
    }
}

impl FromStr for Allocation {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (int, frac) = s.split_once('.').unwrap_or((s, "0"));
        if !digits(int) || !digits(frac) || frac.len() > 8 {
            return Err(Self::error(s));
        }
        let value = Decimal::from_str_exact(s).map_err(|_| Self::error(s))?;
        if value <= Decimal::ZERO {
            return Err(Self::error(s));
        }
        Ok(Self(value))
    }
}

impl fmt::Display for Allocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.normalize())
    }
}

impl TryFrom<String> for Allocation {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Allocation> for String {
    fn from(a: Allocation) -> Self {
        a.to_string()
    }
}

/// Dashboard listening port, 1024–65535.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct DashboardPort(u16);

impl DashboardPort {
    fn error(text: &str) -> ValueError {
        ValueError::new(
            format!("port \"{text}\" is not valid"),
            "use a port from 1024 to 65535, or leave it out for an OS-assigned port",
        )
    }

    /// A TOML integer.
    pub fn from_integer(value: i64) -> Result<Self, ValueError> {
        u16::try_from(value)
            .ok()
            .filter(|p| *p >= 1024)
            .map(Self)
            .ok_or_else(|| Self::error(&value.to_string()))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

impl FromStr for DashboardPort {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !digits(s) || s.len() > 5 {
            return Err(Self::error(s));
        }
        Self::from_integer(s.parse().map_err(|_| Self::error(s))?)
    }
}

impl fmt::Display for DashboardPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<u16> for DashboardPort {
    type Error = ValueError;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        Self::from_integer(value.into())
    }
}

impl From<DashboardPort> for u16 {
    fn from(p: DashboardPort) -> Self {
        p.0
    }
}

/// Name of `profiles/<name>.toml`: `[A-Za-z0-9_-]{1,40}`, case-sensitive. Whether the file exists is checked at
/// resolution time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileName(String);

impl ProfileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ProfileName {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let ok = (1..=40).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !ok {
            return Err(ValueError::new(
                format!("profile name \"{s}\" is not valid"),
                "1 to 40 letters, digits, hyphen or underscore",
            ));
        }
        Ok(Self(s.to_owned()))
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ProfileName {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<ProfileName> for String {
    fn from(n: ProfileName) -> Self {
        n.0
    }
}

/// Values parsed from one file or from command-line flags; every field optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsLayer {
    pub mode: Option<Mode>,
    pub exchange: Option<Exchange>,
    pub allocation: Option<Allocation>,
    pub port: Option<DashboardPort>,
    pub limits: BTreeMap<LimitKey, LimitValue>,
    /// The `[ai]` table (feature 004).
    pub ai: ai::AiLayer,
    /// Fraction of one (`0.001` for `0.1%`), feature 006.
    pub slippage: Option<Decimal>,
    /// Fraction of one (`0.03` for `3%`), feature 006.
    pub event_move: Option<Decimal>,
    /// The Strategist's profile (feature 011).
    pub strategy_profile: Option<StrategyProfile>,
}

/// One row of the `settings` view (`key`, `label`, `value`, `source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingView {
    pub key: String,
    pub label: String,
    pub value: String,
    pub source: Source,
}

/// Every setting resolved, each with the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    pub pair: Sourced<Pair>,
    pub interval: Sourced<Interval>,
    pub mode: Sourced<Mode>,
    pub exchange: Sourced<Exchange>,
    pub allocation: Sourced<Allocation>,
    /// `None` means an OS-assigned port (shown as `auto`).
    pub port: Option<Sourced<DashboardPort>>,
    /// In `limits::LIMITS` table order.
    pub limits: [Sourced<LimitValue>; 13],
    /// The `ai.*` settings (feature 004); none is a risk limit.
    pub ai: ai::AiConfig,
    /// Simulated slippage as a fraction of one (`0.001` is 0.1%), feature 006.
    pub slippage: Sourced<Decimal>,
    /// Bid move that triggers an event cycle, as a fraction of one (`0.03` is 3%), feature 006.
    pub event_move: Sourced<Decimal>,
    /// The Strategist's profile (feature 011); `trend_following` unless a layer says otherwise.
    pub strategy_profile: Sourced<StrategyProfile>,
}

impl ResolvedConfig {
    /// Set the strategy profile to the one `name` (`breakout` or `breakout@1`) names, keeping its
    /// source. `false`, and nothing changed, when no profile has that name.
    pub fn set_strategy_profile_named(&mut self, name: &str) -> bool {
        let name = name.split('@').next().unwrap_or(name);
        match StrategyProfile::parse(name) {
            Some(profile) => {
                self.strategy_profile.value = profile;
                true
            }
            None => false,
        }
    }

    /// Built-in defaults plus the two command-line positionals.
    pub fn with_defaults(pair: Pair, interval: Interval) -> Self {
        let limits = LimitKey::ALL.map(|key| {
            let value = match key {
                LimitKey::ApprovalExpiry => effective_approval_expiry_default(interval),
                _ => key.spec().default,
            };
            Sourced::default_value(value)
        });
        Self {
            pair: Sourced::new(pair, Source::CommandLine),
            interval: Sourced::new(interval, Source::CommandLine),
            mode: Sourced::default_value(Mode::Paper),
            exchange: Sourced::default_value(Exchange::Binance),
            allocation: Sourced::default_value(Allocation::DEFAULT),
            port: None,
            limits,
            ai: ai::AiConfig::default(),
            slippage: Sourced::default_value(ExecKey::Slippage.default_fraction()),
            event_move: Sourced::default_value(ExecKey::EventMove.default_fraction()),
            strategy_profile: Sourced::default_value(StrategyProfile::default()),
        }
    }

    pub fn limit(&self, key: LimitKey) -> &Sourced<LimitValue> {
        &self.limits[key as usize]
    }

    /// Six settings, the thirteen limits, the ai keys, then slippage and event_move, each with
    /// display value and source.
    pub fn settings(&self) -> Vec<SettingView> {
        let row = |key: &str, label: &str, value: String, source: &Source| SettingView {
            key: key.to_owned(),
            label: label.to_owned(),
            value,
            source: source.clone(),
        };
        let (port_value, port_source) = match &self.port {
            Some(p) => (p.value.to_string(), p.source.clone()),
            None => ("auto".to_owned(), Source::Default),
        };
        let mut rows = vec![
            row(
                "exchange",
                "exchange",
                self.exchange.value.to_string(),
                &self.exchange.source,
            ),
            row(
                "pair",
                "pair",
                self.pair.value.to_string(),
                &self.pair.source,
            ),
            row(
                "interval",
                "interval",
                self.interval.value.to_string(),
                &self.interval.source,
            ),
            row(
                "mode",
                "mode",
                self.mode.value.to_string(),
                &self.mode.source,
            ),
            row(
                "allocation",
                "allocation",
                self.allocation.value.to_string(),
                &self.allocation.source,
            ),
            row("port", "port", port_value, &port_source),
        ];
        rows.extend(LimitKey::ALL.iter().map(|&key| {
            let limit = self.limit(key);
            row(
                key.key(),
                key.spec().label,
                format_limit(key, limit.value),
                &limit.source,
            )
        }));
        rows.push(row(
            "strategy_profile",
            "strategy profile",
            self.strategy_profile.value.id(),
            &self.strategy_profile.source,
        ));
        rows.extend(self.ai.settings().into_iter().map(|mut r| {
            if let Some(role) = r.key.strip_prefix("ai.tier.") {
                r.label = format!("tier {role}");
            }
            r
        }));
        rows.push(row(
            ExecKey::Slippage.key(),
            ExecKey::Slippage.key(),
            format_fraction(self.slippage.value),
            &self.slippage.source,
        ));
        rows.push(row(
            ExecKey::EventMove.key(),
            ExecKey::EventMove.key(),
            format_fraction(self.event_move.value),
            &self.event_move.source,
        ));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn pair() -> Pair {
        "BTC/USDT".parse().unwrap()
    }

    #[test]
    fn source_labels_follow_the_contract() {
        assert_eq!(Source::Default.label(), "default");
        assert_eq!(Source::CommandLine.label(), "command line");
        assert_eq!(
            Source::AccountConfig {
                path: PathBuf::from("/home/op/.config/actrader/config.toml")
            }
            .label(),
            "account configuration (/home/op/.config/actrader/config.toml)"
        );
        assert_eq!(
            Source::Profile {
                name: "conservative".parse().unwrap(),
                path: PathBuf::from("/home/op/.config/actrader/profiles/conservative.toml"),
            }
            .label(),
            "profile conservative (/home/op/.config/actrader/profiles/conservative.toml)"
        );
        assert_eq!(Source::CommandLine.to_string(), "command line");
    }

    #[test]
    fn source_serialises_per_the_output_schema() {
        let json = |s: &Source| serde_json::to_value(s).unwrap();
        assert_eq!(
            json(&Source::Default),
            serde_json::json!({"kind": "default"})
        );
        assert_eq!(
            json(&Source::CommandLine),
            serde_json::json!({"kind": "command_line"})
        );
        assert_eq!(
            json(&Source::AccountConfig {
                path: "/c.toml".into()
            }),
            serde_json::json!({"kind": "account_config", "path": "/c.toml"})
        );
        assert_eq!(
            json(&Source::Profile {
                name: "fast".parse().unwrap(),
                path: "/p/fast.toml".into()
            }),
            serde_json::json!({"kind": "profile", "profile": "fast", "path": "/p/fast.toml"})
        );
    }

    #[test]
    fn sourced_pairs_a_value_with_its_source() {
        let s = Sourced::new(5u8, Source::CommandLine);
        assert_eq!(s.value, 5);
        assert_eq!(s.source, Source::CommandLine);
        assert_eq!(Sourced::default_value(7u8).source, Source::Default);
    }

    #[test]
    fn allocation_accepts_positive_decimals_up_to_eight_places() {
        for (s, shown) in [
            ("1000", "1000"),
            ("0.5", "0.5"),
            ("0.00000001", "0.00000001"),
            ("12.50", "12.5"),
        ] {
            assert_eq!(s.parse::<Allocation>().unwrap().to_string(), shown);
        }
        assert_eq!(Allocation::from_integer(1000).unwrap().to_string(), "1000");
    }

    #[test]
    fn allocation_refuses_everything_else() {
        for s in [
            "0",
            "0.0",
            "-5",
            "1e3",
            "0.000000001",
            "",
            " 1",
            "1 ",
            "+1",
            "1.",
            ".5",
            "abc",
            "1,5",
        ] {
            assert!(s.parse::<Allocation>().is_err(), "accepted {s:?}");
        }
        assert!(Allocation::from_integer(0).is_err());
        assert!(Allocation::from_integer(-1).is_err());
        let e = "0".parse::<Allocation>().unwrap_err();
        assert!(e.problem.contains("allocation"));
    }

    #[test]
    fn allocation_serialises_as_an_exact_string() {
        let a: Allocation = "1000.25".parse().unwrap();
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"1000.25\"");
        assert_eq!(a.get(), "1000.25".parse().unwrap());
    }

    #[test]
    fn dashboard_port_is_1024_to_65535_inclusive() {
        for s in ["1024", "8080", "65535"] {
            assert_eq!(s.parse::<DashboardPort>().unwrap().to_string(), s);
        }
        for s in [
            "1023", "0", "65536", "-1", "", "80 80", " 8080", "8080.0", "http",
        ] {
            assert!(s.parse::<DashboardPort>().is_err(), "accepted {s:?}");
        }
        assert_eq!(DashboardPort::from_integer(8080).unwrap().get(), 8080);
        assert!(DashboardPort::from_integer(1023).is_err());
        assert!(DashboardPort::from_integer(65536).is_err());
        let e = "80".parse::<DashboardPort>().unwrap_err();
        assert!(e.problem.contains("port"));
        assert!(e.fix.contains("1024") && e.fix.contains("65535"));
    }

    #[test]
    fn profile_name_is_alnum_dash_underscore_up_to_40_and_case_sensitive() {
        for s in ["a", "fast", "Fast", "My-Profile_2", &"A".repeat(40)] {
            assert_eq!(s.parse::<ProfileName>().unwrap().as_str(), s);
        }
        for s in [
            "",
            "a b",
            "bad/name",
            "../x",
            "a/b",
            "a.toml",
            &"a".repeat(41),
            "é",
        ] {
            assert!(s.parse::<ProfileName>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn profile_name_refusal_states_the_accepted_form() {
        let e = "bad/name".parse::<ProfileName>().unwrap_err();
        assert_eq!(e.fix, "1 to 40 letters, digits, hyphen or underscore");
    }

    #[test]
    fn operator_source_labels_the_dashboard_and_a_utc_minute() {
        let at = time::macros::datetime!(2026-12-30 10:15:03 UTC);
        let source = Source::Operator { at };
        assert_eq!(source.label(), "Operator, dashboard (2026-12-30 10:15 UTC)");
        let json = serde_json::to_string(&source).unwrap();
        assert!(
            json.contains("\"kind\":\"operator\"") && json.contains("2026-12-30T10:15:03Z"),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Source>(&json).unwrap(), source);
    }

    #[test]
    fn defaults_resolve_with_documented_values_and_sources() {
        let c = ResolvedConfig::with_defaults(pair(), Interval::H1);
        assert_eq!(c.pair.source, Source::CommandLine);
        assert_eq!(c.interval.source, Source::CommandLine);
        assert_eq!(c.mode, Sourced::default_value(Mode::Paper));
        assert_eq!(c.exchange, Sourced::default_value(Exchange::Binance));
        assert_eq!(c.allocation.value.to_string(), "1000");
        assert_eq!(c.allocation.source, Source::Default);
        assert!(c.port.is_none());
        assert_eq!(c.limits.len(), 13);
        assert!(c.limits.iter().all(|l| l.source == Source::Default));
    }

    #[test]
    fn approval_expiry_default_follows_the_interval() {
        let at = |i| {
            ResolvedConfig::with_defaults(pair(), i)
                .limit(LimitKey::ApprovalExpiry)
                .value
        };
        assert_eq!(at(Interval::M5), 5.into());
        assert_eq!(at(Interval::M15), 15.into());
        assert_eq!(at(Interval::D1), 30.into());
    }

    #[test]
    fn settings_view_lists_six_settings_then_thirteen_limits_then_the_ai_keys_in_order() {
        let rows = ResolvedConfig::with_defaults(pair(), Interval::H1).settings();
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            &keys[..6],
            ["exchange", "pair", "interval", "mode", "allocation", "port"]
        );
        let limit_keys: Vec<_> = LimitKey::ALL.iter().map(|k| k.key()).collect();
        assert_eq!(&keys[6..19], limit_keys.as_slice());
        assert_eq!(keys[19], "strategy_profile");
        assert!(keys[20..31].iter().all(|k| k.starts_with("ai.")));
        assert_eq!(&keys[31..], ["slippage", "event_move"]);
        assert_eq!(rows.len(), 19 + 1 + 11 + 2);
    }

    #[test]
    fn settings_view_shows_display_values_labels_and_sources() {
        let mut c = ResolvedConfig::with_defaults(pair(), Interval::H1);
        c.allocation = Sourced::new(
            "250.5".parse().unwrap(),
            Source::AccountConfig {
                path: "/c/config.toml".into(),
            },
        );
        c.port = Some(Sourced::new(
            DashboardPort::from_integer(8080).unwrap(),
            Source::CommandLine,
        ));
        c.limits[LimitKey::SpreadLimit as usize] = Sourced::new(
            "0.1".parse().unwrap(),
            Source::Profile {
                name: "tight".parse().unwrap(),
                path: "/c/profiles/tight.toml".into(),
            },
        );
        let rows = c.settings();
        let row = |key: &str| rows.iter().find(|r| r.key == key).unwrap();
        assert_eq!(row("exchange").value, "binance");
        assert_eq!(row("pair").value, "BTC/USDT");
        assert_eq!(row("pair").source, Source::CommandLine);
        assert_eq!(row("interval").value, "1h");
        assert_eq!(row("mode").value, "paper");
        assert_eq!(row("allocation").value, "250.5");
        assert_eq!(
            row("allocation").source.label(),
            "account configuration (/c/config.toml)"
        );
        assert_eq!(row("port").value, "8080");
        assert_eq!(row("risk_per_trade").label, "risk per trade");
        assert_eq!(row("risk_per_trade").value, "1%");
        assert_eq!(row("placement_window").value, "60s");
        assert_eq!(row("spread_limit").value, "0.1%");
        assert_eq!(
            row("spread_limit").source.label(),
            "profile tight (/c/profiles/tight.toml)"
        );
        assert_eq!(row("approval_expiry").value, "30m");
        assert_eq!(row("slippage").value, "0.1%");
        assert_eq!(row("slippage").source, Source::Default);
        assert_eq!(row("event_move").value, "3%");
    }

    #[test]
    fn environment_source_label_and_serialisation() {
        let s = Source::Environment {
            var: "ACTRADER_SLIPPAGE".into(),
        };
        assert_eq!(s.label(), "environment (ACTRADER_SLIPPAGE)");
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({"kind": "environment", "var": "ACTRADER_SLIPPAGE"})
        );
    }

    #[test]
    fn unset_port_shows_auto_from_default() {
        let rows = ResolvedConfig::with_defaults(pair(), Interval::H1).settings();
        let port = rows.iter().find(|r| r.key == "port").unwrap();
        assert_eq!(port.value, "auto");
        assert_eq!(port.source, Source::Default);
    }

    #[test]
    fn layer_starts_empty() {
        let l = SettingsLayer::default();
        assert!(
            l.mode.is_none() && l.exchange.is_none() && l.allocation.is_none() && l.port.is_none()
        );
        assert!(l.limits.is_empty());
    }
}
