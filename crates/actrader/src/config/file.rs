//! TOML settings files (contracts/config-file.md): `config.toml` and `profiles/<name>.toml`.
//! Both share one schema. Unknown keys at either level are refused, TOML floats are never
//! accepted for decimal values, and every problem found is reported, not just the first.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use toml::{Table, Value};

use super::ai;
use super::execution::{self, ExecKey};
use super::limits::{self, LimitKey};
use super::resolve::{NOT_STARTED, refuse};
use super::{Allocation, DashboardPort, SettingsLayer, Source};
use crate::agents::strategy_profiles::StrategyProfile;
use crate::domain::mode::{Exchange, Mode};
use crate::error::{AppError, ValueError};

/// Top-level keys the schema accepts; `limits` is the only table.
const KEYS: [&str; 9] = [
    "mode",
    "exchange",
    "allocation",
    "port",
    "limits",
    "ai",
    "slippage",
    "event_move",
    "strategy_profile",
];

/// Parse the text of one settings file into a layer stamped by `source`. Values that parse are
/// kept; each problem becomes an error naming the setting, the file, and the fix.
pub fn parse(text: &str, source: &Source, path: &Path) -> (SettingsLayer, Vec<AppError>) {
    let mut layer = SettingsLayer::default();
    let mut errors = Vec::new();
    let table = match text.parse::<Table>() {
        Ok(table) => table,
        Err(e) => {
            errors.push(invalid_toml(text, path, &e));
            return (layer, errors);
        }
    };
    let collect = |errors: &mut Vec<AppError>, setting: &str, result: Result<(), ValueError>| {
        if let Err(e) = result {
            errors.push(refuse(setting, source, e));
        }
    };
    for (key, value) in &table {
        match key.as_str() {
            "mode" => collect(
                &mut errors,
                "mode",
                text_value("mode", value)
                    .and_then(str::parse::<Mode>)
                    .map(|v| layer.mode = Some(v)),
            ),
            "exchange" => collect(
                &mut errors,
                "exchange",
                text_value("exchange", value)
                    .and_then(str::parse::<Exchange>)
                    .map(|v| layer.exchange = Some(v)),
            ),
            "allocation" => collect(
                &mut errors,
                "allocation",
                allocation(value).map(|v| layer.allocation = Some(v)),
            ),
            "port" => collect(
                &mut errors,
                "port",
                port(value).map(|v| layer.port = Some(v)),
            ),
            "limits" => match value {
                Value::Table(limits) => parse_limits(limits, source, path, &mut layer, &mut errors),
                _ => errors.push(refuse(
                    "limits",
                    source,
                    ValueError::new(
                        "limits must be a table",
                        "write a [limits] table with one entry per limit",
                    ),
                )),
            },
            "slippage" => collect(
                &mut errors,
                "slippage",
                exec_param(ExecKey::Slippage, value).map(|v| layer.slippage = Some(v)),
            ),
            "event_move" => collect(
                &mut errors,
                "event_move",
                exec_param(ExecKey::EventMove, value).map(|v| layer.event_move = Some(v)),
            ),
            "strategy_profile" => collect(
                &mut errors,
                "strategy_profile",
                text_value("strategy_profile", value)
                    .and_then(StrategyProfile::parse_named)
                    .map(|v| layer.strategy_profile = Some(v)),
            ),
            "ai" => ai::parse_table(value, source, path, &mut layer.ai, &mut errors),
            other => errors.push(unknown_key(other, source, path, &KEYS)),
        }
    }
    (layer, errors)
}

fn parse_limits(
    table: &Table,
    source: &Source,
    path: &Path,
    layer: &mut SettingsLayer,
    errors: &mut Vec<AppError>,
) {
    for (name, value) in table {
        let Some(key) = LimitKey::from_key(name) else {
            let valid: Vec<&str> = LimitKey::ALL.iter().map(|k| k.key()).collect();
            errors.push(unknown_key(name, source, path, &valid));
            continue;
        };
        match limit_value(key, value) {
            Ok(v) => {
                layer.limits.insert(key, v);
            }
            Err(e) => errors.push(refuse(key.spec().label, source, e)),
        }
    }
}

/// The accepted form of a profile name, for the answer to one that is not.
pub const PROFILE_NAME_FORM: &str = "1 to 40 letters, digits, hyphen or underscore";

