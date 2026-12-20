//! US2: invalid input is refused before anything is created (spec US2 scenarios 1-6, SC-003,
//! FR-010). Every case checks the exit code, an error on stderr naming the setting, an empty
//! stdout, no escape codes, and that no Instance record exists afterwards.

mod common;

use std::net::TcpListener;
use std::process::Output;

use common::Home;

struct Refused {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(home: &Home, args: &[&str]) -> Refused {
    let out: Output = home
        .command()
        .arg("start")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run actrader");
    Refused {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// The shared expectations of every refusal; returns stderr for further checks.
fn refused(home: &Home, args: &[&str], code: i32) -> String {
    let r = run(home, args);
    assert_eq!(r.code, Some(code), "args {args:?}\nstderr: {}", r.stderr);
    assert!(r.stdout.is_empty(), "args {args:?}: stdout {:?}", r.stdout);
    assert!(
        r.stderr.starts_with("error: "),
        "args {args:?}: {}",
        r.stderr
    );
    assert!(
        r.stderr.contains("\n  done: "),
        "args {args:?}: {}",
        r.stderr
    );
    assert!(
        r.stderr.contains("\n  fix: "),
        "args {args:?}: {}",
        r.stderr
    );
    assert!(!r.stderr.contains('\u{1b}'), "escape code in {}", r.stderr);
    assert_no_instance(home);
    r.stderr
}

fn assert_no_instance(home: &Home) {
    let dir = home.path().join("state").join("instances");
    match std::fs::read_dir(&dir) {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{dir:?}: {e}"),
        Ok(entries) => {
            let names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
            assert!(names.is_empty(), "files left behind: {names:?}");
        }
    }
}

#[test]
fn unsupported_interval_lists_the_supported_ones() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "2m"], 2);
    assert!(e.contains("interval \"2m\" is not supported"), "{e}");
    assert!(e.contains("setting: interval (from command line)"), "{e}");
    assert!(e.contains("5m, 15m, 30m, 1h, 4h, 1d"), "{e}");
    assert!(e.contains("done: no Instance was started"), "{e}");
}

#[test]
fn pinned_port_held_by_another_listener_exits_1_naming_the_port() {
    let home = Home::new();
    let holder = TcpListener::bind(("127.0.0.1", 0)).expect("hold a port");
    let port = holder.local_addr().unwrap().port();
    let p = port.to_string();
    if port < 1024 {
        return; // cannot happen for an ephemeral bind; the contract range starts at 1024
    }
    let e = refused(&home, &["BTC/USDT", "1h", "--port", &p], 1);
    assert!(e.contains(&p), "{e}");
    assert!(e.contains("done: no Instance was started"), "{e}");
    drop(holder);
}

#[test]
fn malformed_pairs_are_refused() {
    let home = Home::new();
    for pair in [
        "BTCUSDT",
        "btc/usdt",
        "BTC/",
        "/USDT",
        "BTC/USDT/EUR",
        "BTC USDT",
        "B/U",
        "",
    ] {
        let e = refused(&home, &[pair, "1h"], 2);
        assert!(
            e.contains("setting: pair (from command line)"),
            "{pair:?}: {e}"
        );
        assert!(e.contains("BASE/QUOTE"), "{pair:?}: {e}");
    }
}

#[test]
fn backtest_and_live_modes_are_refused_as_unavailable() {
    let home = Home::new();
    for mode in ["backtest", "live"] {
        let e = refused(&home, &["BTC/USDT", "1h", "--mode", mode], 2);
        assert!(e.contains("only paper mode"), "{mode}: {e}");
        assert!(
            e.contains("setting: mode (from command line)"),
            "{mode}: {e}"
        );
    }
    let e = refused(&home, &["BTC/USDT", "1h", "--mode", "turbo"], 2);
    assert!(e.contains("setting: mode (from command line)"), "{e}");
}

#[test]
fn unknown_exchange_is_refused() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "1h", "--exchange", "kraken"], 2);
    assert!(e.contains("setting: exchange (from command line)"), "{e}");
    assert!(e.contains("binance"), "{e}");
}

#[test]
fn invalid_allocations_are_refused() {
    let home = Home::new();
    for bad in ["0", "-5", "abc", "1.123456789"] {
        let e = refused(
            &home,
            &["BTC/USDT", "1h", &format!("--allocation={bad}")],
            2,
        );
        assert!(
            e.contains("setting: allocation (from command line)"),
            "{bad}: {e}"
        );
    }
}

