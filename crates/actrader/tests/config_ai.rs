//! The `ai.*` settings (feature 004, data-model.md §11): built-in defaults, layering with visible
//! provenance, refusal of bad values, and never being a risk limit. Hermetic: spawned binary
//! against the fake exchange, no network.

mod common;

use std::fs;
use std::path::PathBuf;

use common::Home;
use serde_json::Value;

const AI_KEYS: [&str; 11] = [
    "ai.provider",
    "ai.model.standard",
    "ai.model.advanced",
    "ai.tier.market_analyst",
    "ai.tier.news_analyst",
    "ai.tier.strategist",
    "ai.tier.risk_manager",
    "ai.price.standard.input_per_mtok",
    "ai.price.standard.output_per_mtok",
    "ai.price.advanced.input_per_mtok",
    "ai.price.advanced.output_per_mtok",
];

fn write_account(home: &Home, text: &str) -> PathBuf {
    let dir = home.path().join("config");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    // An Anthropic start needs every tier priced (012): add prices unless the test sets them.
    let text = if text.contains("ai.price") || text.contains("claude_code") {
        text.to_owned()
    } else {
        format!("{text}\n{}", common::DEFAULT_PRICES)
    };
    fs::write(&path, text).unwrap();
    path
}

fn write_profile(home: &Home, name: &str, text: &str) -> PathBuf {
    let dir = home.path().join("config").join("profiles");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    fs::write(&path, text).unwrap();
    path
}

fn status_json(home: &Home, id: &str) -> Value {
    let out = home
        .command()
        .args(["status", id, "--json"])
        .output()
        .unwrap();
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

fn refused(home: &Home, args: &[&str]) -> String {
    let out = home
        .command()
        .arg("start")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("no Instance was started"), "{stderr}");
    stderr
}

#[test]
fn built_in_defaults_are_listed_with_source_default() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let status = status_json(&home, &s.id);
    // The test home prices both tiers in the account file (an Anthropic start needs it).
    for key in &AI_KEYS[..7] {
        assert_eq!(setting(&status, key)["source"]["kind"], "default", "{key}");
    }
    for key in &AI_KEYS[7..] {
        assert_eq!(
            setting(&status, key)["source"]["kind"],
            "account_config",
            "{key}"
        );
    }
    let value = |key: &str| setting(&status, key)["value"].as_str().unwrap().to_owned();
    assert_eq!(value("ai.provider"), "anthropic");
    assert_eq!(value("ai.model.standard"), "claude-sonnet-5-5");
    assert_eq!(value("ai.model.advanced"), "claude-opus-5-5");
    assert_eq!(value("ai.tier.market_analyst"), "standard");
    assert_eq!(value("ai.tier.news_analyst"), "standard");
    assert_eq!(value("ai.tier.strategist"), "advanced");
    assert_eq!(value("ai.tier.risk_manager"), "advanced");
}

#[test]
fn absent_prices_are_unknown_not_zero() {
    // Only Claude Code starts without prices: an Anthropic start is refused (012, FR-004).
    let fake = common::fake_claude::FakeClaude::new();
    let home = Home::new().with_ai_key(None).with_env(
        "ACTRADER_CLAUDE_CODE_PATH",
        &fake.path().display().to_string(),
    );
    write_account(&home, "[ai]\nprovider = \"claude_code\"\n");
    let s = home.start(&["BTC/USDT", "1h"]);
    let status = status_json(&home, &s.id);
    for key in &AI_KEYS[7..] {
        assert_eq!(setting(&status, key)["value"], "unknown", "{key}");
    }
}

#[test]
fn each_layer_overrides_the_previous_and_shows_its_source() {
    let home = Home::new();
    let account = write_account(
        &home,
        "[ai]\nprovider = \"anthropic\"\n[ai.model]\nstandard = \"account-model\"\nadvanced = \"account-advanced\"\n\
         [ai.tier]\nstrategist = \"standard\"\n[ai.price.standard]\ninput_per_mtok = \"3\"\noutput_per_mtok = \"15.5\"\n\
         [ai.price.advanced]\ninput_per_mtok = \"5\"\noutput_per_mtok = \"25\"\n",
    );
    let profile = write_profile(
        &home,
        "frugal",
        "[ai.model]\nstandard = \"profile-model\"\n[ai.price.standard]\noutput_per_mtok = 16\n",
    );

    let s = home.start(&["BTC/USDT", "1h"]);
    let status = status_json(&home, &s.id);
    let model = setting(&status, "ai.model.standard");
    assert_eq!(model["value"], "account-model");
    assert_eq!(model["source"]["kind"], "account_config");
    assert_eq!(model["source"]["path"], account.to_str().unwrap());
    assert_eq!(setting(&status, "ai.tier.strategist")["value"], "standard");
    assert_eq!(
        setting(&status, "ai.price.standard.output_per_mtok")["value"],
        "15.5"
    );
    // Untouched keys keep the default.
    assert_eq!(
        setting(&status, "ai.tier.risk_manager")["source"]["kind"],
        "default"
    );
    drop(s);

    let s = home.start(&["BTC/USDT", "15m", "--profile", "frugal"]);
    let status = status_json(&home, &s.id);
    let model = setting(&status, "ai.model.standard");
    assert_eq!(model["value"], "profile-model");
    assert_eq!(model["source"]["kind"], "profile");
    assert_eq!(model["source"]["profile"], "frugal");
    assert_eq!(model["source"]["path"], profile.to_str().unwrap());
    // The profile only set what it names; the account layer still supplies the rest.
    assert_eq!(
        setting(&status, "ai.model.advanced")["value"],
        "account-advanced"
    );
    assert_eq!(
        setting(&status, "ai.model.advanced")["source"]["kind"],
        "account_config"
    );
    let price = setting(&status, "ai.price.standard.output_per_mtok");
    assert_eq!(
        (price["value"].as_str(), price["source"]["kind"].as_str()),
        (Some("16"), Some("profile"))
    );
    assert_eq!(
        setting(&status, "ai.price.standard.input_per_mtok")["value"],
        "3"
    );
}