/// The file in `dir` whose name is exactly `<name>.toml`, found by listing the directory: a file
/// system that ignores letter case must not let `Cautious` reach `cautious.toml`.
pub fn find_profile_exact(dir: &Path, name: &str) -> Option<PathBuf> {
    let wanted = format!("{name}.toml");
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_str() == Some(wanted.as_str()))
        .then(|| dir.join(wanted))
}

/// The existing profile file whose name equals `name` ignoring letter case, with its own name:
/// saving under a name that differs only in case is saving over this profile.
pub fn find_profile_ignoring_case(dir: &Path, name: &str) -> Option<(String, PathBuf)> {
    let lower = name.to_ascii_lowercase();
    let mut found: Vec<String> = profile_names(dir)
        .into_iter()
        .filter(|n| n.to_ascii_lowercase() == lower)
        .collect();
    found.sort();
    // An exact match wins when two spellings somehow exist.
    let own = found
        .iter()
        .find(|n| n.as_str() == name)
        .or_else(|| found.first())?
        .clone();
    let path = dir.join(format!("{own}.toml"));
    Some((own, path))
}

/// Every profile file name (without `.toml`) in `dir` that is a valid profile name, sorted.
pub fn profile_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let stem = file.strip_suffix(".toml")?;
            stem.parse::<super::ProfileName>()
                .ok()
                .map(|n| n.to_string())
        })
        .collect();
    names.sort();
    names
}

/// The text of a page-saved profile: `values` maps form keys (`risk_per_trade`,
/// `strategy_profile`, `tier.<role>`) to their display notation. Limits go under `[limits]`, the
/// tiers under `[ai.tier]`, in notation [`parse`] reads back.
pub fn render_profile(
    instance: &str,
    at: OffsetDateTime,
    values: &BTreeMap<String, String>,
) -> String {
    use time::format_description::well_known::Rfc3339;
    let stamp = at.format(&Rfc3339).unwrap_or_default();
    let mut out = format!("# Saved from the dashboard of Instance {instance} at {stamp}.\n");
    let quote = |v: &str| format!("\"{v}\"");
    if let Some(profile) = values.get("strategy_profile") {
        out.push_str(&format!("strategy_profile = {}\n", quote(profile)));
    }
    out.push_str("\n[limits]\n");
    for key in LimitKey::ALL {
        if let Some(v) = values.get(key.key()) {
            // Counts are TOML integers; every other unit is a quoted string.
            if v.chars().all(|c| c.is_ascii_digit()) {
                out.push_str(&format!("{} = {v}\n", key.key()));
            } else {
                out.push_str(&format!("{} = {}\n", key.key(), quote(v)));
            }
        }
    }
    let tiers: Vec<(&str, &String)> = values
        .iter()
        .filter_map(|(k, v)| k.strip_prefix("tier.").map(|role| (role, v)))
        .collect();
    if !tiers.is_empty() {
        out.push_str("\n[ai.tier]\n");
        for (role, tier) in tiers {
            out.push_str(&format!("{role} = {}\n", quote(tier)));
        }
    }
    out
}

/// Write the profile `name` into `dir` (created 0700): a temporary file in the same directory at
/// 0600, then a rename. Returns the path written.
pub fn write_profile(dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    crate::paths::create_private_dir_all(dir)?;
    let path = dir.join(format!("{name}.toml"));
    crate::paths::write_private_file_atomic(&path, text.as_bytes())?;
    Ok(path)
}

/// The settings a profile file holds as `key -> notation` (`limits.` and `ai.tier.` entries named
/// as the form keys), read without validating the values against any bound. `None` when the
/// text is not TOML. Used to show the old values on an overwrite and by `profile show`.
pub fn profile_entries(text: &str) -> Option<BTreeMap<String, String>> {
    let table: Table = text.parse().ok()?;
    let mut out = BTreeMap::new();
    let show = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    for (key, value) in &table {
        match (key.as_str(), value) {
            ("limits", Value::Table(limits)) => {
                for (k, v) in limits {
                    out.insert(k.clone(), show(v));
                }
            }
            ("ai", Value::Table(ai)) => {
                for (k, v) in ai {
                    match v {
                        Value::Table(sub) => {
                            for (name, v) in sub {
                                out.insert(format!("ai.{k}.{name}"), show(v));
                            }
                        }
                        other => {
                            out.insert(format!("ai.{k}"), show(other));
                        }
                    }
                }
            }
            (_, Value::Table(_)) => {}
            (k, v) => {
                out.insert(k.to_owned(), show(v));
            }
        }
    }
    Some(out)
}

