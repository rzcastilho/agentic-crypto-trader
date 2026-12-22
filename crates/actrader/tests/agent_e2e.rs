//! 004 end to end (quickstart §3): the spawned binary with both loopback stubs — the exchange and
//! the model provider — closes a candle on time, runs the four agents and leaves one reasoned, verifiable record, with
//! nothing but the trail, its checkpoint, the oplog, the warnings sidecar and the market store
//! changed. No network; no real model.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use common::fake_anthropic::{FakeAnthropic, tool_use};
use common::fake_binance::{BOOK_TICKER_FRAME, FakeBinance, KLINE_CLOSED_FRAME, TICKER_FRAME};
use common::trail::{read_lines, trail_path};
use common::{Home, Started};
use rust_decimal::Decimal;
use serde_json::{Value, json};

const FIVE_MIN_MS: i64 = 300_000;

fn now_ms() -> i64 {
    i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap()
}

/// Sleep until the next 5-minute boundary and return the 5m candle that just closed, as the live
/// feed sends it. The cycle judges lateness against the machine clock with a 10 s grace, so a
/// close the agents act on must be learned right at the boundary.
fn wait_for_the_boundary_and_frame() -> String {
    let next = (now_ms() / FIVE_MIN_MS + 1) * FIVE_MIN_MS;
    let wait = u64::try_from(next - now_ms()).unwrap_or(0) + 300;
    std::thread::sleep(Duration::from_millis(wait));
    KLINE_CLOSED_FRAME
        .replace("1766242800000", &(next - FIVE_MIN_MS).to_string())
        .replace("1766246399999", &(next - 1).to_string())
        .replace("kline_1h", "kline_5m")
        .replace("\"i\":\"1h\"", "\"i\":\"5m\"")
}

fn script_team(ai: &FakeAnthropic) {
    ai.reply(
        "submit_market_analysis",
        200,
        tool_use(
            "submit_market_analysis",
            &json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
                    "volatility_regime":"normal","key_levels":[],"invalidation":"close below 95",
                    "evidence":[],"reasoning":"market reasoning"}),
            900,
            120,
        ),
    );
    ai.reply(
        "submit_news_analysis",
        200,
        tool_use(
            "submit_news_analysis",
            &json!({"view":"no_data","confidence":"low","events":[],"source_reliability":"n/a",
                    "invalidation":"a headline","evidence":[],"reasoning":"news reasoning"}),
            400,
            60,
        ),
    );
    ai.reply(
        "submit_strategy_decision",
        200,
        tool_use(
            "submit_strategy_decision",
            &json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
                    "reasoning":"strategist reasoning","proposal":{
                    "side":"buy","entry_method":"limit","reference_price":"97000","tolerance":"0.005",
                    "stop_price":"95000","target_price":"101000","time_exit_candles":null,
                    "confidence":"medium","rationale":"trend","evidence":[],
                    "requested_quantity":null}}),
            1500,
            200,
        ),
    );
    ai.reply(
        "submit_risk_verdict",
        200,
        tool_use(
            "submit_risk_verdict",
            &json!({"verdict":"approve","quantity":null,"reasons":["fine"],"concerns":[],
                    "invalidation":"a gap","reasoning":"risk reasoning"}),
            1700,
            90,
        ),
    );
}

/// Every file under `dir` with its bytes, keyed by path relative to `dir`.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, into);
            } else if let Ok(bytes) = std::fs::read(&path) {
                into.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files);
    files
}

/// Files an agent cycle may touch: the trail and its checkpoint, the operational log, the
/// warnings sidecar, and the market store.
fn may_change(path: &Path) -> bool {
    let name = path.file_name().unwrap().to_string_lossy();
    let text = path.to_string_lossy();
    matches!(
        name.as_ref(),
        "trail.jsonl" | "oplog.jsonl" | "warnings.json"
    ) || name.ends_with(".checkpoint.json")
        || text.contains("market")
}

fn run(home: &Home, args: &[&str]) -> Output {
    home.command().args(args).output().expect("run actrader")
}

