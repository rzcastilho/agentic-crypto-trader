//! Feature 006, config: `slippage` and `event_move` settings (contracts/cli.md, data-model.md §7).
//! Bounds: slippage 0 <= x < 5%, event_move 1% <= x <= 10%. Layering is the 001 one with the
//! environment between the profile and the command line:
//! command line > env > profile > `config.toml` > default.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Stdio;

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

/// A refused start: exit 2, three-part error on stderr, nothing on stdout, nothing created.
fn refused(home: &Home, args: &[&str]) -> String {
    let out = home
        .command()
        .arg("start")
        .args(args)
        .stdin(Stdio::null())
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
    assert!(stderr.contains("\n  fix: "), "{stderr}");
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
fn slippage_out_of_range_is_refused_naming_slippage() {
    let home = Home::new();
    for bad in ["7%", "-1%", "5%", "5", "100%"] {
        let e = refused(&home, &["BTC/USDT", "1h", "--slippage", bad]);
        assert!(e.contains("slippage"), "{bad}: {e}");
        assert!(
            e.contains("setting: slippage (from command line)"),
            "{bad}: {e}"
        );
    }
    let e = refused(&home, &["BTC/USDT", "1h", "--slippage", "7%"]);
    assert!(
        e.contains("error: slippage \"7%\" is out of range (0% to below 5%)"),
        "{e}"
    );
}

#[test]
fn event_move_out_of_range_is_refused_naming_event_move() {
    let home = Home::new();
    for bad in ["0.5%", "0.99%", "11%", "10.01%", "0", "-3%"] {
        let e = refused(&home, &["BTC/USDT", "1h", "--event-move", bad]);
        assert!(e.contains("event_move"), "{bad}: {e}");
        assert!(
            e.contains("setting: event_move (from command line)"),
            "{bad}: {e}"
        );
    }
    let e = refused(&home, &["BTC/USDT", "1h", "--event-move", "0.5%"]);
    assert!(
        e.contains("error: event_move \"0.5%\" is out of range (1% to 10%)"),
        "{e}"
    );
}

#[test]
fn malformed_values_and_floats_are_refused() {
    let home = Home::new();
    for bad in ["abc", "", "1e-1", "0.1%%", " 1", "1,5", "+1%"] {
        let e = refused(&home, &["BTC/USDT", "1h", "--slippage", bad]);
        assert!(e.contains("slippage"), "{bad:?}: {e}");
        let e = refused(&home, &["BTC/USDT", "1h", "--event-move", bad]);
        assert!(e.contains("event_move"), "{bad:?}: {e}");
    }
    write_account(&home, "slippage = 0.1\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("slippage"), "{e}");
    assert!(e.contains("float"), "{e}");
    write_account(&home, "event_move = 0.03\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("event_move") && e.contains("float"), "{e}");
}

#[test]
fn both_bad_values_are_reported_together() {
    let home = Home::new();
    let e = refused(
        &home,
        &["BTC/USDT", "1h", "--slippage", "7%", "--event-move", "11%"],
    );
    assert!(e.contains("setting: slippage (from command line)"), "{e}");
    assert!(e.contains("setting: event_move (from command line)"), "{e}");
}

#[test]
fn bounds_are_inclusive_where_the_contract_says() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h", "--slippage", "0%", "--event-move", "1%"]);
    assert!(row(&s.summary, "slippage").contains("0%"));
    assert!(row(&s.summary, "event_move").contains("1%"));
    drop(s);
    let s = home.start(&[
        "BTC/USDT",
        "15m",
        "--slippage",
        "4.99%",
        "--event-move",
        "10%",
    ]);
    assert!(row(&s.summary, "slippage").contains("4.99%"));
    assert!(row(&s.summary, "event_move").contains("10%"));
}

#[test]
fn defaults_are_labelled_default_in_the_summary_and_in_status() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let slippage = row(&s.summary, "slippage");
    assert!(
        slippage.contains("0.1%") && slippage.ends_with("default"),
        "{slippage}"
    );
    let event_move = row(&s.summary, "event_move");
    assert!(
        event_move.contains("3%") && event_move.ends_with("default"),
        "{event_move}"
    );
    let status = status_json(&home, &s.id);
    for (key, value) in [("slippage", "0.1%"), ("event_move", "3%")] {
        let s = setting(&status, key);
        assert_eq!(s["value"], value);
        assert_eq!(s["source"]["kind"], "default");
    }
}

#[test]
fn command_line_values_are_shown_with_their_source() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h", "--slippage", "0.25%", "--event-move", "5"]);
    let status = status_json(&home, &s.id);
    assert_eq!(setting(&status, "slippage")["value"], "0.25%");
    assert_eq!(
        setting(&status, "slippage")["source"]["kind"],
        "command_line"
    );
    assert_eq!(setting(&status, "event_move")["value"], "5%");
    assert_eq!(
        setting(&status, "event_move")["source"]["kind"],
        "command_line"
    );
    let line = row(&s.summary, "slippage");
    assert!(
        line.contains("0.25%") && line.ends_with("command line"),
        "{line}"
    );
}

