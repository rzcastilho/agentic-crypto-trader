//! Layering (data-model.md §3): `default ← account ← profile ← command line`. The last layer that
//! sets a key wins and stamps its `Source`. Validation collects every problem it finds, each with
//! the setting label, the source that supplied the value, the problem, and the fix.

use std::io::ErrorKind;
use std::path::Path;

use super::ai::{self, AiLayer};
use super::execution::{self, ExecKey};
use super::file;
use super::limits::{self, LimitKey, LimitValue, Syntax};
use super::{
    Allocation, DashboardPort, ProfileName, ResolvedConfig, SettingsLayer, Source, Sourced,
};
use crate::agents::roles::{AgentRole, ModelTier};
use crate::agents::strategy_profiles::StrategyProfile;
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::error::{AppError, ValueError};
use crate::paths::Paths;

/// What the program did when input was refused: validation and binding precede any creation.
pub const NOT_STARTED: &str = "no Instance was started";

/// One settings layer and the source it stamps on every value it sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub source: Source,
    pub settings: SettingsLayer,
}

impl Layer {
    pub fn new(source: Source, settings: SettingsLayer) -> Self {
        Self { source, settings }
    }
}

/// Read the optional account configuration and, when `profile` is given, that profile, as layers
/// in precedence order (account first). Absent files are normal; an absent profile, an
/// unreadable file, or a malformed one is an error naming its path. Every problem is collected
/// and the layers that did load are still returned.
pub fn load_layers(paths: &Paths, profile: Option<&str>) -> (Vec<Layer>, Vec<AppError>) {
    let mut layers = Vec::new();
    let mut errors = Vec::new();

    let account = paths.config_file();
    let source = Source::AccountConfig {
        path: account.clone(),
    };
    match read_optional(&account) {
        Ok(Some(text)) => collect_layer(&text, source, &account, &mut layers, &mut errors),
        Ok(None) => {}
        Err(e) => errors.push(unreadable(&account, &e)),
    }

    let Some(profile) = profile else {
        return (layers, errors);
    };
    let name = match profile.parse::<ProfileName>() {
        Ok(name) => name,
        Err(e) => {
            errors.push(refuse("profile", &Source::CommandLine, e));
            return (layers, errors);
        }
    };
    // The name is matched exactly by listing the directory, so a file system that ignores case
    // cannot let `Cautious` reach `cautious.toml`.
    let path = paths.profile_file(name.as_str());
    let exact = file::find_profile_exact(&paths.profiles_dir(), name.as_str());
    match exact.map_or(Ok(None), |p| read_optional(&p)) {
        Ok(Some(text)) => {
            let source = Source::Profile {
                name,
                path: path.clone(),
            };
            collect_layer(&text, source, &path, &mut layers, &mut errors);
        }
        Ok(None) => errors.push(missing_profile(&name, paths)),
        Err(e) => errors.push(unreadable(&path, &e)),
    }
    (layers, errors)
}

fn collect_layer(
    text: &str,
    source: Source,
    path: &Path,
    layers: &mut Vec<Layer>,
    errors: &mut Vec<AppError>,
) {
    let (settings, problems) = file::parse(text, &source, path);
    errors.extend(problems);
    layers.push(Layer::new(source, settings));
}

/// The file's text, or `None` when the file does not exist.
fn read_optional(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn unreadable(path: &Path, err: &std::io::Error) -> AppError {
    AppError::invalid(
        format!("cannot read {}: {err}", path.display()),
        NOT_STARTED,
        format!("make {} a readable TOML file or remove it", path.display()),
    )
}

fn missing_profile(name: &ProfileName, paths: &Paths) -> AppError {
    let dir = paths.profiles_dir();
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let stem = file.strip_suffix(".toml")?;
            stem.parse::<ProfileName>().ok().map(|n| n.to_string())
        })
        .collect();
    found.sort();
    let listing = if found.is_empty() {
        format!("none found in {}", dir.display())
    } else {
        format!("found in {}: {}", dir.display(), found.join(", "))
    };
    refuse(
        "profile",
        &Source::CommandLine,
        ValueError::new(
            format!(
                "profile \"{name}\" does not exist: {} was not found",
                paths.profile_file(name.as_str()).display()
            ),
            format!("choose an existing profile ({listing}) or create the file"),
        ),
    )
}

/// Merge `layers` (lowest precedence first) over the built-in defaults.
pub fn resolve(pair: Pair, interval: Interval, layers: &[Layer]) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair, interval);
    for layer in layers {
        let s = &layer.settings;
        fn stamp<T>(value: T, source: &Source) -> Sourced<T> {
            Sourced::new(value, source.clone())
        }
        if let Some(v) = s.mode {
            config.mode = stamp(v, &layer.source);
        }
        if let Some(v) = s.exchange {
            config.exchange = stamp(v, &layer.source);
        }
        if let Some(v) = s.allocation {
            config.allocation = stamp(v, &layer.source);
        }
        if let Some(v) = s.port {
            config.port = Some(stamp(v, &layer.source));
        }
        if let Some(v) = s.slippage {
            config.slippage = stamp(v, &layer.source);
        }
        if let Some(v) = s.event_move {
            config.event_move = stamp(v, &layer.source);
        }
        if let Some(v) = s.strategy_profile {
            config.strategy_profile = stamp(v, &layer.source);
        }
        for (&key, &value) in &s.limits {
            config.limits[key as usize] = stamp(value, &layer.source);
        }
        config.ai.apply(&s.ai, &layer.source);
    }
    config
}

