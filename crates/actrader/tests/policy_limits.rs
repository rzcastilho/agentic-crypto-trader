//! Feature 005: `PolicyLimits` reads the eight configurable limits from the resolved configuration
//! and renders the "limits in force" map copied into every evaluation (data-model.md §4).

use actrader::config::limits::LimitKey;
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::domain::interval::Interval;
use actrader::policy::input::PolicyLimits;
use rust_decimal::Decimal;

fn config() -> ResolvedConfig {
    ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1)
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn set(config: &mut ResolvedConfig, key: LimitKey, value: &str) {
    config.limits[key as usize] = Sourced::new(dec(value), Source::CommandLine);
}

#[test]
fn from_resolved_yields_the_eight_defaults() {
    let limits = PolicyLimits::from_resolved(&config());
    assert_eq!(limits.risk_per_trade, dec("1"));
    assert_eq!(limits.position_value_cap, dec("100"));
    assert_eq!(limits.min_reward_to_risk, dec("1.5"));
    assert_eq!(limits.liquidity_fraction, dec("1"));
    assert_eq!(limits.entries_per_day, 4);
    assert_eq!(limits.instance_daily_loss, dec("3"));
    assert_eq!(limits.instance_drawdown, dec("8"));
    assert_eq!(limits.spread_limit, dec("0.2"));
}

#[test]
fn non_default_values_flow_through_with_percent_as_the_percent_number() {
    let mut config = config();
    set(&mut config, LimitKey::RiskPerTrade, "0.5");
    set(&mut config, LimitKey::PositionValueCap, "50");
    set(&mut config, LimitKey::MinRewardToRisk, "2");
    set(&mut config, LimitKey::LiquidityFraction, "0.5");
    set(&mut config, LimitKey::EntriesPerDay, "2");
    set(&mut config, LimitKey::InstanceDailyLoss, "2.5");
    set(&mut config, LimitKey::InstanceDrawdown, "6");
    set(&mut config, LimitKey::SpreadLimit, "0.1");
    let limits = PolicyLimits::from_resolved(&config);
    assert_eq!(limits.risk_per_trade, dec("0.5"));
    assert_eq!(limits.position_value_cap, dec("50"));
    assert_eq!(limits.min_reward_to_risk, dec("2"));
    assert_eq!(limits.liquidity_fraction, dec("0.5"));
    assert_eq!(limits.entries_per_day, 2);
    assert_eq!(limits.instance_daily_loss, dec("2.5"));
    assert_eq!(limits.instance_drawdown, dec("6"));
    assert_eq!(limits.spread_limit, dec("0.1"));
}

#[test]
fn limits_not_read_by_the_engine_do_not_change_the_result() {
    let mut config = config();
    set(&mut config, LimitKey::AccountDailyLoss, "5");
    assert_eq!(
        PolicyLimits::from_resolved(&config),
        PolicyLimits::from_resolved(&self::config())
    );
}

#[test]
fn limits_map_renders_every_key_once_as_strings() {
    let map = PolicyLimits::from_resolved(&config()).limits_map();
    let expected = [
        ("entries_per_day", "4"),
        ("instance_daily_loss", "3"),
        ("instance_drawdown", "8"),
        ("liquidity_fraction", "1"),
        ("min_reward_to_risk", "1.5"),
        ("position_value_cap", "100"),
        ("risk_per_trade", "1"),
        ("spread_limit", "0.2"),
    ];
    assert_eq!(map.len(), 8);
    for (key, value) in expected {
        assert_eq!(map.get(key).map(String::as_str), Some(value), "{key}");
    }
}

#[test]
fn limits_map_keys_are_the_configuration_names() {
    let map = PolicyLimits::from_resolved(&config()).limits_map();
    for key in map.keys() {
        assert!(
            LimitKey::from_key(key).is_some(),
            "{key} is not a limit name"
        );
    }
}

#[test]
fn limits_map_is_in_a_stable_order_and_byte_identical_across_calls() {
    let limits = PolicyLimits::from_resolved(&config());
    let first = serde_json::to_string(&limits.limits_map()).unwrap();
    let second = serde_json::to_string(&limits.limits_map()).unwrap();
    assert_eq!(first, second);
    let keys: Vec<String> = limits.limits_map().into_keys().collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
}

#[test]
fn limits_map_follows_non_default_values() {
    let mut config = config();
    set(&mut config, LimitKey::InstanceDrawdown, "6.50");
    let map = PolicyLimits::from_resolved(&config).limits_map();
    assert_eq!(map["instance_drawdown"], "6.5");
}

#[test]
fn limits_serialize_as_strings_and_round_trip() {
    let limits = PolicyLimits::from_resolved(&config());
    let json = serde_json::to_string(&limits).unwrap();
    assert!(json.contains("\"risk_per_trade\":\"1\""), "{json}");
    let back: PolicyLimits = serde_json::from_str(&json).unwrap();
    assert_eq!(back, limits);
}