#[test]
fn status_text_lists_both_settings_with_source() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h", "--slippage", "0.5%"]);
    let out = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("run status");
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let slippage = row(&text, "slippage");
    assert!(
        slippage.contains("0.5%") && slippage.ends_with("command line"),
        "{slippage}"
    );
    let event_move = row(&text, "event_move");
    assert!(
        event_move.contains("3%") && event_move.ends_with("default"),
        "{event_move}"
    );
}

#[test]
fn environment_sets_both_and_is_labelled() {
    let home = Home::new()
        .with_env("ACTRADER_SLIPPAGE", "0.4%")
        .with_env("ACTRADER_EVENT_MOVE", "6%");
    let s = home.start(&["BTC/USDT", "1h"]);
    let status = status_json(&home, &s.id);
    let slippage = setting(&status, "slippage");
    assert_eq!(slippage["value"], "0.4%");
    assert_eq!(slippage["source"]["kind"], "environment");
    assert_eq!(slippage["source"]["var"], "ACTRADER_SLIPPAGE");
    let event_move = setting(&status, "event_move");
    assert_eq!(event_move["value"], "6%");
    assert_eq!(event_move["source"]["var"], "ACTRADER_EVENT_MOVE");
    assert!(
        row(&s.summary, "slippage").ends_with("environment (ACTRADER_SLIPPAGE)"),
        "{}",
        s.summary
    );
}

#[test]
fn bad_environment_values_are_refused_naming_the_setting() {
    let home = Home::new().with_env("ACTRADER_SLIPPAGE", "7%");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("slippage \"7%\" is out of range"), "{e}");
    assert!(e.contains("ACTRADER_SLIPPAGE"), "{e}");
    let home = Home::new().with_env("ACTRADER_EVENT_MOVE", "abc");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(e.contains("event_move"), "{e}");
    assert!(e.contains("ACTRADER_EVENT_MOVE"), "{e}");
}

#[test]
fn layers_apply_command_line_over_env_over_profile_over_account_over_default() {
    let home = Home::new();
    let account = write_account(&home, "slippage = \"0.2%\"\nevent_move = \"2%\"\n");
    let profile = write_profile(&home, "bold", "slippage = \"0.3%\"\n");

    // Account alone.
    let s = home.start(&["BTC/USDT", "1h"]);
    let status = status_json(&home, &s.id);
    let slippage = setting(&status, "slippage");
    assert_eq!(slippage["value"], "0.2%");
    assert_eq!(slippage["source"]["kind"], "account_config");
    assert_eq!(slippage["source"]["path"], account.to_str().unwrap());
    assert_eq!(setting(&status, "event_move")["value"], "2%");
    drop(s);

    // Profile over account; event_move still from the account.
    let s = home.start(&["BTC/USDT", "15m", "--profile", "bold"]);
    let status = status_json(&home, &s.id);
    let slippage = setting(&status, "slippage");
    assert_eq!(slippage["value"], "0.3%");
    assert_eq!(slippage["source"]["kind"], "profile");
    assert_eq!(slippage["source"]["path"], profile.to_str().unwrap());
    assert_eq!(
        setting(&status, "event_move")["source"]["kind"],
        "account_config"
    );
    drop(s);

    // Environment over profile (same files, a home that also sets the variable).
    let env_home = Home::new().with_env("ACTRADER_SLIPPAGE", "0.4%");
    write_account(&env_home, "slippage = \"0.2%\"\nevent_move = \"2%\"\n");
    write_profile(&env_home, "bold", "slippage = \"0.3%\"\n");
    let s = env_home.start(&["BTC/USDT", "5m", "--profile", "bold"]);
    let status = status_json(&env_home, &s.id);
    assert_eq!(setting(&status, "slippage")["value"], "0.4%");
    assert_eq!(
        setting(&status, "slippage")["source"]["kind"],
        "environment"
    );
    drop(s);

    // Command line over environment.
    let s = env_home.start(&["BTC/USDT", "30m", "--profile", "bold", "--slippage", "0.5%"]);
    let status = status_json(&env_home, &s.id);
    assert_eq!(setting(&status, "slippage")["value"], "0.5%");
    assert_eq!(
        setting(&status, "slippage")["source"]["kind"],
        "command_line"
    );
}

