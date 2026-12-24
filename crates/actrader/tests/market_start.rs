//! US1: start only on a real, tradable pair and an offered interval; rules and fees are shown
//! (spec US1-1…6, SC-001, quickstart §5). The real Binance adapter talks to the loopback stub in
//! `common/fake_binance.rs`; no network is involved.
//!
//! "Interval not offered" cannot be provoked through the process: the Binance adapter offers
//! every interval the product supports, and there is deliberately no test hook in the Operator
//! surface (research M8). That case is covered in-process by
//! `instance::tests::rejections_before_the_record_leave_nothing_behind` (FakeExchange offering
//! only 5m) and by the exit-code and text tests in `error.rs`.

mod common;

use std::process::Output;

use common::fake_binance::{
    ERROR_RATE_LIMIT, ERROR_UNAVAILABLE, FakeBinance, INFO_PATH, KLINES_PATH,
};
use common::{Home, free_port};
use serde_json::Value;

fn run(home: &Home, args: &[&str]) -> Output {
    home.command()
        .arg("start")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run actrader")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn list_json(home: &Home) -> Value {
    let out = home
        .command()
        .args(["list", "--json"])
        .output()
        .expect("run list");
    serde_json::from_slice(&out.stdout).expect("list json")
}

fn assert_nothing_was_started(home: &Home) {
    assert_eq!(list_json(home)["instances"], serde_json::json!([]));
    assert!(
        home.command()
            .arg("list")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("No Instances."))
            .unwrap_or(false)
    );
}

fn stub_home() -> (FakeBinance, Home) {
    let stub = FakeBinance::start();
    let home = Home::new().with_rest_url(stub.url.clone());
    (stub, home)
}