fn wait_for_record(home: &Home, s: &Started) -> usize {
    let trail = trail_path(home, &s.id);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let lines = if trail.exists() {
            read_lines(&trail).len()
        } else {
            0
        };
        if lines > 0 {
            return lines;
        }
        if Instant::now() >= deadline {
            for (p, b) in tree(home.path()) {
                eprintln!(
                    "{}: {}",
                    p.display(),
                    String::from_utf8_lossy(&b)
                        .chars()
                        .take(1500)
                        .collect::<String>()
                );
            }
            panic!("no record was written");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for the next 5-minute boundary (up to five minutes), so it is not part of the default
/// suite: `mise run test-e2e`.
#[test]
#[ignore = "waits up to five minutes of wall-clock time for an on-time close"]
fn a_close_runs_the_team_and_leaves_one_verifiable_record_and_nothing_else_changed() {
    let exchange = FakeBinance::start();
    // Every required series (5m, 15m, 4h) is served ending at the machine's own time, so none
    // reads stale at the close and the data gate lets the agents run.
    exchange.set_clock_skew(0);
    let ai = FakeAnthropic::start();
    script_team(&ai);
    let home = Home::new()
        .with_rest_url(exchange.url.clone())
        .with_stream_url(exchange.ws_url.clone())
        .with_ai_url(ai.url.clone());
    // Prices make the cost a number instead of "unknown" (SC-007).
    std::fs::create_dir_all(home.path().join("config")).unwrap();
    std::fs::write(
        home.path().join("config").join("config.toml"),
        "[ai.price.standard]\ninput_per_mtok = \"3\"\noutput_per_mtok = \"15\"\n\
         [ai.price.advanced]\ninput_per_mtok = \"5\"\noutput_per_mtok = \"25\"\n",
    )
    .unwrap();
    let mut s = home.start(&["BTC/USDT", "5m"]);
    assert!(exchange.wait_until(Duration::from_secs(5), |b| b.open_connections() == 1));

    let frame = wait_for_the_boundary_and_frame();
    // Fresh quotes right before the close, or the data would read stale and gate the agents.
    exchange.send_frame(BOOK_TICKER_FRAME);
    exchange.send_frame(TICKER_FRAME);
    std::thread::sleep(Duration::from_millis(150));
    let before = tree(home.path());
    exchange.send_frame(&frame);
    assert_eq!(wait_for_record(&home, &s), 1, "one record per close");

    // Let the cycle's last writes land, then compare before stopping: stopping legitimately
    // rewrites the Instance record and releases the lock.
    std::thread::sleep(Duration::from_millis(500));
    let after = tree(home.path());
    let stop = run(&home, &["stop", &s.id]);
    assert_eq!(stop.status.code(), Some(0));
    let _ = s.guard.child().wait();

    // The human view.
    let shown = run(&home, &["record", "show", &s.id]);
    assert_eq!(
        shown.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(text.contains("Decision record"), "{text}");
    assert!(!text.contains("market_data_stale"), "{text}");

    // The machine view.
    let shown = run(&home, &["record", "show", &s.id, "--json"]);
    assert_eq!(shown.status.code(), Some(0));
    let document: Value = serde_json::from_slice(&shown.stdout).expect("one JSON document");
    let record = &document["record"];
    assert_eq!(record["agents_ran"], true, "{record}");
    assert_eq!(record["outcome"], "entry_proposed", "{record}");
    assert_eq!(record["invocations"], 4, "{record}");

    // SC-001: the four agents each reported once. The analysts run side by side, so their order
    // is not fixed; the Strategist follows both and the Risk Manager follows the Strategist.
    let mut roles: Vec<&str> = record["reports"]
        .as_array()
        .expect("reports")
        .iter()
        .map(|r| r["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles.len(), 4, "{record}");
    assert_eq!(
        roles.split_off(2),
        ["strategist", "risk_manager"],
        "{record}"
    );
    roles.sort_unstable();
    assert_eq!(roles, ["market_analyst", "news_analyst"], "{record}");

    // Four requests reached the provider stub, one per agent.
    let mut tools: Vec<String> = ai.requests().into_iter().map(|r| r.tool).collect();
    assert_eq!(tools.len(), 4, "{tools:?}");
    tools.sort();
    assert_eq!(
        tools,
        [
            "submit_market_analysis",
            "submit_news_analysis",
            "submit_risk_verdict",
            "submit_strategy_decision"
        ]
    );

    // SC-007: the usage entries add up to the record's cost, and to what the stub reported.
    let usage = record["usage"].as_array().expect("usage");
    assert_eq!(usage.len(), 4, "{record}");
    let input: u64 = usage
        .iter()
        .map(|u| u["input_units"].as_u64().unwrap())
        .sum();
    let output: u64 = usage
        .iter()
        .map(|u| u["output_units"].as_u64().unwrap())
        .sum();
    assert_eq!(
        (input, output),
        (900 + 400 + 1500 + 1700, 120 + 60 + 200 + 90)
    );
    let total: Decimal = usage
        .iter()
        .map(|u| u["cost"].as_str().unwrap().parse::<Decimal>().unwrap())
        .sum();
    let cost: Decimal = record["ai_cost"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap_or_else(|_| panic!("a known cost: {record}"));
    assert_eq!(total, cost, "{record}");
    // 2 analysts at 3/15, strategist and risk manager at 5/25, per million units.
    let expected = Decimal::from(
        900 * 3 + 120 * 15 + 400 * 3 + 60 * 15 + 1500 * 5 + 200 * 25 + 1700 * 5 + 90 * 25,
    ) / Decimal::from(1_000_000);
    assert_eq!(cost, expected, "{record}");

    // The trail still verifies.
    let verify = run(&home, &["verify", &s.id]);
    assert_eq!(
        verify.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    // Nothing but the trail, its checkpoint, the oplog, the warnings sidecar and the market
    // store changed, and nothing new was created outside them.
    for (path, bytes) in &after {
        if before.get(path) != Some(bytes) {
            assert!(
                may_change(path),
                "{} changed during the cycle",
                path.display()
            );
        }
    }
    for path in before.keys() {
        assert!(after.contains_key(path), "{} disappeared", path.display());
    }
}