#[test]
fn account_file_out_of_range_names_the_setting_and_the_file() {
    let home = Home::new();
    let path = write_account(&home, "event_move = \"20%\"\n");
    let e = refused(&home, &["BTC/USDT", "1h"]);
    assert!(
        e.contains("event_move \"20%\" is out of range (1% to 10%)"),
        "{e}"
    );
    assert!(e.contains(path.to_str().unwrap()), "{e}");
}

// ---- US1: `status` paper block and `trades` (contracts/cli.md) -------------------------------

use common::execution::TradedSession;
use common::trail::{checkpoint_path, trail_path};

const UNKNOWN: &str = "018bcfe5-6800-7000-8000-000000000999";

/// A stopped Instance whose records directory holds the trail and sidecar of a traded session.
fn traded_home() -> (Home, String, TradedSession) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let session = TradedSession::run();
    let trail = trail_path(&home, &id);
    fs::copy(session.file("trail.jsonl"), &trail).unwrap();
    fs::copy(session.file("checkpoint.json"), checkpoint_path(&home, &id)).unwrap();
    fs::copy(
        session.file("paper_account.json"),
        trail.parent().unwrap().join("paper_account.json"),
    )
    .unwrap();
    (home, id, session)
}

fn run(home: &Home, args: &[&str]) -> std::process::Output {
    home.command().args(args).output().expect("run actrader")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn status_shows_the_paper_account_and_the_position_without_colour() {
    let (home, id, _session) = traded_home();
    let out = run(&home, &["status", &id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(!stdout.contains('\u{1b}'), "{stdout}");
    assert!(
        stdout.contains("Paper account (simulated — internal simulator, no exchange orders)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Position        open — 4.173 BTC @ 100.2 avg entry"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Stop / target   98 / 104   (stop covers 4.173)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Open orders     2 (profit_target, protective_stop)")
            || stdout.contains("Open orders     2 (protective_stop, profit_target)"),
        "{stdout}"
    );
    assert!(stdout.contains("Monitoring      not monitored — Instance stopped; the simulated position remains open as recorded"), "{stdout}");
}

#[test]
fn status_json_carries_one_paper_object_with_decimals_as_strings() {
    let (home, id, _session) = traded_home();
    let out = run(&home, &["status", &id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let document: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    let paper = &document["paper"];
    assert_eq!(paper["venue"], "internal_simulator");
    assert!(paper["cash_free"].is_string() && paper["cash_reserved"].is_string());
    assert_eq!(paper["quote_asset"], "USDT");
    assert_eq!(paper["position"]["status"], "open");
    assert_eq!(paper["position"]["quantity"], "4.173");
    assert_eq!(paper["position"]["stop_price"], "98");
    assert_eq!(paper["position"]["target_price"], "104");
    assert_eq!(paper["open_orders"].as_array().map(Vec::len), Some(2));
    assert!(paper["unprotected_reason"].is_null());
}

#[test]
fn status_of_a_flat_instance_has_no_position() {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let json: Value =
        serde_json::from_slice(&run(&home, &["status", &id, "--json"]).stdout).unwrap();
    assert!(json["paper"]["position"].is_null(), "{json}");
    let human = text(&run(&home, &["status", &id]).stdout);
    assert!(human.contains("Position        none"), "{human}");
}

#[test]
fn trades_lists_positions_orders_fills_and_discarded_actions() {
    let (home, id, _session) = traded_home();
    let out = run(&home, &["trades", &id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "", "a verified trail prints no warning");
    let stdout = text(&out.stdout);
    assert!(!stdout.contains('\u{1b}'), "{stdout}");
    for expected in [
        "Position ",
        " open opened ",
        "Orders",
        "entry",
        "protective_stop",
        "profit_target",
        "fill 4.173 @ 100.20 fee 0.4181346 USDT (maker)",
        "Refused or discarded actions",
        "position_exists",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in\n{stdout}"
        );
    }
}

#[test]
fn trades_json_is_one_document_with_decimals_as_strings() {
    let (home, id, _session) = traded_home();
    let out = run(&home, &["trades", &id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let document: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert_eq!(document["instance"], id.as_str());
    assert_eq!(document["simulated"], true);
    let positions = document["positions"].as_array().unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0]["quantity"], "4.173");
    assert_eq!(positions[0]["status"], "open");
    let orders = positions[0]["orders"].as_array().unwrap();
    assert_eq!(orders.len(), 3);
    let entry = orders.iter().find(|o| o["purpose"] == "entry").unwrap();
    assert_eq!(entry["status"], "filled");
    let fills = entry["fills"].as_array().unwrap();
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0]["liquidity"], "maker");
    assert_eq!(fills[0]["fee_asset"], "USDT");
    assert!(fills[0]["price"].is_string() && fills[0]["fee"].is_string());
    let discarded = document["discarded_actions"].as_array().unwrap();
    assert_eq!(discarded[0]["reason"], "position_exists");
    assert_eq!(discarded[0]["action"], "entry");
}

#[test]
fn trades_with_nothing_traded_says_so() {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = run(&home, &["stop", &id]);
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let out = run(&home, &["trades", &id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "No trades yet.\n");
    let json: Value =
        serde_json::from_slice(&run(&home, &["trades", &id, "--json"]).stdout).unwrap();
    assert_eq!(json["positions"], serde_json::json!([]));
}

#[test]
fn trades_of_an_unknown_instance_is_a_three_part_error_with_exit_1() {
    let home = Home::new();
    for id in [UNKNOWN, "x"] {
        let out = run(&home, &["trades", id]);
        assert_eq!(out.status.code(), Some(1), "{id}");
        assert!(out.stdout.is_empty());
        let stderr = text(&out.stderr);
        assert!(
            stderr.starts_with(&format!("error: no Instance \"{id}\"")),
            "{stderr}"
        );
        assert!(stderr.contains("\n  done: nothing read\n"), "{stderr}");
        assert!(stderr.contains("\n  fix: run actrader list"), "{stderr}");
    }
}

#[test]
fn trades_still_prints_when_the_trail_fails_verification_and_warns_on_stderr() {
    let (home, id, _session) = traded_home();
    let trail = trail_path(&home, &id);
    // Change a stored value without its hash: the chain no longer verifies.
    let original = fs::read_to_string(&trail).unwrap();
    let tampered = original.replacen("4.173", "4.174", 1);
    assert_ne!(tampered, original);
    fs::write(&trail, tampered).unwrap();
    let out = run(&home, &["trades", &id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("Position "),
        "{}",
        text(&out.stdout)
    );
    assert!(
        text(&out.stderr).contains("warning:"),
        "{}",
        text(&out.stderr)
    );
}

// ---- US6: the stop line, result fields in `trades`, and `record show` -------------------------

/// A stopped Instance whose records hold a session that closed on a gapped stop.
fn closed_home() -> (Home, String, TradedSession) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let session = TradedSession::run_closed();
    let trail = trail_path(&home, &id);
    fs::copy(session.file("trail.jsonl"), &trail).unwrap();
    fs::copy(session.file("checkpoint.json"), checkpoint_path(&home, &id)).unwrap();
    fs::copy(
        session.file("paper_account.json"),
        trail.parent().unwrap().join("paper_account.json"),
    )
    .unwrap();
    (home, id, session)
}

#[test]
fn stop_names_the_simulated_position_that_stays_open() {
    use actrader::domain::state::InstanceState;
    let (home, id, _session) = traded_home();
    let records = trail_path(&home, &id).parent().unwrap().to_path_buf();
    let paper = actrader::output::PaperView::read(&records, None, InstanceState::Stopped)
        .expect("the sidecar reads");
    assert_eq!(
        actrader::output::open_position_line(&paper).as_deref(),
        Some(
            "The simulated position (4.173 BTC, stop 98.00) remains open and is no longer \
             monitored.\n"
        )
    );
}

#[test]
fn trades_shows_gross_fees_net_gap_risk_and_the_exit_type_of_a_closed_position() {
    let (home, id, _session) = closed_home();
    let out = run(&home, &["trades", &id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    for expected in [
        "closed (stop)",
        "Gross   -21.6996 USDT",
        "Fees ",
        "Net ",
        "Gap risk 12.519",
        "Decision records: ",
        "Refused or discarded actions",
        "position_exists",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in\n{stdout}"
        );
    }
    let json: Value = serde_json::from_slice(&run(&home, &["trades", &id, "--json"]).stdout)
        .expect("one JSON document");
    let position = &json["positions"][0];
    assert_eq!(position["status"], "closed");
    assert_eq!(position["exit_type"], "stop");
    let dec = |v: &Value| -> rust_decimal::Decimal { v.as_str().unwrap().parse().unwrap() };
    assert_eq!(dec(&position["gross_result"]), "-21.6996".parse().unwrap());
    assert_eq!(dec(&position["gap_risk_quote"]), "12.519".parse().unwrap());
    assert!(
        position["decision_refs"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    );
}

#[test]
fn trades_json_and_the_account_sidecar_agree_on_cash_and_orders() {
    let (home, id, _session) = closed_home();
    let json: Value = serde_json::from_slice(&run(&home, &["trades", &id, "--json"]).stdout)
        .expect("one JSON document");
    let sidecar: Value = serde_json::from_str(
        &fs::read_to_string(
            trail_path(&home, &id)
                .parent()
                .unwrap()
                .join("paper_account.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let position = &json["positions"][0];
    let dec = |v: &Value| -> rust_decimal::Decimal { v.as_str().unwrap().parse().unwrap() };
    // Flat: the cash is what was allocated plus the net result, and nothing rests.
    let allocation = dec(&sidecar["account"]["allocation"]);
    assert_eq!(
        dec(&sidecar["account"]["cash_free"]),
        allocation + dec(&position["net_result"])
    );
    assert!(sidecar["position"]["status"] == "closed" || sidecar["position"].is_null());
    assert_eq!(sidecar["open_orders"].as_array().map(Vec::len), Some(0));
    let open_in_trades = position["orders"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| matches!(o["status"].as_str(), Some("open" | "partially_filled")))
        .count();
    assert_eq!(open_in_trades, 0);
}

#[test]
fn record_show_prints_trigger_allowed_discard_and_the_joined_execution_block() {
    use actrader::audit::envelope::EntryKind;
    use actrader::audit::formats::{decode_envelope, decode_execution};
    use actrader::audit::record::{AllowedOutcomes, Discard, OriginalDecision};
    use actrader::ids::{IdGenerator, SequenceIdGenerator};
    use common::trail::{V2Kind, decision_v3};

    let session = TradedSession::run();
    let bytes = fs::read(session.file("trail.jsonl")).unwrap();
    let execution: Vec<_> = bytes
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .filter_map(|line| decode_envelope(line).ok())
        .filter(|envelope| envelope.kind == EntryKind::Execution)
        .filter_map(|envelope| decode_execution(&envelope).ok())
        .collect();
    let ids = SequenceIdGenerator::new();
    let base = decision_v3(&ids, ids.next_id(), 0, V2Kind::Declined);
    let stored = actrader::audit::record::DecisionRecordV4::new(
        base,
        Some("100".parse().unwrap()),
        AllowedOutcomes::PositionActionsOnly,
        Some(Discard {
            reason: "exceeds_held".to_owned(),
            requested: Some("5".parse().unwrap()),
            held: Some("4.173".parse().unwrap()),
            original_decision: OriginalDecision::PositionAction,
        }),
    );
    let text = actrader::output::record_show_v4_text(&stored, &execution);
    for expected in [
        "Trigger:    scheduled",
        "Allowed:    position actions only",
        "Discarded:  exceeds_held (requested 5, held 4.173)",
        "Execution\n",
        "  order created act-",
        "  discarded at execution (position_exists)",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in\n{text}");
    }
}

/// Plan "Performance Goals": `status` answers in under 1 s (a sidecar read) and `trades` in
/// under 2 s (a fold of the trail), process start included.
#[test]
fn status_and_trades_meet_their_time_goals() {
    let (home, id, _session) = traded_home();
    for (args, limit) in [
        (["status", id.as_str()], std::time::Duration::from_secs(1)),
        (["trades", id.as_str()], std::time::Duration::from_secs(2)),
    ] {
        let started = std::time::Instant::now();
        let out = run(&home, &args);
        let took = started.elapsed();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert!(
            took < limit,
            "`{}` took {took:?}, plan goal < {limit:?}",
            args[0]
        );
    }
}
