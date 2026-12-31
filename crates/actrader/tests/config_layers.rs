//! US4: layered configuration with visible provenance (spec US4 scenarios 1-7, SC-006).
//! Defaults ← `config.toml` ← profile ← command line; every printed value carries its source.

mod common;

use std::fs;
use std::path::PathBuf;

use common::Home;
use serde_json::Value;

fn config_dir(home: &Home) -> PathBuf {
    home.path().join("config")
}

fn write_account(home: &Home, text: &str) -> PathBuf {
    let dir = config_dir(home);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    // An Anthropic start needs every tier priced (012): add prices unless the test sets them.
    let text = if text.contains("ai.price") {
        text.to_owned()
    } else {
        format!("{text}\n{}", common::DEFAULT_PRICES)
    };
    fs::write(&path, text).unwrap();
    path
}

fn write_profile(home: &Home, name: &str, text: &str) -> PathBuf {
    let dir = config_dir(home).join("profiles");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    fs::write(&path, text).unwrap();
    path
}

fn row<'a>(summary: &'a str, label: &str) -> &'a str {
    summary
        .lines()
        .find(|l| l.starts_with(label))
        .unwrap_or_else(|| panic!("no row {label} in:\n{summary}"))
}

/// A refused start: exit code, and the shared expectations of every refusal.
fn refused(home: &Home, args: &[&str]) -> String {
    let out = home
        .command()
        .arg("start")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run actrader");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(2), "args {args:?}\n{stderr}");
    assert!(out.stdout.is_empty(), "stdout {:?}", out.stdout);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(
        stderr.contains("\n  done: no Instance was started\n"),
        "{stderr}"
    );
    assert!(!stderr.contains('\u{1b}'), "{stderr}");
    let instances = home.path().join("state").join("instances");
    if let Ok(entries) = fs::read_dir(&instances) {
        assert_eq!(entries.count(), 0, "files left behind in {instances:?}");
    }
    stderr
}

fn status_json(home: &Home, id: &str) -> Value {
    let out = home
        .command()
        .args(["status", id, "--json"])
        .output()
        .expect("run status");
    assert_eq!(out.status.code(), Some(0));
    serde_json::from_slice(&out.stdout).expect("one JSON document")
}

fn setting<'a>(status: &'a Value, key: &str) -> &'a Value {
    status["instance"]["settings"]
        .as_array()
        .expect("settings array")
        .iter()
        .find(|s| s["key"] == key)
        .unwrap_or_else(|| panic!("no setting {key} in {status}"))
}

#[test]
fn all_defaults_are_labelled_default() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(row(&s.summary, "allocation").ends_with("default"));
    assert!(row(&s.summary, "spread limit").ends_with("default"));
}

#[test]
fn account_file_value_is_labelled_with_its_path() {
    let home = Home::new();
    let path = write_account(&home, "allocation = \"500\"\n");
    let s = home.start(&["BTC/USDT", "1h"]);
    let line = row(&s.summary, "allocation");
    assert!(line.contains("500"), "{line}");
    assert!(
        line.ends_with(&format!("account configuration ({})", path.display())),
        "{line}"
    );
    assert!(row(&s.summary, "spread limit").ends_with("default"));
}