/// Tie a [`ValueError`] to the setting and the source that supplied the value (exit 2).
pub fn refuse(setting: &str, source: &Source, err: ValueError) -> AppError {
    err.into_app_error(setting, source.label(), NOT_STARTED)
}

/// Collect the problem with `text` parsed as `T` into `errors`.
pub fn parse_or_collect<T: std::str::FromStr<Err = ValueError>>(
    setting: &str,
    text: &str,
    source: &Source,
    errors: &mut Vec<AppError>,
) -> Option<T> {
    match text.parse() {
        Ok(value) => Some(value),
        Err(e) => {
            errors.push(refuse(setting, source, e));
            None
        }
    }
}

/// Unparsed option text for one layer; `limits` holds `KEY=VALUE` strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawSettings {
    pub mode: Option<String>,
    pub exchange: Option<String>,
    pub allocation: Option<String>,
    pub port: Option<String>,
    pub limits: Vec<String>,
    pub slippage: Option<String>,
    pub event_move: Option<String>,
    pub strategy_profile: Option<String>,
    /// `ROLE=TIER` strings from `--tier`.
    pub tiers: Vec<String>,
    /// The text of `--ai-daily-cap` (feature 012).
    pub ai_daily_cap: Option<String>,
}

impl RawSettings {
    /// Parse every value, keeping the ones that parse and collecting a problem for each that
    /// does not. Bounds and availability are checked later by [`validation_errors`].
    pub fn parse(&self, source: &Source) -> (SettingsLayer, Vec<AppError>) {
        let mut errors = Vec::new();
        let layer =
            SettingsLayer {
                mode: self
                    .mode
                    .as_deref()
                    .and_then(|t| parse_or_collect::<Mode>("mode", t, source, &mut errors)),
                exchange: self
                    .exchange
                    .as_deref()
                    .and_then(|t| parse_or_collect::<Exchange>("exchange", t, source, &mut errors)),
                allocation: self.allocation.as_deref().and_then(|t| {
                    parse_or_collect::<Allocation>("allocation", t, source, &mut errors)
                }),
                port: self.port.as_deref().and_then(|t| {
                    parse_or_collect::<DashboardPort>("port", t, source, &mut errors)
                }),
                limits: self
                    .limits
                    .iter()
                    .filter_map(|arg| parse_limit_arg(arg, source, &mut errors))
                    .collect(),
                ai: AiLayer {
                    tiers: self
                        .tiers
                        .iter()
                        .filter_map(|arg| parse_tier_arg(arg, source, &mut errors))
                        .collect(),
                    daily_spend_cap: self.ai_daily_cap.as_deref().and_then(|t| {
                        let setting = ai::daily_cap_name(source);
                        match ai::parse_daily_cap(setting, t) {
                            Ok(cap) => Some(cap),
                            Err(e) => {
                                errors.push(refuse(setting, source, e));
                                None
                            }
                        }
                    }),
                    ..AiLayer::default()
                },
                slippage: self
                    .slippage
                    .as_deref()
                    .and_then(|t| parse_exec_param(ExecKey::Slippage, t, source, &mut errors)),
                event_move: self
                    .event_move
                    .as_deref()
                    .and_then(|t| parse_exec_param(ExecKey::EventMove, t, source, &mut errors)),
                strategy_profile: self.strategy_profile.as_deref().and_then(|t| {
                    match StrategyProfile::parse_named(t) {
                        Ok(profile) => Some(profile),
                        Err(e) => {
                            errors.push(refuse("strategy_profile", source, e));
                            None
                        }
                    }
                }),
            };
        (layer, errors)
    }
}

/// A percentage for `slippage` or `event_move`, as a fraction; the problem is collected.
fn parse_exec_param(
    key: ExecKey,
    text: &str,
    source: &Source,
    errors: &mut Vec<AppError>,
) -> Option<rust_decimal::Decimal> {
    match execution::parse_percent(key, text) {
        Ok(value) => Some(value),
        Err(e) => {
            errors.push(refuse(key.key(), source, e));
            None
        }
    }
}