/// A page-saved profile's key for a setting in [`profile_entries`] notation: tiers live under
/// `ai.tier.<role>` in the file and `tier.<role>` on the page.
pub fn file_key(form_key: &str) -> String {
    form_key
        .strip_prefix("tier.")
        .map_or_else(|| form_key.to_owned(), |role| format!("ai.tier.{role}"))
}

pub(super) fn unknown_key(key: &str, source: &Source, path: &Path, valid: &[&str]) -> AppError {
    let fix = if matches!(key, "pair" | "interval") {
        format!("remove `{key}`: pair and interval are given on the command line only")
    } else {
        format!(
            "remove it or fix the spelling; accepted keys here: {}",
            valid.join(", ")
        )
    };
    AppError::invalid(
        format!("unknown setting `{key}` in {}", path.display()),
        NOT_STARTED,
        fix,
    )
    .with_setting(key, source.label())
}

fn invalid_toml(text: &str, path: &Path, err: &toml::de::Error) -> AppError {
    let place = err.span().map_or(String::new(), |span| {
        let line = text[..span.start.min(text.len())].matches('\n').count() + 1;
        format!(" at line {line}")
    });
    AppError::invalid(
        format!(
            "cannot parse {}{place}: {}",
            path.display(),
            err.message().trim()
        ),
        NOT_STARTED,
        format!("correct the TOML syntax in {}", path.display()),
    )
}

fn float_error(setting: &str) -> ValueError {
    ValueError::new(
        format!("{setting} is written as a TOML float"),
        "write decimal values in quotes, e.g. \"1.5\"",
    )
}

fn type_error(setting: &str, expected: &str) -> ValueError {
    ValueError::new(
        format!("{setting} has the wrong type"),
        format!("write {expected}"),
    )
}

fn text_value<'a>(setting: &str, value: &'a Value) -> Result<&'a str, ValueError> {
    value
        .as_str()
        .ok_or_else(|| type_error(setting, &format!("{setting} as a quoted string")))
}

fn allocation(value: &Value) -> Result<Allocation, ValueError> {
    match value {
        Value::String(s) => s.parse(),
        Value::Integer(i) => Allocation::from_integer(*i),
        Value::Float(_) => Err(float_error("allocation")),
        _ => Err(type_error("allocation", "a quoted decimal or an integer")),
    }
}

fn port(value: &Value) -> Result<DashboardPort, ValueError> {
    match value {
        Value::Integer(i) => DashboardPort::from_integer(*i),
        Value::Float(_) => Err(float_error("port")),
        _ => Err(type_error("port", "an integer from 1024 to 65535")),
    }
}

fn exec_param(key: ExecKey, value: &Value) -> Result<rust_decimal::Decimal, ValueError> {
    match value {
        Value::String(s) => execution::parse_percent(key, s),
        Value::Integer(i) => execution::parse_percent_integer(key, *i),
        Value::Float(_) => Err(execution::float_error(key)),
        _ => Err(type_error(key.key(), "a quoted percentage or an integer")),
    }
}