#[test]
fn profile_beats_account_and_command_line_beats_profile() {
    let home = Home::new();
    let account = write_account(&home, "allocation = \"500\"\n");
    let profile = write_profile(
        &home,
        "careful",
        "allocation = \"750\"\n[limits]\nspread_limit = \"0.1%\"\n",
    );

    let s = home.start(&["BTC/USDT", "1h", "--profile", "careful"]);
    let line = row(&s.summary, "allocation");
    assert!(line.contains("750"), "{line}");
    assert!(
        line.ends_with(&format!("profile careful ({})", profile.display())),
        "{line}"
    );
    let spread = row(&s.summary, "spread limit");
    assert!(spread.contains("0.1%"), "{spread}");
    assert!(spread.contains("profile careful"), "{spread}");

    // The same provenance in `status --json` and on the dashboard.
    let status = status_json(&home, &s.id);
    let allocation = setting(&status, "allocation");
    assert_eq!(allocation["value"], "750");
    assert_eq!(allocation["source"]["kind"], "profile");
    assert_eq!(allocation["source"]["profile"], "careful");
    assert_eq!(allocation["source"]["path"], profile.to_str().unwrap());
    let spread = setting(&status, "spread_limit");
    assert_eq!(spread["source"]["kind"], "profile");
    let page = s.get("/");
    let cell = page.field("limit-spread_limit");
    assert!(cell.contains("0.1%"), "{cell}");
    assert!(cell.contains("profile careful"), "{cell}");
    drop(s);

    let s = home.start(&[
        "BTC/USDT",
        "15m",
        "--profile",
        "careful",
        "--allocation",
        "900",
    ]);
    let line = row(&s.summary, "allocation");
    assert!(
        line.contains("900") && line.ends_with("command line"),
        "{line}"
    );
    let status = status_json(&home, &s.id);
    assert_eq!(
        setting(&status, "allocation")["source"]["kind"],
        "command_line"
    );
    // Layers the command line leaves alone still show the profile.
    assert!(row(&s.summary, "spread limit").contains("profile careful"));
    drop(s);

    // Without the profile the account layer shows through again.
    let s = home.start(&["BTC/USDT", "5m"]);
    let line = row(&s.summary, "allocation");
    assert!(line.contains("500"), "{line}");
    assert!(
        line.ends_with(&format!("account configuration ({})", account.display())),
        "{line}"
    );
    let status = status_json(&home, &s.id);
    assert_eq!(
        setting(&status, "allocation")["source"]["kind"],
        "account_config"
    );
    drop(s);

    // And without the account's allocation the default does (the account still prices the tiers).
    fs::write(&account, common::DEFAULT_PRICES).unwrap();
    let s = home.start(&["BTC/USDT", "30m"]);
    let line = row(&s.summary, "allocation");
    assert!(line.contains("1000") && line.ends_with("default"), "{line}");
}

#[test]
fn absent_files_are_not_an_error() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(row(&s.summary, "allocation").ends_with("default"));
}

#[test]
fn missing_profile_names_it_and_lists_found_profiles() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "nope"]);
    assert!(e.contains("nope"), "{e}");
    assert!(e.contains("none found"), "{e}");

    write_profile(&home, "careful", "");
    write_profile(&home, "bold", "");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "nope"]);
    assert!(e.contains("nope"), "{e}");
    assert!(e.contains("bold") && e.contains("careful"), "{e}");
}

#[test]
fn invalid_profile_name_is_refused() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "../etc/passwd"]);
    assert!(e.contains("profile"), "{e}");
}