#[test]
fn negative_values_in_separate_argument_form_name_the_setting() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "1h", "--allocation", "-5"], 2);
    assert!(e.contains("setting: allocation (from command line)"), "{e}");
    let e = refused(&home, &["BTC/USDT", "1h", "--port", "-1"], 2);
    assert!(e.contains("setting: port (from command line)"), "{e}");
}

#[test]
fn ports_outside_the_allowed_range_are_refused() {
    let home = Home::new();
    for bad in ["80", "70000", "abc"] {
        let e = refused(&home, &["BTC/USDT", "1h", "--port", bad], 2);
        assert!(
            e.contains("setting: port (from command line)"),
            "{bad}: {e}"
        );
        assert!(e.contains("1024"), "{bad}: {e}");
    }
}

#[test]
fn out_of_bounds_limit_names_the_setting_and_the_allowed_range() {
    let home = Home::new();
    let e = refused(
        &home,
        &["BTC/USDT", "1h", "--limit", "risk_per_trade=3%"],
        2,
    );
    assert!(
        e.contains("setting: risk per trade (from command line)"),
        "{e}"
    );
    assert!(e.contains("0.1% to 2%"), "{e}");
}

#[test]
fn unknown_limit_key_names_the_key_and_lists_the_valid_ones() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT", "1h", "--limit", "leverage=10"], 2);
    assert!(e.contains("leverage"), "{e}");
    for key in [
        "risk_per_trade",
        "position_value_cap",
        "min_reward_to_risk",
        "liquidity_fraction",
        "pair_exposure",
        "placement_window",
        "entries_per_day",
        "instance_daily_loss",
        "instance_drawdown",
        "account_daily_loss",
        "account_drawdown",
        "spread_limit",
        "approval_expiry",
    ] {
        assert!(e.contains(key), "{key} missing from {e}");
    }
    refused(&home, &["BTC/USDT", "1h", "--limit", "risk_per_trade"], 2);
}

#[test]
fn approval_expiry_longer_than_the_interval_names_both_settings() {
    let home = Home::new();
    let e = refused(
        &home,
        &["BTC/USDT", "15m", "--limit", "approval_expiry=20m"],
        2,
    );
    assert!(
        e.contains("setting: approval expiry (from command line)"),
        "{e}"
    );
    assert!(e.contains("setting: interval (from command line)"), "{e}");
}

#[test]
fn several_errors_at_once_are_all_reported() {
    let home = Home::new();
    let e = refused(
        &home,
        &[
            "BTCUSDT",
            "2m",
            "--mode",
            "live",
            "--allocation",
            "0",
            "--port",
            "80",
            "--limit",
            "risk_per_trade=3%",
        ],
        2,
    );
    for setting in [
        "pair",
        "interval",
        "mode",
        "allocation",
        "port",
        "risk per trade",
    ] {
        assert!(
            e.contains(&format!("setting: {setting} (from command line)")),
            "{setting}: {e}"
        );
    }
    assert!(e.matches("error: ").count() >= 6, "{e}");
}

#[test]
fn a_credential_option_is_a_usage_error_that_does_not_echo_the_value() {
    let home = Home::new();
    for args in [
        &["BTC/USDT", "1h", "--api-key", "sk-secret-123"][..],
        &["BTC/USDT", "1h", "--api-key=sk-secret-123"][..],
        &["BTC/USDT", "1h", "--secret", "sk-secret-123"][..],
    ] {
        let e = refused(&home, args, 2);
        assert!(!e.contains("sk-secret-123"), "{e}");
        assert!(e.contains("--api-key") || e.contains("--secret"), "{e}");
    }
}

#[test]
fn missing_positionals_are_a_usage_error() {
    let home = Home::new();
    let e = refused(&home, &["BTC/USDT"], 2);
    assert!(e.contains("INTERVAL") || e.contains("interval"), "{e}");
}

#[test]
fn a_valid_start_after_refusals_still_works() {
    let home = Home::new();
    refused(&home, &["BTC/USDT", "2m"], 2);
    let s = home.start(&["BTC/USDT", "1h"]);
    assert_eq!(s.get("/").status, 200);
}