/// The environment layers (`ACTRADER_SLIPPAGE`, `ACTRADER_EVENT_MOVE`), lowest precedence first,
/// to sit above the files and below the command line. `get` reads one variable; an unset or
/// empty variable sets nothing.
pub fn environment_layers(get: impl Fn(&str) -> Option<String>) -> (Vec<Layer>, Vec<AppError>) {
    let mut layers = Vec::new();
    let mut errors = Vec::new();
    for key in ExecKey::ALL {
        let var = key.env_var();
        let Some(text) = get(var).filter(|t| !t.is_empty()) else {
            continue;
        };
        let source = Source::Environment {
            var: var.to_owned(),
        };
        let mut layer = SettingsLayer::default();
        let value = parse_exec_param(key, &text, &source, &mut errors);
        match key {
            ExecKey::Slippage => layer.slippage = value,
            ExecKey::EventMove => layer.event_move = value,
        }
        layers.push(Layer::new(source, layer));
    }
    (layers, errors)
}

/// [`environment_layers`] over the process environment.
pub fn process_environment_layers() -> (Vec<Layer>, Vec<AppError>) {
    environment_layers(|name| {
        std::env::var_os(name).map(|v| {
            v.into_string()
                .unwrap_or_else(|v| v.to_string_lossy().into_owned())
        })
    })
}