#[test]
fn status_in_human_form_lists_every_ai_key_with_its_source() {
    let home = Home::new();
    write_account(&home, "[ai.model]\nstandard = \"account-model\"\n");
    let s = home.start(&["BTC/USDT", "1h"]);
    let out = home.command().args(["status", &s.id]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    for key in AI_KEYS {
        // The tier rows are labelled `tier <role>` (feature 011, contracts/cli.md).
        let shown = key
            .strip_prefix("ai.tier.")
            .map_or_else(|| key.to_owned(), |role| format!("tier {role}"));
        assert!(text.contains(&shown), "{key} missing from:\n{text}");
    }
    let line = text
        .lines()
        .find(|l| l.contains("ai.model.standard"))
        .unwrap();
    assert!(
        line.contains("account-model") && line.contains("account configuration"),
        "{line}"
    );
    let line = text
        .lines()
        .find(|l| l.contains("ai.model.advanced"))
        .unwrap();
    assert!(
        line.contains("claude-opus-5-5") && line.ends_with("default"),
        "{line}"
    );
}

#[test]
fn bad_values_are_refused_naming_the_setting_and_the_file() {
    let cases = [
        ("[ai]\nprovider = \"openai\"\n", "ai.provider"),
        (
            "[ai.model]\nstandard = \"has space\"\n",
            "ai.model.standard",
        ),
        ("[ai.model]\nmedium = \"x\"\n", "ai.model.medium"),
        (
            "[ai.tier]\nstrategist = \"premium\"\n",
            "ai.tier.strategist",
        ),
        ("[ai.tier]\nreviewer = \"standard\"\n", "ai.tier.reviewer"),
        (
            "[ai.price.standard]\ninput_per_mtok = 3.5\n",
            "ai.price.standard.input_per_mtok",
        ),
        (
            "[ai.price.standard]\ninput_per_mtok = \"-1\"\n",
            "ai.price.standard.input_per_mtok",
        ),
        (
            "[ai.price.standard]\ninput_per_mtok = \"1e3\"\n",
            "ai.price.standard.input_per_mtok",
        ),
        ("[ai]\nmode = \"live\"\n", "ai.mode"),
    ];
    for (text, setting) in cases {
        let home = Home::new();
        let path = write_account(&home, text);
        let stderr = refused(&home, &["BTC/USDT", "1h"]);
        assert!(
            stderr.contains(setting),
            "{setting} not named in:\n{stderr}"
        );
        assert!(
            stderr.contains(&path.display().to_string())
                || stderr.contains("account configuration"),
            "{stderr}"
        );
    }
}

#[test]
fn ai_keys_are_not_risk_limits() {
    let home = Home::new();
    // The command line has no way to set them: `--limit` knows risk limits only.
    for key in [
        "ai.model.standard",
        "ai.provider",
        "ai.price.standard.input_per_mtok",
    ] {
        let stderr = refused(&home, &["BTC/USDT", "1h", "--limit", &format!("{key}=x")]);
        assert!(stderr.contains("is not recognised"), "{stderr}");
    }
    // And a limits table in a file does not accept them either.
    write_account(&home, "[limits]\n\"ai.model.standard\" = \"x\"\n");
    let stderr = refused(&home, &["BTC/USDT", "1h"]);
    assert!(stderr.contains("unknown setting"), "{stderr}");
}

#[test]
fn ai_settings_are_not_among_the_limits_the_program_enforces() {
    use actrader::config::limits::LimitKey;
    for key in LimitKey::ALL {
        assert!(!key.key().starts_with("ai"), "{}", key.key());
    }
}

#[test]
fn claude_code_is_accepted_in_every_layer_that_accepts_anthropic() {
    use actrader::config::Source;
    use actrader::config::ai::{AiConfig, AiLayer, PROVIDER_CLAUDE_CODE, parse_table};

    let path = PathBuf::from("settings.toml");
    let sources = [
        Source::AccountConfig { path: path.clone() },
        Source::Profile {
            name: "frugal".parse().unwrap(),
            path: path.clone(),
        },
    ];
    for source in sources {
        let table: toml::Value = toml::Value::Table(
            toml::from_str::<toml::Table>("provider = \"claude_code\"").unwrap(),
        );
        let mut layer = AiLayer::default();
        let mut errors = Vec::new();
        parse_table(&table, &source, &path, &mut layer, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        let mut ai = AiConfig::default();
        assert_eq!(ai.provider.value, "anthropic", "the default is unchanged");
        ai.apply(&layer, &source);
        assert_eq!(ai.provider.value, PROVIDER_CLAUDE_CODE);
        assert_eq!(ai.provider.source, source);
    }
}

#[test]
fn an_unknown_provider_exits_2_naming_both() {
    let home = Home::new();
    write_account(&home, "[ai]\nprovider = \"openai\"\n");
    let stderr = refused(&home, &["BTC/USDT", "1h"]);
    let fix = stderr
        .lines()
        .find(|l| l.trim_start().starts_with("fix:"))
        .unwrap_or_else(|| panic!("no fix line in:\n{stderr}"));
    assert!(
        fix.contains("\"anthropic\"") && fix.contains("\"claude_code\""),
        "{fix}"
    );
}