fn limit_value(key: LimitKey, value: &Value) -> Result<limits::LimitValue, ValueError> {
    match value {
        Value::String(s) => limits::parse_limit(key, s, limits::Syntax::TomlString),
        Value::Integer(i) => limits::parse_limit_integer(key, *i),
        Value::Float(_) => Err(limits::float_error(key)),
        _ => Err(type_error(key.spec().label, "a quoted value or an integer")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rust_decimal::Decimal;

    use super::*;

    fn path() -> PathBuf {
        PathBuf::from("/c/config.toml")
    }

    fn source() -> Source {
        Source::AccountConfig { path: path() }
    }

    fn load(text: &str) -> (SettingsLayer, Vec<AppError>) {
        parse(text, &source(), &path())
    }

    fn render(errors: &[AppError]) -> String {
        errors.iter().map(AppError::render).collect()
    }

    fn refused(text: &str) -> String {
        let (_, errors) = load(text);
        assert!(!errors.is_empty(), "accepted: {text}");
        let rendered = render(&errors);
        assert!(
            rendered.contains("done: no Instance was started"),
            "{rendered}"
        );
        rendered
    }

    const FULL: &str = r#"
mode = "paper"
exchange = "binance"
allocation = "1000"
port = 8080

[limits]
risk_per_trade = "1%"
position_value_cap = "100%"
min_reward_to_risk = "1.5"
liquidity_fraction = "1%"
pair_exposure = "50%"
placement_window = "60s"
entries_per_day = 4
instance_daily_loss = "3%"
instance_drawdown = "8%"
account_daily_loss = "5%"
account_drawdown = "10%"
spread_limit = "0.2%"
approval_expiry = "30m"
"#;

    #[test]
    fn the_contract_example_is_accepted_in_full() {
        let (layer, errors) = load(FULL);
        assert!(errors.is_empty(), "{}", render(&errors));
        assert_eq!(layer.mode, Some(Mode::Paper));
        assert_eq!(layer.exchange, Some(Exchange::Binance));
        assert_eq!(layer.allocation.unwrap().to_string(), "1000");
        assert_eq!(layer.port.unwrap().get(), 8080);
        assert_eq!(layer.limits.len(), 13);
        assert_eq!(layer.limits[&LimitKey::RiskPerTrade], Decimal::from(1));
        assert_eq!(layer.limits[&LimitKey::EntriesPerDay], Decimal::from(4));
    }

    #[test]
    fn empty_file_is_an_empty_layer() {
        let (layer, errors) = load("");
        assert!(errors.is_empty());
        assert_eq!(layer, SettingsLayer::default());
    }

    #[test]
    fn unknown_keys_are_refused_at_both_levels_naming_key_and_file() {
        let text = refused("colour = \"red\"\n");
        assert!(
            text.contains("unknown setting `colour` in /c/config.toml"),
            "{text}"
        );
        let text = refused("[limits]\nrisk_per_tradee = \"1%\"\n");
        assert!(
            text.contains("unknown setting `risk_per_tradee` in /c/config.toml"),
            "{text}"
        );
        assert!(text.contains("risk_per_trade"), "valid keys listed: {text}");
    }

    #[test]
    fn pair_and_interval_are_unknown_and_explained() {
        for key in ["pair", "interval"] {
            let text = refused(&format!("{key} = \"x\"\n"));
            assert!(text.contains(&format!("unknown setting `{key}`")), "{text}");
            assert!(text.contains("command line only"), "{text}");
        }
    }

    #[test]
    fn every_unknown_key_is_reported() {
        let (_, errors) = load("a = 1\nb = 2\n[limits]\nc = 3\n");
        assert_eq!(errors.len(), 3);
    }

    #[test]
    fn floats_are_refused_for_every_decimal_field() {
        let text = refused("allocation = 1.5\n");
        assert!(text.contains("write decimal values in quotes"), "{text}");
        assert!(
            text.contains("setting: allocation (from account configuration"),
            "{text}"
        );
        let text = refused("port = 8080.0\n");
        assert!(text.contains("write decimal values in quotes"), "{text}");
        for key in LimitKey::ALL {
            let text = refused(&format!("[limits]\n{} = 1.0\n", key.key()));
            assert!(
                text.contains("write decimal values in quotes"),
                "{key:?}: {text}"
            );
            assert!(
                text.contains(&format!("setting: {} (from", key.spec().label)),
                "{key:?}: {text}"
            );
        }
    }

    #[test]
    fn allocation_takes_string_or_integer() {
        for (text, shown) in [
            ("allocation = \"0.5\"", "0.5"),
            ("allocation = 250", "250"),
            ("allocation = \"1.12345678\"", "1.12345678"),
        ] {
            let (layer, errors) = load(text);
            assert!(errors.is_empty(), "{text}");
            assert_eq!(layer.allocation.unwrap().to_string(), shown);
        }
        for bad in [
            "allocation = 0",
            "allocation = -5",
            "allocation = \"-5\"",
            "allocation = \"1e3\"",
            "allocation = \"1.123456789\"",
            "allocation = true",
        ] {
            refused(bad);
        }
    }

    #[test]
    fn port_takes_an_integer_in_range_only() {
        assert_eq!(load("port = 1024").0.port.unwrap().get(), 1024);
        assert_eq!(load("port = 65535").0.port.unwrap().get(), 65535);
        for bad in ["port = 80", "port = 70000", "port = \"8080\"", "port = -1"] {
            refused(bad);
        }
    }

    #[test]
    fn every_limit_unit_accepts_its_string_and_integer_forms() {
        let cases = [
            ("risk_per_trade", "\"1%\"", "1"),
            ("risk_per_trade", "\"0.5\"", "0.5"),
            ("risk_per_trade", "1", "1"),
            ("min_reward_to_risk", "\"1.5\"", "1.5"),
            ("min_reward_to_risk", "2", "2"),
            ("placement_window", "\"60s\"", "60"),
            ("placement_window", "60", "60"),
            ("approval_expiry", "\"30m\"", "30"),
            ("approval_expiry", "30", "30"),
            ("entries_per_day", "4", "4"),
        ];
        for (key, written, expected) in cases {
            let (layer, errors) = load(&format!("[limits]\n{key} = {written}\n"));
            assert!(errors.is_empty(), "{key} = {written}: {}", render(&errors));
            let k = LimitKey::from_key(key).unwrap();
            assert_eq!(
                layer.limits[&k],
                expected.parse::<Decimal>().unwrap(),
                "{key} = {written}"
            );
        }
    }

    #[test]
    fn wrong_syntax_per_unit_is_refused() {
        for bad in [
            "placement_window = \"1m\"",
            "approval_expiry = \"1h\"",
            "entries_per_day = \"4\"",
            "risk_per_trade = \"1 %\"",
            "risk_per_trade = \"-1%\"",
            "risk_per_trade = true",
        ] {
            refused(&format!("[limits]\n{bad}\n"));
        }
    }

    #[test]
    fn mode_and_exchange_must_be_known_strings() {
        refused("mode = \"turbo\"");
        refused("mode = 1");
        refused("exchange = \"kraken\"");
        assert_eq!(load("mode = \"live\"").0.mode, Some(Mode::Live));
    }

    #[test]
    fn limits_must_be_a_table() {
        refused("limits = 1\n");
    }

    #[test]
    fn invalid_toml_names_the_file_and_line() {
        let text = refused("mode = \"paper\"\nallocation = \n");
        assert!(
            text.contains("cannot parse /c/config.toml at line 2"),
            "{text}"
        );
    }

    #[test]
    fn errors_are_stamped_with_the_layer_source() {
        let profile = Source::Profile {
            name: "fast".parse().unwrap(),
            path: PathBuf::from("/c/profiles/fast.toml"),
        };
        let (_, errors) = parse(
            "allocation = 1.5\n",
            &profile,
            Path::new("/c/profiles/fast.toml"),
        );
        let text = render(&errors);
        assert!(
            text.contains("setting: allocation (from profile fast (/c/profiles/fast.toml))"),
            "{text}"
        );
    }
}

/// Property tests: random in-bounds values round-trip through the profile writer and parser
/// (feature 011).
#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::agents::roles::{AgentRole, ModelTier};
    use crate::config::limits::INSTANCE_KEYS;

    fn at() -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH
    }

    proptest! {
        #[test]
        fn in_bounds_values_round_trip_through_the_writer_and_the_parser(
            seed in proptest::collection::vec(0u32..1000, 10),
            profile in 0usize..4,
            tiers in proptest::collection::vec(any::<bool>(), 4),
        ) {
            let mut wanted = BTreeMap::new();
            let mut expected = BTreeMap::new();
            for (key, n) in INSTANCE_KEYS.into_iter().zip(&seed) {
                let spec = key.spec();
                let low = spec.tightest.min(spec.loosest);
                let high = spec.tightest.max(spec.loosest);
                // A value inside the bounds, on the grid of the unit's notation.
                let raw = low + (high - low) * rust_decimal::Decimal::from(*n)
                    / rust_decimal::Decimal::from(1000);
                let value = if matches!(
                    spec.unit,
                    limits::Unit::Count | limits::Unit::Seconds | limits::Unit::Minutes
                ) {
                    raw.round()
                } else {
                    raw.round_dp(2)
                };
                if limits::check_bounds(key, value).is_err() {
                    continue;
                }
                wanted.insert(key.key().to_owned(), limits::format_limit(key, value));
                expected.insert(key, value);
            }
            let names = StrategyProfile::names();
            wanted.insert("strategy_profile".to_owned(), names[profile].to_owned());
            for (role, high) in AgentRole::ALL.into_iter().zip(&tiers) {
                let tier = if *high { ModelTier::Advanced } else { ModelTier::Standard };
                wanted.insert(format!("tier.{}", role.as_str()), tier.as_str().to_owned());
            }
            let text = render_profile("0193f2a4", at(), &wanted);
            let path = PathBuf::from("/c/profiles/p.toml");
            let source = Source::AccountConfig { path: path.clone() };
            let (layer, errors) = parse(&text, &source, &path);
            prop_assert!(errors.is_empty(), "{errors:?}\n{text}");
            prop_assert_eq!(layer.limits.len(), expected.len());
            for (key, value) in expected {
                prop_assert_eq!(layer.limits[&key], value, "{:?}", key);
            }
            prop_assert_eq!(layer.strategy_profile.map(|p| p.name()), Some(names[profile]));
            prop_assert_eq!(layer.ai.tiers.len(), 4);
        }
    }
}