/// `KEY=VALUE` from `--limit`; later repeats of a key win when collected into the layer's map.
/// One `--tier ROLE=TIER`: the role and the tier, or the problem naming the roles and tiers there
/// are (feature 011, FR-027).
fn parse_tier_arg(
    arg: &str,
    source: &Source,
    errors: &mut Vec<AppError>,
) -> Option<(AgentRole, ModelTier)> {
    let roles = || {
        AgentRole::ALL
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let tiers = || ModelTier::ALL.map(ModelTier::as_str).join(", ");
    let Some((name, text)) = arg.split_once('=') else {
        errors.push(refuse(
            "tier",
            source,
            ValueError::new(
                format!("tier \"{arg}\" is not written as ROLE=TIER"),
                format!("write --tier ROLE=TIER with ROLE one of {}", roles()),
            ),
        ));
        return None;
    };
    let Some(role) = AgentRole::ALL.into_iter().find(|r| r.as_str() == name) else {
        errors.push(refuse(
            "tier",
            source,
            ValueError::new(
                format!("tier role \"{name}\" is not recognised"),
                format!("use one of {}", roles()),
            ),
        ));
        return None;
    };
    let Some(tier) = ModelTier::parse(text) else {
        errors.push(refuse(
            &format!("tier.{name}"),
            source,
            ValueError::new(
                format!("tier \"{text}\" is not a model tier for the {name} role"),
                format!("use one of {}", tiers()),
            ),
        ));
        return None;
    };
    Some((role, tier))
}

fn parse_limit_arg(
    arg: &str,
    source: &Source,
    errors: &mut Vec<AppError>,
) -> Option<(LimitKey, LimitValue)> {
    let valid_keys = || {
        LimitKey::ALL
            .iter()
            .map(|k| k.key())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some((name, text)) = arg.split_once('=') else {
        errors.push(refuse(
            "limit",
            source,
            ValueError::new(
                format!("limit \"{arg}\" is not written as KEY=VALUE"),
                format!("write --limit KEY=VALUE with KEY one of {}", valid_keys()),
            ),
        ));
        return None;
    };
    let Some(key) = LimitKey::from_key(name) else {
        errors.push(refuse(
            "limit",
            source,
            ValueError::new(
                format!("limit key \"{name}\" is not recognised"),
                format!("use one of {}", valid_keys()),
            ),
        ));
        return None;
    };
    match limits::parse_limit(key, text, Syntax::CommandLine) {
        Ok(value) => Some((key, value)),
        Err(e) => {
            errors.push(refuse(key.spec().label, source, e));
            None
        }
    }
}

/// Check the resolved set: the mode can start, every limit is inside its bounds, and the
/// approval expiry fits the interval. Every problem is returned, none short-circuits.
pub fn validation_errors(config: &ResolvedConfig) -> Vec<AppError> {
    let mut errors = value_errors(config);
    errors.extend(consistency_errors(config));
    errors
}

/// The per-value checks: the mode can start and every limit is inside its bounds.
pub fn value_errors(config: &ResolvedConfig) -> Vec<AppError> {
    let mut errors = Vec::new();
    if let Err(e) = config.mode.value.validate_available() {
        errors.push(refuse("mode", &config.mode.source, e));
    }
    for key in LimitKey::ALL {
        let limit = config.limit(key);
        if let Err(e) = limits::check_bounds(key, limit.value) {
            errors.push(refuse(key.spec().label, &limit.source, e));
        }
    }
    for (key, param) in [
        (ExecKey::Slippage, &config.slippage),
        (ExecKey::EventMove, &config.event_move),
    ] {
        if let Err(e) = execution::check_bounds(key, param.value) {
            errors.push(refuse(key.key(), &param.source, e));
        }
    }
    // The cap may not exceed the allocation resolved alongside it (feature 012, FR-008).
    if let Some(cap) = &config.ai.daily_spend_cap {
        let allocation = config.allocation.value.get();
        if cap.value > allocation {
            let name = ai::daily_cap_name(&cap.source);
            errors.push(
                refuse(
                    name,
                    &cap.source,
                    ai::daily_cap_error(
                        name,
                        &cap.value.normalize().to_string(),
                        &format!("it is above the allocation {}", allocation.normalize()),
                    ),
                )
                .with_setting("allocation", config.allocation.source.label()),
            );
        }
    }
    errors
}

/// The cross-key rule: the approval expiry may not exceed one interval.
pub fn consistency_errors(config: &ResolvedConfig) -> Vec<AppError> {
    let mut errors = Vec::new();
    let expiry = config.limit(LimitKey::ApprovalExpiry);
    let in_bounds = limits::check_bounds(LimitKey::ApprovalExpiry, expiry.value).is_ok();
    if let (true, Err(e)) = (
        in_bounds,
        limits::check_approval_expiry_vs_interval(expiry.value, config.interval.value),
    ) {
        errors.push(
            refuse("approval expiry", &expiry.source, e)
                .with_setting("interval", config.interval.source.label()),
        );
    }
    errors
}

/// [`validation_errors`] as one result: a single error, or all of them rendered together.
pub fn validate(config: &ResolvedConfig) -> Result<(), AppError> {
    AppError::combine(validation_errors(config))
}

impl crate::policy::input::PolicyLimits {
    /// The eight limits the Policy Engine reads, taken from the resolved configuration. Parsing,
    /// bounds and display of the limits are unchanged (feature 001).
    pub fn from_resolved(config: &ResolvedConfig) -> Self {
        Self::from_values(|key| config.limit(key).value)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rust_decimal::Decimal;

    use super::*;
    use crate::config::limits::LimitKey;
    use crate::config::{Allocation, DashboardPort, ProfileName};
    use crate::domain::mode::{Exchange, Mode};
    use crate::error::AppError;

    fn pair() -> Pair {
        "BTC/USDT".parse().unwrap()
    }

    fn account() -> Source {
        Source::AccountConfig {
            path: PathBuf::from("/c/config.toml"),
        }
    }

    fn profile() -> Source {
        Source::Profile {
            name: "fast".parse::<ProfileName>().unwrap(),
            path: PathBuf::from("/c/profiles/fast.toml"),
        }
    }

    fn with_risk(value: &str) -> SettingsLayer {
        let mut s = SettingsLayer::default();
        s.limits
            .insert(LimitKey::RiskPerTrade, value.parse::<Decimal>().unwrap());
        s
    }

    #[test]
    fn no_layers_gives_defaults_with_command_line_positionals() {
        let c = resolve(pair(), Interval::H1, &[]);
        assert_eq!(c.pair.source, Source::CommandLine);
        assert_eq!(c.interval.source, Source::CommandLine);
        assert_eq!(c.mode.value, Mode::Paper);
        assert_eq!(c.mode.source, Source::Default);
        assert_eq!(c.exchange.value, Exchange::Binance);
        assert_eq!(c.allocation.value, Allocation::DEFAULT);
        assert!(c.port.is_none());
        assert!(c.limits.iter().all(|l| l.source == Source::Default));
    }

    #[test]
    fn last_layer_wins_and_stamps_its_source() {
        let layers = [
            Layer::new(account(), with_risk("0.5")),
            Layer::new(profile(), with_risk("0.7")),
            Layer::new(Source::CommandLine, with_risk("0.9")),
        ];
        let c = resolve(pair(), Interval::H1, &layers);
        let risk = c.limit(LimitKey::RiskPerTrade);
        assert_eq!(risk.value, "0.9".parse::<Decimal>().unwrap());
        assert_eq!(risk.source, Source::CommandLine);
    }

    #[test]
    fn lower_layer_survives_where_higher_layer_is_silent() {
        let high = SettingsLayer {
            port: Some(DashboardPort::from_integer(5000).unwrap()),
            ..SettingsLayer::default()
        };
        let layers = [
            Layer::new(account(), with_risk("0.5")),
            Layer::new(Source::CommandLine, high),
        ];
        let c = resolve(pair(), Interval::H1, &layers);
        assert_eq!(
            c.limit(LimitKey::RiskPerTrade).source,
            account(),
            "account layer value kept"
        );
        let port = c.port.as_ref().unwrap();
        assert_eq!(port.value.get(), 5000);
        assert_eq!(port.source, Source::CommandLine);
        assert_eq!(c.limit(LimitKey::SpreadLimit).source, Source::Default);
    }

    #[test]
    fn scalar_settings_follow_the_same_precedence() {
        let with_allocation = |text: &str| SettingsLayer {
            allocation: Some(text.parse().unwrap()),
            ..SettingsLayer::default()
        };
        let low = with_allocation("250");
        let high = with_allocation("300");
        let c = resolve(
            pair(),
            Interval::M15,
            &[Layer::new(account(), low), Layer::new(profile(), high)],
        );
        assert_eq!(c.allocation.value.to_string(), "300");
        assert_eq!(c.allocation.source, profile());
    }

    fn render_all(errors: &[AppError]) -> String {
        errors.iter().map(AppError::render).collect()
    }

    fn raw() -> RawSettings {
        RawSettings::default()
    }

    #[test]
    fn defaults_validate_for_every_interval() {
        for text in ["5m", "15m", "30m", "1h", "4h", "1d"] {
            let c = resolve(pair(), text.parse().unwrap(), &[]);
            assert_eq!(validation_errors(&c), Vec::<AppError>::new(), "{text}");
            assert_eq!(validate(&c), Ok(()), "{text}");
        }
    }

    #[test]
    fn effective_approval_expiry_default_follows_the_interval() {
        let minutes = |text: &str| {
            resolve(pair(), text.parse().unwrap(), &[])
                .limit(LimitKey::ApprovalExpiry)
                .value
        };
        assert_eq!(minutes("5m"), Decimal::from(5));
        assert_eq!(minutes("15m"), Decimal::from(15));
        assert_eq!(minutes("30m"), Decimal::from(30));
        assert_eq!(minutes("1h"), Decimal::from(30));
        assert_eq!(minutes("1d"), Decimal::from(30));
    }

    #[test]
    fn out_of_bounds_limit_names_setting_source_and_allowed_range() {
        let layers = [Layer::new(profile(), with_risk("3"))];
        let c = resolve(pair(), Interval::H1, &layers);
        let errors = validation_errors(&c);
        assert_eq!(errors.len(), 1);
        let text = errors[0].render();
        assert_eq!(errors[0].exit_code(), 2);
        assert!(
            text.contains("risk per trade 3% is outside the allowed range"),
            "{text}"
        );
        assert!(
            text.contains("setting: risk per trade (from profile fast (/c/profiles/fast.toml))"),
            "{text}"
        );
        assert!(text.contains("done: no Instance was started"), "{text}");
        assert!(text.contains("fix: use a value from 0.1% to 2%"), "{text}");
    }

    #[test]
    fn errors_are_collected_not_short_circuited() {
        let mut s = with_risk("3");
        s.limits
            .insert(LimitKey::SpreadLimit, "5".parse::<Decimal>().unwrap());
        s.mode = Some(Mode::Live);
        let c = resolve(pair(), Interval::H1, &[Layer::new(Source::CommandLine, s)]);
        let errors = validation_errors(&c);
        assert_eq!(errors.len(), 3);
        let text = render_all(&errors);
        for label in ["risk per trade", "spread limit", "mode"] {
            assert!(
                text.contains(&format!("setting: {label} (from command line)")),
                "{text}"
            );
        }
        let one = validate(&c).unwrap_err();
        assert_eq!(one.exit_code(), 2);
        assert_eq!(one.render(), text);
    }

    #[test]
    fn every_error_carries_label_source_problem_and_fix() {
        let c = resolve(
            pair(),
            Interval::H1,
            &[Layer::new(account(), with_risk("0"))],
        );
        for e in validation_errors(&c) {
            let d = e.detail();
            assert!(!d.what.is_empty() && !d.fix.is_empty() && !d.done.is_empty());
            assert_eq!(d.settings.len(), 1);
            assert_eq!(d.settings[0].label, "risk per trade");
            assert_eq!(
                d.settings[0].source,
                "account configuration (/c/config.toml)"
            );
        }
    }

    #[test]
    fn approval_expiry_longer_than_interval_names_both_settings_and_sources() {
        let mut s = SettingsLayer::default();
        s.limits.insert(LimitKey::ApprovalExpiry, Decimal::from(20));
        let c = resolve(pair(), Interval::M15, &[Layer::new(profile(), s)]);
        let errors = validation_errors(&c);
        assert_eq!(errors.len(), 1);
        let text = errors[0].render();
        assert!(
            text.contains("approval expiry 20m is longer than interval 15m"),
            "{text}"
        );
        let expiry = text
            .find("setting: approval expiry (from profile fast (/c/profiles/fast.toml))")
            .unwrap_or_else(|| panic!("{text}"));
        let interval = text.find("setting: interval (from command line)").unwrap();
        assert!(expiry < interval);
    }

    #[test]
    fn approval_expiry_equal_to_interval_is_accepted() {
        let mut s = SettingsLayer::default();
        s.limits.insert(LimitKey::ApprovalExpiry, Decimal::from(15));
        let c = resolve(pair(), Interval::M15, &[Layer::new(Source::CommandLine, s)]);
        assert!(validation_errors(&c).is_empty());
    }

    #[test]
    fn five_minute_interval_rejects_the_old_thirty_minute_expiry_only_when_set() {
        let defaulted = resolve(pair(), Interval::M5, &[]);
        assert!(validation_errors(&defaulted).is_empty());
        let mut s = SettingsLayer::default();
        s.limits.insert(LimitKey::ApprovalExpiry, Decimal::from(30));
        let set = resolve(pair(), Interval::M5, &[Layer::new(Source::CommandLine, s)]);
        assert_eq!(validation_errors(&set).len(), 1);
    }

    #[test]
    fn raw_settings_parse_into_a_command_line_layer() {
        let r = RawSettings {
            mode: Some("paper".into()),
            exchange: Some("binance".into()),
            allocation: Some("250.5".into()),
            port: Some("5050".into()),
            limits: vec!["risk_per_trade=0.5%".into(), "entries_per_day=6".into()],
            ..raw()
        };
        let (layer, errors) = r.parse(&Source::CommandLine);
        assert!(errors.is_empty(), "{}", render_all(&errors));
        assert_eq!(layer.allocation.unwrap().to_string(), "250.5");
        assert_eq!(layer.port.unwrap().get(), 5050);
        assert_eq!(layer.limits.len(), 2);
    }

    #[test]
    fn bad_allocations_each_name_the_setting_and_source() {
        for bad in ["0", "-5", "abc", "1.123456789", "1e3", ""] {
            let r = RawSettings {
                allocation: Some(bad.into()),
                ..raw()
            };
            let (layer, errors) = r.parse(&Source::CommandLine);
            assert!(layer.allocation.is_none(), "{bad}");
            assert_eq!(errors.len(), 1, "{bad}");
            let text = errors[0].render();
            assert!(
                text.contains("setting: allocation (from command line)"),
                "{bad}: {text}"
            );
            assert!(
                text.contains("done: no Instance was started"),
                "{bad}: {text}"
            );
        }
        let ok = RawSettings {
            allocation: Some("1.12345678".into()),
            ..raw()
        };
        assert!(ok.parse(&Source::CommandLine).1.is_empty());
    }

    #[test]
    fn bad_ports_each_name_the_setting_and_source() {
        for bad in ["80", "1023", "70000", "65536", "abc", "-1", ""] {
            let r = RawSettings {
                port: Some(bad.into()),
                ..raw()
            };
            let (layer, errors) = r.parse(&Source::CommandLine);
            assert!(layer.port.is_none(), "{bad}");
            assert_eq!(errors.len(), 1, "{bad}");
            let text = errors[0].render();
            assert!(
                text.contains("setting: port (from command line)"),
                "{bad}: {text}"
            );
            assert!(text.contains("1024"), "{bad}: {text}");
        }
        for good in ["1024", "65535"] {
            let r = RawSettings {
                port: Some(good.into()),
                ..raw()
            };
            assert!(r.parse(&Source::CommandLine).1.is_empty(), "{good}");
        }
    }

    #[test]
    fn unknown_mode_and_exchange_are_reported_together() {
        let r = RawSettings {
            mode: Some("turbo".into()),
            exchange: Some("kraken".into()),
            ..raw()
        };
        let errors = r.parse(&Source::CommandLine).1;
        assert_eq!(errors.len(), 2);
        let text = render_all(&errors);
        assert!(text.contains("setting: mode (from command line)"), "{text}");
        assert!(
            text.contains("setting: exchange (from command line)"),
            "{text}"
        );
    }

    #[test]
    fn limit_arguments_report_unknown_keys_malformed_pairs_and_bad_values() {
        let r = RawSettings {
            limits: vec![
                "nonsense=1".into(),
                "risk_per_trade".into(),
                "risk_per_trade=lots".into(),
                "entries_per_day=4".into(),
            ],
            ..raw()
        };
        let (layer, errors) = r.parse(&Source::CommandLine);
        assert_eq!(layer.limits.len(), 1, "only the valid one is kept");
        assert_eq!(errors.len(), 3);
        let text = render_all(&errors);
        assert!(text.contains("\"nonsense\""), "{text}");
        for key in LimitKey::ALL {
            assert!(text.contains(key.key()), "{text}");
        }
        assert!(text.contains("KEY=VALUE"), "{text}");
        assert!(
            text.contains("setting: risk per trade (from command line)"),
            "{text}"
        );
    }

    #[test]
    fn last_repeated_limit_wins() {
        let r = RawSettings {
            limits: vec!["risk_per_trade=0.5".into(), "risk_per_trade=0.7".into()],
            ..raw()
        };
        let (layer, errors) = r.parse(&Source::CommandLine);
        assert!(errors.is_empty());
        assert_eq!(
            layer.limits[&LimitKey::RiskPerTrade],
            "0.7".parse::<Decimal>().unwrap()
        );
    }

    fn home_with(account: Option<&str>, profiles: &[(&str, &str)]) -> (tempfile::TempDir, Paths) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(tmp.path());
        std::fs::create_dir_all(paths.profiles_dir()).unwrap();
        if let Some(text) = account {
            std::fs::write(paths.config_file(), text).unwrap();
        }
        for (name, text) in profiles {
            std::fs::write(paths.profile_file(name), text).unwrap();
        }
        (tmp, paths)
    }

    #[test]
    fn load_layers_returns_account_then_profile_with_their_sources() {
        let (_tmp, paths) = home_with(
            Some("allocation = \"500\""),
            &[("fast", "allocation = \"750\"")],
        );
        let (layers, errors) = load_layers(&paths, Some("fast"));
        assert!(errors.is_empty(), "{}", render_all(&errors));
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].source.label().split(' ').next(), Some("account"));
        assert_eq!(layers[1].source.label().split(' ').next(), Some("profile"));
        let c = resolve(pair(), Interval::H1, &layers);
        assert_eq!(c.allocation.value.to_string(), "750");
    }

    #[test]
    fn load_layers_treats_absent_files_as_normal() {
        let tmp = tempfile::tempdir().unwrap();
        let (layers, errors) = load_layers(&Paths::from_home(tmp.path()), None);
        assert!(layers.is_empty() && errors.is_empty());
    }

    #[test]
    fn missing_profile_lists_the_profiles_that_exist() {
        let (_tmp, paths) = home_with(None, &[("bold", ""), ("careful", "")]);
        let (_, errors) = load_layers(&paths, Some("nope"));
        let text = render_all(&errors);
        assert_eq!(errors.len(), 1);
        assert!(text.contains("\"nope\""), "{text}");
        assert!(text.contains("bold, careful"), "{text}");
        let (_tmp, paths) = home_with(None, &[]);
        let text = render_all(&load_layers(&paths, Some("nope")).1);
        assert!(text.contains("none found"), "{text}");
    }

    #[test]
    fn invalid_profile_name_never_reaches_the_file_system() {
        let (_tmp, paths) = home_with(None, &[]);
        let (layers, errors) = load_layers(&paths, Some("../x"));
        assert!(layers.is_empty());
        assert!(render_all(&errors).contains("setting: profile (from command line)"));
    }

    // ---- the daily spend cap (feature 012, T008) ----

    fn cap_layer(text: &str) -> SettingsLayer {
        SettingsLayer {
            ai: AiLayer {
                daily_spend_cap: Some(text.parse().unwrap()),
                ..AiLayer::default()
            },
            ..SettingsLayer::default()
        }
    }

    fn cap_from_file(text: &str) -> (Option<String>, Vec<AppError>) {
        let (_tmp, paths) = home_with(Some(text), &[]);
        let (layers, errors) = load_layers(&paths, None);
        let c = resolve(pair(), Interval::H1, &layers);
        (
            c.ai.daily_spend_cap.as_ref().map(|c| c.value.to_string()),
            errors.into_iter().chain(validation_errors(&c)).collect(),
        )
    }

    #[test]
    fn no_cap_given_leaves_it_unset() {
        let c = resolve(pair(), Interval::H1, &[]);
        assert_eq!(c.ai.daily_spend_cap, None);
        assert!(validation_errors(&c).is_empty());
    }

    #[test]
    fn the_cap_follows_layer_precedence_and_stamps_its_source() {
        let layers = [
            Layer::new(account(), cap_layer("2")),
            Layer::new(profile(), cap_layer("3.5")),
        ];
        let c = resolve(pair(), Interval::H1, &layers);
        let cap = c.ai.daily_spend_cap.as_ref().unwrap();
        assert_eq!(cap.value.to_string(), "3.5");
        assert_eq!(cap.source, profile());

        let mut with_cli = layers.to_vec();
        with_cli.push(Layer::new(Source::CommandLine, cap_layer("4")));
        let c = resolve(pair(), Interval::H1, &with_cli);
        let cap = c.ai.daily_spend_cap.as_ref().unwrap();
        assert_eq!(cap.value.to_string(), "4");
        assert_eq!(cap.source.label(), "command line");

        // a higher layer silent about the cap leaves the lower one's value and source
        let silent = [
            Layer::new(account(), cap_layer("2")),
            Layer::new(Source::CommandLine, with_risk("0.5")),
        ];
        let c = resolve(pair(), Interval::H1, &silent);
        assert_eq!(c.ai.daily_spend_cap.unwrap().source, account());
    }

    #[test]
    fn the_cap_is_a_row_of_the_settings_view_only_when_set() {
        let c = resolve(pair(), Interval::H1, &[]);
        assert!(
            c.ai.settings()
                .iter()
                .all(|r| r.key != "ai.daily_spend_cap")
        );
        let c = resolve(
            pair(),
            Interval::H1,
            &[Layer::new(profile(), cap_layer("3.60"))],
        );
        let rows = c.ai.settings();
        let row = rows.iter().find(|r| r.key == "ai.daily_spend_cap").unwrap();
        assert_eq!(row.value, "3.6");
        assert_eq!(row.source, profile());
    }

    #[test]
    fn a_cap_in_the_account_file_is_read_as_string_or_integer() {
        for (text, shown) in [("\"3.60\"", "3.60"), ("5", "5"), ("\"0.01\"", "0.01")] {
            let (cap, errors) = cap_from_file(&format!("[ai]\ndaily_spend_cap = {text}\n"));
            assert_eq!(cap.as_deref(), Some(shown));
            assert!(errors.is_empty(), "{}", render_all(&errors));
        }
    }

    #[test]
    fn a_cap_at_the_allocation_is_accepted_and_one_above_is_refused() {
        let mut s = cap_layer("1000");
        let ok = resolve(pair(), Interval::H1, &[Layer::new(account(), s.clone())]);
        assert!(validation_errors(&ok).is_empty());
        s.ai.daily_spend_cap = Some("1000.01".parse().unwrap());
        let c = resolve(pair(), Interval::H1, &[Layer::new(profile(), s)]);
        let text = render_all(&validation_errors(&c));
        assert!(text.contains("ai.daily_spend_cap"), "{text}");
        assert!(text.contains("above the allocation 1000"), "{text}");
        assert!(
            text.contains(
                "setting: ai.daily_spend_cap (from profile fast (/c/profiles/fast.toml))"
            ),
            "{text}"
        );
        assert!(
            text.contains("setting: allocation (from default)"),
            "{text}"
        );
        assert!(text.contains("done: no Instance was started"), "{text}");
        assert!(text.contains("fix: use a positive amount"), "{text}");
    }

    #[test]
    fn the_cap_is_checked_against_the_resolved_allocation_not_the_default() {
        let mut s = cap_layer("200");
        s.allocation = Some("250".parse().unwrap());
        let c = resolve(pair(), Interval::H1, &[Layer::new(account(), s)]);
        assert!(validation_errors(&c).is_empty());
        let mut s = cap_layer("200");
        s.allocation = Some("150".parse().unwrap());
        let c = resolve(pair(), Interval::H1, &[Layer::new(account(), s)]);
        let text = render_all(&validation_errors(&c));
        assert!(text.contains("above the allocation 150"), "{text}");
    }

    #[test]
    fn the_command_line_cap_is_refused_under_its_option_name() {
        let raw = RawSettings {
            ai_daily_cap: Some("5000".into()),
            ..raw()
        };
        let (layer, errors) = raw.parse(&Source::CommandLine);
        assert!(errors.is_empty());
        let c = resolve(
            pair(),
            Interval::H1,
            &[Layer::new(Source::CommandLine, layer)],
        );
        let text = render_all(&validation_errors(&c));
        assert!(
            text.contains("setting: --ai-daily-cap (from command line)"),
            "{text}"
        );
        assert!(text.contains("above the allocation 1000"), "{text}");
    }

    #[test]
    fn zero_negative_over_precise_and_malformed_caps_get_the_three_part_error() {
        let cases = [
            ("0", "not above zero"),
            ("0.00", "not above zero"),
            ("-1", "not above zero"),
            ("1.234", "more than 2 decimal places"),
            ("abc", "not a decimal number"),
            ("", "not a decimal number"),
            ("1e2", "not a decimal number"),
            ("3.", "not a decimal number"),
            (".5", "not a decimal number"),
            ("--1", "not a decimal number"),
        ];
        for (text, why) in cases {
            let raw = RawSettings {
                ai_daily_cap: Some(text.into()),
                ..raw()
            };
            let (layer, errors) = raw.parse(&Source::CommandLine);
            assert_eq!(layer.ai.daily_spend_cap, None, "{text:?}");
            assert_eq!(errors.len(), 1, "{text:?}");
            let e = &errors[0];
            assert_eq!(e.exit_code(), 2);
            let d = e.detail();
            assert!(d.what.contains("--ai-daily-cap"), "{}", e.render());
            assert!(d.what.contains(why), "{text:?}: {}", e.render());
            assert!(d.fix.contains("3.60"), "{}", e.render());
            assert!(d.fix.contains("ai.daily_spend_cap"), "{}", e.render());
            assert_eq!(d.done, NOT_STARTED);
            assert_eq!(d.settings[0].label, "--ai-daily-cap");
            assert_eq!(d.settings[0].source, "command line");
        }
    }

    #[test]
    fn file_caps_that_break_the_rule_name_the_key_and_the_file_source() {
        for text in ["\"0\"", "-1", "\"1.234\"", "\"x\"", "1.5", "true"] {
            let (cap, errors) = cap_from_file(&format!("[ai]\ndaily_spend_cap = {text}\n"));
            assert_eq!(cap, None, "{text}");
            assert_eq!(errors.len(), 1, "{text}: {}", render_all(&errors));
            let rendered = errors[0].render();
            assert!(
                rendered.contains("setting: ai.daily_spend_cap (from account configuration"),
                "{rendered}"
            );
        }
        let (_, errors) = cap_from_file("[ai]\ndaily_spend_cap = \"2000\"\n");
        assert!(render_all(&errors).contains("above the allocation"));
    }

    #[test]
    fn the_thresholds_are_not_settings() {
        for key in ["spend_warning_pct", "spend_halt_pct"] {
            let (cap, errors) = cap_from_file(&format!("[ai]\n{key} = \"2\"\n"));
            assert_eq!(cap, None);
            let text = render_all(&errors);
            assert!(
                text.contains(&format!("unknown setting `ai.{key}`")),
                "{text}"
            );
            assert!(
                text.contains("daily_spend_cap"),
                "accepted keys listed: {text}"
            );
        }
    }
}