#[test]
fn unknown_keys_are_refused_naming_key_and_file() {
    let home = Home::new();
    let path = write_account(&home, "colour = \"red\"\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("unknown setting `colour`"), "{e}");
    assert!(e.contains(&path.display().to_string()), "{e}");

    write_account(&home, "[limits]\nrisk_per_tradee = \"1%\"\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("unknown setting `risk_per_tradee`"), "{e}");
    assert!(e.contains(&path.display().to_string()), "{e}");
}

#[test]
fn pair_and_interval_are_not_accepted_in_files() {
    let home = Home::new();
    write_account(&home, "pair = \"ETH/USDT\"\ninterval = \"5m\"\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("unknown setting `pair`"), "{e}");
    assert!(e.contains("unknown setting `interval`"), "{e}");
}

#[test]
fn toml_floats_are_refused_with_the_quoting_hint() {
    let home = Home::new();
    let path = write_account(&home, "allocation = 1.5\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("write decimal values in quotes"), "{e}");
    assert!(
        e.contains("setting: allocation (from account configuration"),
        "{e}"
    );
    assert!(e.contains(&path.display().to_string()), "{e}");

    write_account(&home, "[limits]\nmin_reward_to_risk = 1.5\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("write decimal values in quotes"), "{e}");
    assert!(e.contains("setting: minimum reward-to-risk"), "{e}");
}

#[test]
fn out_of_bounds_file_limit_names_setting_range_and_file() {
    let home = Home::new();
    let path = write_account(&home, "[limits]\nrisk_per_trade = \"5%\"\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(
        e.contains("risk per trade 5% is outside the allowed range"),
        "{e}"
    );
    assert!(e.contains("use a value from 0.1% to 2%"), "{e}");
    assert!(
        e.contains(&format!(
            "setting: risk per trade (from account configuration ({}))",
            path.display()
        )),
        "{e}"
    );
}

#[test]
fn profile_approval_expiry_longer_than_interval_names_both_settings() {
    let home = Home::new();
    let path = write_profile(&home, "slow", "[limits]\napproval_expiry = \"20m\"\n");
    let e = refused(&home, &["BTC/USDT", "15m", "--profile", "slow"]);
    assert!(
        e.contains(&format!(
            "setting: approval expiry (from profile slow ({}))",
            path.display()
        )),
        "{e}"
    );
    assert!(e.contains("setting: interval (from command line)"), "{e}");
}

#[test]
fn invalid_toml_and_unreadable_files_name_the_path() {
    let home = Home::new();
    let path = write_account(&home, "allocation = \n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains(&path.display().to_string()), "{e}");

    // A directory where the file should be cannot be read as a file.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains(&path.display().to_string()), "{e}");
}

#[test]
fn problems_in_several_layers_are_reported_together() {
    let home = Home::new();
    write_account(&home, "colour = \"red\"\n");
    write_profile(&home, "bad", "[limits]\nrisk_per_trade = \"5%\"\n");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "bad"]);
    assert!(e.contains("unknown setting `colour`"), "{e}");
    assert!(e.contains("risk per trade 5%"), "{e}");
}

// ---------------------------------------------------------------------------------------------
// Feature 011: `SettingsInForce₀` is built from resolution, each value with its source.
// ---------------------------------------------------------------------------------------------

mod settings_in_force {
    use std::path::PathBuf;

    use actrader::agents::roles::{AgentRole, ModelTier};
    use actrader::agents::strategy_profiles::StrategyProfile;
    use actrader::config::limits::{INSTANCE_KEYS, LimitKey};
    use actrader::config::resolve::{Layer, resolve};
    use actrader::config::settings::{SettingKey, SettingValue, SettingsInForce};
    use actrader::config::{ProfileName, SettingsLayer, Source, file};
    use actrader::domain::interval::Interval;
    use time::macros::datetime;

    fn profile_source() -> (Source, PathBuf) {
        let path = PathBuf::from("/c/profiles/bold.toml");
        let name = "bold".parse::<ProfileName>().unwrap();
        (
            Source::Profile {
                name,
                path: path.clone(),
            },
            path,
        )
    }

    fn profile_layer(text: &str) -> Layer {
        let (source, path) = profile_source();
        let (settings, errors) = file::parse(text, &source, &path);
        assert!(errors.is_empty(), "{errors:?}");
        Layer::new(source, settings)
    }

    fn start() -> time::OffsetDateTime {
        datetime!(2026-12-30 10:00:00 UTC)
    }

    #[test]
    fn defaults_give_every_setting_the_default_source() {
        let config = resolve("BTC/USDT".parse().unwrap(), Interval::H1, &[]);
        let now = SettingsInForce::from_resolved(&config, start());
        assert_eq!(now.in_force_from, start());
        // all thirteen limits: the ten per-Instance ones and the three account-level ones
        assert_eq!(now.limits.len(), 13);
        assert!(now.limits.values().all(|l| l.source == Source::Default));
        for key in INSTANCE_KEYS {
            assert!(now.limits.contains_key(&key), "{key:?}");
        }
        for key in [
            LimitKey::PairExposure,
            LimitKey::AccountDailyLoss,
            LimitKey::AccountDrawdown,
        ] {
            assert!(now.limits.contains_key(&key), "{key:?}");
        }
        assert_eq!(now.strategy.value, StrategyProfile::TrendFollowing);
        assert_eq!(now.strategy.source, Source::Default);
        assert_eq!(now.tiers.len(), 4);
        for role in AgentRole::ALL {
            assert_eq!(now.tiers[&role].value, role.default_tier());
            assert_eq!(now.tiers[&role].source, Source::Default);
        }
        assert_eq!(now.policy_limits().entries_per_day, 4);
    }

    #[test]
    fn file_profile_and_command_line_values_keep_their_own_sources() {
        let (profile, _) = profile_source();
        let file_layer = profile_layer(
            "strategy_profile = \"breakout\"\n[limits]\nrisk_per_trade = \"1.5%\"\n\
             spread_limit = \"0.5%\"\n[ai.tier]\nmarket_analyst = \"advanced\"\n",
        );
        let mut cli = SettingsLayer::default();
        cli.limits
            .insert(LimitKey::SpreadLimit, "0.3".parse().unwrap());
        let config = resolve(
            "BTC/USDT".parse().unwrap(),
            Interval::H1,
            &[file_layer, Layer::new(Source::CommandLine, cli)],
        );
        let now = SettingsInForce::from_resolved(&config, start());

        assert_eq!(now.strategy.value, StrategyProfile::Breakout);
        assert_eq!(now.strategy.source, profile);
        let risk = SettingKey::Limit(LimitKey::RiskPerTrade);
        assert_eq!(now.value(risk), SettingValue::Limit("1.5".parse().unwrap()));
        assert_eq!(now.source(risk), profile);
        let spread = SettingKey::Limit(LimitKey::SpreadLimit);
        assert_eq!(
            now.value(spread),
            SettingValue::Limit("0.3".parse().unwrap())
        );
        assert_eq!(now.source(spread), Source::CommandLine);
        let tier = SettingKey::Tier(AgentRole::MarketAnalyst);
        assert_eq!(now.value(tier), SettingValue::Tier(ModelTier::Advanced));
        assert_eq!(now.source(tier), profile);
        assert_eq!(
            now.source(SettingKey::Tier(AgentRole::Strategist)),
            Source::Default
        );
    }

    #[test]
    fn an_unknown_strategy_profile_names_the_setting_the_source_and_the_four_names() {
        let (source, path) = profile_source();
        let (_, errors) = file::parse("strategy_profile = \"momentum\"\n", &source, &path);
        assert_eq!(errors.len(), 1);
        let text = errors[0].render();
        assert!(
            text.contains("strategy_profile") && text.contains("profile bold"),
            "{text}"
        );
        for name in [
            "trend_following",
            "mean_reversion",
            "breakout",
            "discretionary",
        ] {
            assert!(text.contains(name), "{text}");
        }
    }
}

#[test]
fn profile_and_command_line_values_are_labelled_and_a_looser_limit_names_its_cost() {
    let home = Home::new();
    let profile = write_profile(
        &home,
        "cautious",
        "strategy_profile = \"breakout\"\n[limits]\nrisk_per_trade = \"0.5%\"\nspread_limit = \"0.1%\"\n",
    );
    let s = home.start(&[
        "BTC/USDT",
        "1h",
        "--allocation",
        "1000",
        "--profile",
        "cautious",
        "--limit",
        "risk_per_trade=0.3",
    ]);
    let risk = row(&s.summary, "risk per trade");
    assert!(risk.ends_with("command line"), "{risk}");
    let spread = row(&s.summary, "spread limit");
    assert!(
        spread.ends_with(&format!("profile cautious ({})", profile.display())),
        "{spread}"
    );
    let strategy = row(&s.summary, "strategy profile");
    assert!(strategy.contains("breakout"), "{strategy}");
    assert!(strategy.contains("profile cautious"), "{strategy}");
    assert!(!s.summary.contains("looser than default"), "{}", s.summary);

    // A limit looser than its default says what that costs, in the quote currency.
    let loose = home.start(&[
        "BTC/USDT",
        "15m",
        "--allocation",
        "1000",
        "--limit",
        "risk_per_trade=1.5",
    ]);
    let line = row(&loose.summary, "risk per trade");
    assert!(line.contains("looser than default \u{2014} "), "{line}");
    assert!(line.contains("15 USDT"), "{line}");
}

#[test]
fn profile_values_out_of_bounds_or_unknown_are_refused_naming_setting_bound_and_profile() {
    let home = Home::new();
    let path = write_profile(&home, "bad", "[limits]\nrisk_per_trade = \"5%\"\n");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "bad"]);
    assert!(e.contains("use a value from 0.1% to 2%"), "{e}");
    assert!(
        e.contains(&format!(
            "setting: risk per trade (from profile bad ({}))",
            path.display()
        )),
        "{e}"
    );
    write_profile(&home, "typo", "strategy_profile = \"momentum\"\n");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "typo"]);
    assert!(
        e.contains("setting: strategy_profile (from profile typo"),
        "{e}"
    );
    write_profile(&home, "colour", "colour = \"red\"\n");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "colour"]);
    assert!(e.contains("unknown setting `colour`"), "{e}");
}

#[test]
fn a_profile_name_is_matched_exactly() {
    let home = Home::new();
    write_profile(&home, "cautious", "allocation = \"500\"\n");
    let e = refused(&home, &["BTC/USDT", "1h", "--profile", "Cautious"]);
    assert!(e.contains("does not exist"), "{e}");
}