#[test]
fn an_unlisted_pair_is_refused_with_close_matches_and_nothing_is_created() {
    let (_stub, home) = stub_home();
    let out = run(&home, &["BTC/USDX", "1h"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("pair BTC/USDX is not listed on the exchange"),
        "{err}"
    );
    assert!(
        err.contains("did you mean one of: BTC/USDC, BTC/USDT"),
        "{err}"
    );
    assert!(err.contains("done: no Instance was started"), "{err}");
    assert_nothing_was_started(&home);
}

#[test]
fn a_pair_with_no_close_match_says_so() {
    let (_stub, home) = stub_home();
    let out = run(&home, &["QQQ/ZZZ", "1h"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("no close matches found; check the pair on the exchange"));
    assert_nothing_was_started(&home);
}

#[test]
fn a_listed_but_not_tradable_pair_is_refused() {
    let (_stub, home) = stub_home();
    let out = run(&home, &["XYZ/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("pair XYZ/USDT is listed but not tradable on spot"),
        "{err}"
    );
    assert!(err.contains("did you mean one of:"), "{err}");
    assert!(
        !err.contains("XYZ/USDT,"),
        "a halted pair is never suggested: {err}"
    );
    assert_nothing_was_started(&home);
}

#[test]
fn an_unreachable_exchange_is_exit_1_and_nothing_is_created() {
    let home = Home::new().with_rest_url(format!("http://127.0.0.1:{}", free_port()));
    let out = run(&home, &["BTC/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("cannot reach the exchange (binance)"), "{err}");
    assert!(err.contains("done: no Instance was started"), "{err}");
    assert_nothing_was_started(&home);
}

#[test]
fn an_exchange_that_keeps_failing_is_reported_as_unreachable() {
    let (stub, home) = stub_home();
    stub.fail(INFO_PATH, 503, ERROR_UNAVAILABLE, None);
    let out = run(&home, &["BTC/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("cannot reach the exchange (binance)"), "{err}");
    assert!(
        !err.contains("503") && !err.contains("-1000"),
        "no exchange codes: {err}"
    );
    assert_nothing_was_started(&home);
}

#[test]
fn a_cleartext_override_to_a_non_loopback_host_is_refused_with_exit_2() {
    let home = Home::new().with_rest_url("http://example.com");
    let out = run(&home, &["BTC/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("ACTRADER_BINANCE_REST_URL"), "{err}");
    assert!(
        err.contains("cleartext http:// is only allowed for loopback hosts"),
        "{err}"
    );
    assert_nothing_was_started(&home);
}

#[test]
fn a_valid_start_prints_market_rules_and_fees_without_any_credential() {
    let (stub, home) = stub_home();
    let mut cmd = home.command();
    cmd.env_remove("BINANCE_API_KEY")
        .env_remove("BINANCE_API_SECRET");
    let s = home.start(&["BTC/USDT", "1h"]);
    let line = |label: &str| {
        s.summary
            .lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("no {label} line in:\n{}", s.summary))
            .to_owned()
    };
    assert_eq!(line("Market:"), "Market:     BTC/USDT on binance");
    assert_eq!(
        line("Rules:"),
        "Rules:      price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5 USDT"
    );
    assert_eq!(
        line("Fees:"),
        "Fees:       maker 0.1% · taker 0.1% (exchange default tier)"
    );
    let listed = list_json(&home);
    assert_eq!(listed["instances"][0]["state"], "Running");
    assert!(
        stub.requests(INFO_PATH) >= 2,
        "pair list, then the pair's rules"
    );
}

#[test]
fn status_shows_the_market_section_and_the_additive_json_key() {
    let (_stub, home) = stub_home();
    let s = home.start(&["ETH/USDT", "15m"]);

    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    let text = String::from_utf8_lossy(&human.stdout).into_owned();
    assert!(text.contains("Market (as of "), "{text}");
    assert!(
        text.contains("  Pair:          ETH/USDT on binance"),
        "{text}"
    );
    assert!(text.contains("  Rules:         price step 0.01 · quantity step 0.0001 · order size 0.0001–9000 · min value 5 · fetched "), "{text}");
    assert!(
        text.contains("  Fees:          maker 0.1% · taker 0.1% (exchange default tier)"),
        "{text}"
    );
    assert!(
        text.contains("  Entries:       will be blocked — "),
        "{text}"
    );

    let json = home
        .command()
        .args(["status", &s.id, "--json"])
        .output()
        .expect("status json");
    let doc: Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(doc["instance"]["pair"], "ETH/USDT");
    let market = &doc["market"];
    assert_eq!(market["schema_version"], 1);
    assert_eq!(market["pair"], "ETH/USDT");
    assert_eq!(market["current"], true);
    assert_eq!(market["rules"]["quantity_increment"], "0.0001");
    assert_eq!(market["rules"]["fees"]["source"], "exchange default tier");
    assert_eq!(market["entries_blocked"], true);
}

#[test]
fn the_snapshot_file_is_private_and_keeps_beating() {
    let (_stub, home) = stub_home();
    let s = home.start(&["BTC/USDT", "1h"]);
    let path = home
        .path()
        .join("state/instances")
        .join(format!("{}.market.json", s.id));
    let first: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let later: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_ne!(
        first["written_at"], later["written_at"],
        "heartbeat rewrites the snapshot"
    );
}

#[test]
fn full_history_is_warmed_up_within_fifteen_seconds() {
    let (stub, home) = stub_home();
    // A live feed: with a dead one the Instance also polls candles, on the same path.
    let home = home.with_stream_url(stub.ws_url.clone());
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(
        s.summary
            .contains("Warm-up:    complete (1h: 200, 4h: 200 closed candles)\n"),
        "{}",
        s.summary
    );
    assert!(s.startup < std::time::Duration::from_secs(15));
    assert_eq!(
        stub.requests(KLINES_PATH),
        2,
        "one page per required series"
    );

    let json = home
        .command()
        .args(["status", &s.id, "--json"])
        .output()
        .expect("status");
    let v: Value = serde_json::from_slice(&json.stdout).expect("status json");
    assert_eq!(v["market"]["warm_up"]["complete"], true);
    assert_eq!(
        v["market"]["indicators"]["1h"]["sma200"]
            .as_str()
            .map(|t| t != "unavailable"),
        Some(true)
    );
    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    assert!(String::from_utf8_lossy(&human.stdout).contains("  Warm-up:       complete\n"));
}

#[test]
fn a_short_history_runs_with_a_countdown() {
    let (stub, home) = stub_home();
    stub.set_history("1h", 40);
    stub.set_history("4h", 10);
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(
        s.summary.contains(
            "Warm-up:    insufficient history — 1h: 160 remaining, 4h: 190 remaining; entries possible in about 760h\n"
        ),
        "{}",
        s.summary
    );
    assert_eq!(list_json(&home)["instances"][0]["state"], "Running");
    let out = home
        .command()
        .args(["status", &s.id, "--json"])
        .output()
        .expect("status");
    let v: Value = serde_json::from_slice(&out.stdout).expect("status json");
    assert_eq!(v["market"]["warm_up"]["complete"], false);
    assert_eq!(v["market"]["warm_up"]["estimate_seconds"], 760 * 3600);
    assert_eq!(v["market"]["indicators"]["1h"]["sma200"], "unavailable");
    assert_eq!(v["market"]["entries_blocked"], true);
}

#[test]
fn a_one_day_instance_loads_a_single_series() {
    let (stub, home) = stub_home();
    let s = home.start(&["BTC/USDT", "1d"]);
    assert!(
        s.summary
            .contains("Warm-up:    complete (1d: 200 closed candles)\n"),
        "{}",
        s.summary
    );
    // One series only, whatever polling asks for afterwards.
    let out = home
        .command()
        .args(["status", &s.id, "--json"])
        .output()
        .expect("status");
    let v: Value = serde_json::from_slice(&out.stdout).expect("status json");
    assert_eq!(
        v["market"]["warm_up"]["series"].as_array().unwrap().len(),
        1
    );
    assert!(stub.requests(KLINES_PATH) >= 1);
}

#[test]
fn history_that_stays_rate_limited_past_the_bound_fails_the_instance() {
    let (stub, home) = stub_home();
    stub.fail(KLINES_PATH, 429, ERROR_RATE_LIMIT, None);
    let out = home
        .command()
        .env("ACTRADER_MARKET_LOAD_TIMEOUT_SECS", "2")
        .args(["start", "BTC/USDT", "1h"])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run actrader");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(
            "market history could not be loaded within 2 seconds (exchange is rate limiting requests)"
        ),
        "{err}"
    );
    let listed = list_json(&home);
    assert_eq!(listed["instances"][0]["state"], "Failed");
}
