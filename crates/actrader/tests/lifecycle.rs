//! Process-level tests for list, status, and stop (US3, SC-004, SC-005, FR-015). Every test uses
//! its own temporary `ACTRADER_HOME` and loopback only.

mod common;

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, Instant};

use common::dashboard::SseReader;
use common::{Home, Started, can_connect};
use serde_json::Value;

const UNKNOWN_ID: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
const CRASH: &str = "process exited without a clean stop";

fn run(home: &Home, args: &[&str]) -> Output {
    home.command().args(args).output().expect("run actrader")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("utf-8 stdout")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("utf-8 stderr")
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).expect("stdout is one JSON document")
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("exit code")
}

fn instances_dir(home: &Home) -> PathBuf {
    home.path().join("state").join("instances")
}

fn record_path(home: &Home, id: &str) -> PathBuf {
    instances_dir(home).join(format!("{id}.json"))
}

fn record(home: &Home, id: &str) -> Value {
    serde_json::from_slice(&std::fs::read(record_path(home, id)).expect("record file"))
        .expect("record json")
}

fn transitions(record: &Value) -> Vec<String> {
    record["transitions"]
        .as_array()
        .expect("transitions")
        .iter()
        .map(|t| t["to"].as_str().expect("to").to_owned())
        .collect()
}

fn wait_for_exit(s: &mut Started) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = s.guard.child().try_wait().expect("try_wait") {
            return status;
        }
        assert!(Instant::now() < deadline, "process did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn kill_9(s: &mut Started) {
    s.guard.kill();
}

#[test]
fn list_with_no_instances_says_so() {
    let home = Home::new();
    let out = run(&home, &["list"]);
    assert_eq!(code(&out), 0);
    assert_eq!(stdout(&out), "No Instances.\n");
    let out = run(&home, &["list", "--json"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["instances"], serde_json::json!([]));
    assert_eq!(v["errors"], serde_json::json!([]));
}

#[test]
fn list_shows_a_running_instance_with_its_address_newest_first() {
    let home = Home::new();
    let a = home.start(&["BTC/USDT", "1h"]);
    std::thread::sleep(Duration::from_millis(20));
    let b = home.start(&["ETH/USDT", "15m"]);

    let out = run(&home, &["list"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(!text.contains('\u{1b}'));
    let lines: Vec<_> = text.lines().collect();
    let header: Vec<_> = lines[0].split_whitespace().collect();
    assert_eq!(
        header,
        ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"]
    );
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[1].starts_with(&b.id), "newest first: {text}");
    assert!(lines[2].starts_with(&a.id), "{text}");
    let first: Vec<_> = lines[1].split_whitespace().collect();
    assert_eq!(
        first,
        [
            b.id.as_str(),
            "ETH/USDT",
            "15m",
            "paper",
            "Running",
            b.url.as_str()
        ]
    );

    let out = run(&home, &["list", "--json"]);
    let v = json(&out);
    let items = v["instances"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], b.id.as_str());
    assert_eq!(items[0]["pair"], "ETH/USDT");
    assert_eq!(items[0]["interval"], "15m");
    assert_eq!(items[0]["mode"], "paper");
    assert_eq!(items[0]["state"], "Running");
    assert_eq!(items[0]["dashboard_address"], b.url.as_str());
    // The six of 001, and `superseded_by`, `offline_since`, `derived_failed` (feature 014).
    assert_eq!(items[0].as_object().unwrap().len(), 9);
    assert_eq!(v["errors"], serde_json::json!([]));
    assert_eq!(stderr(&out), "");
}

#[test]
fn status_reports_state_times_and_settings_with_sources() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h", "--allocation", "250.5"]);

    let out = run(&home, &["status", &s.id]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(!text.contains('\u{1b}'));
    assert!(text.contains(&s.id), "{text}");
    assert!(text.contains("Running (startup complete)"), "{text}");
    assert!(text.contains(&s.url), "{text}");
    assert!(
        text.lines().any(|l| l.starts_with("allocation")
            && l.contains("250.5 USDT")
            && l.ends_with("command line")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("risk per trade") && l.ends_with("default")),
        "{text}"
    );

    let out = run(&home, &["status", &s.id, "--json"]);
    let v = json(&out);
    let i = &v["instance"];
    assert_eq!(i["id"], s.id.as_str());
    assert_eq!(i["exchange"], "binance");
    assert_eq!(i["allocation"], "250.5");
    assert_eq!(i["state"], "Running");
    assert_eq!(i["state_reason"], "startup complete");
    assert!(i["state_changed_at"].as_str().unwrap().ends_with('Z'));
    assert!(i["started_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(i["stopped_at"], Value::Null);
    assert_eq!(i["dashboard_address"], s.url.as_str());
    let settings = i["settings"].as_array().unwrap();
    assert_eq!(settings.len(), 33);
    let alloc = settings.iter().find(|s| s["key"] == "allocation").unwrap();
    assert_eq!(alloc["source"]["kind"], "command_line");
    // `market` (feature 002), `audit` (feature 003), `ai_credential` and `agent_warnings`
    // (feature 004), `active_halts` (feature 005), `paper` (feature 006) and `ai_availability`
    // (feature 008), `autonomy_threshold` (feature 009), and `kill` and `halts` (feature 010) are
    // the additive top-level keys, `ai_spend` (feature 012), `alerts`, `notifications` and `health` (feature 013);
    // `instance` is unchanged.
    // Feature 014 adds `liveness`, `offline`, `offline_periods`, `recovery` and `superseded_by`.
    assert_eq!(v.as_object().unwrap().len(), 20);
    assert_eq!(v["kill"], Value::Null);
    assert_eq!(v["halts"], serde_json::json!([]));
    assert_eq!(v["autonomy_threshold"]["value"], "unlimited");
    assert_eq!(v["ai_availability"], Value::Null);
    assert_eq!(v["paper"]["venue"], "internal_simulator");
    assert_eq!(v["active_halts"], serde_json::json!([]));
    assert_eq!(v["agent_warnings"]["ignored_control_attempts"]["count"], 0);
    assert_eq!(v["ai_credential"]["found"], true);
    assert!(v["audit"]["entries"].is_u64());
    assert_eq!(v["market"]["pair"], "BTC/USDT");
}

#[test]
fn stop_ends_the_instance_frees_the_port_and_is_idempotent() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);

    let out = run(&home, &["stop", &s.id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "Instance {} is Stopped (stopped by operator). No open positions or orders remain.\n",
            s.id
        )
    );

    let r = record(&home, &s.id);
    assert_eq!(r["state"], "Stopped");
    assert_eq!(r["state_reason"], "stopped by operator");
    assert_eq!(
        transitions(&r),
        ["Starting", "Running", "Stopping", "Stopped"]
    );
    assert!(r["stopped_at"].is_string());
    assert_eq!(r["dashboard_address"], Value::Null);

    assert!(!can_connect(s.address), "port refuses connections");
    TcpListener::bind(s.address).expect("port rebindable immediately");
    assert!(
        wait_for_exit(&mut s).success(),
        "foreground process exits 0"
    );
    assert!(
        !instances_dir(&home).join(format!("{}.stop", s.id)).exists(),
        "stop marker removed"
    );

    let before = std::fs::read(record_path(&home, &s.id)).unwrap();
    let out = run(&home, &["stop", &s.id]);
    assert_eq!(code(&out), 0);
    assert_eq!(
        stdout(&out),
        format!("Instance {} is already stopped.\n", s.id)
    );
    assert_eq!(std::fs::read(record_path(&home, &s.id)).unwrap(), before);

    let list = json(&run(&home, &["list", "--json"]));
    assert_eq!(list["instances"][0]["state"], "Stopped");
    assert_eq!(list["instances"][0]["dashboard_address"], Value::Null);
    let human = stdout(&run(&home, &["list"]));
    assert!(
        human.lines().nth(1).unwrap().ends_with("Stopped  -"),
        "{human}"
    );
}

#[test]
fn killed_instance_is_failed_persisted_and_stop_reports_it() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);
    kill_9(&mut s);

    let out = run(&home, &["list", "--json"]);
    let v = json(&out);
    assert_eq!(v["instances"][0]["state"], "Failed");
    assert_eq!(v["instances"][0]["dashboard_address"], Value::Null);
    let r = record(&home, &s.id);
    assert_eq!(r["state"], "Failed");
    assert_eq!(r["state_reason"], CRASH);
    assert_eq!(transitions(&r), ["Starting", "Running", "Failed"]);
    assert!(r["stopped_at"].is_string());

    let bytes = std::fs::read(record_path(&home, &s.id)).unwrap();
    let again = run(&home, &["list"]);
    assert!(
        stdout(&again)
            .lines()
            .nth(1)
            .unwrap()
            .contains("Failed  stopped unexpectedly, offline since")
    );
    let status = json(&run(&home, &["status", &s.id, "--json"]));
    assert_eq!(status["instance"]["state_reason"], CRASH);
    assert_eq!(std::fs::read(record_path(&home, &s.id)).unwrap(), bytes);

    let out = run(&home, &["stop", &s.id]);
    assert_eq!(code(&out), 0);
    assert_eq!(
        stdout(&out),
        format!("Instance {} is not running: Failed ({CRASH}).\n", s.id)
    );
    assert_eq!(std::fs::read(record_path(&home, &s.id)).unwrap(), bytes);
}

#[test]
fn stop_detects_a_crash_that_nobody_listed_yet() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);
    kill_9(&mut s);
    let out = run(&home, &["stop", &s.id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!("Instance {} is not running: Failed ({CRASH}).\n", s.id)
    );
    assert_eq!(record(&home, &s.id)["state"], "Failed");
}

#[test]
fn unknown_id_is_exit_3_on_stderr() {
    let home = Home::new();
    for args in [
        &["stop", UNKNOWN_ID][..],
        &["status", UNKNOWN_ID][..],
        &["status", UNKNOWN_ID, "--json"][..],
    ] {
        let out = run(&home, args);
        assert_eq!(code(&out), 3, "{args:?}");
        assert_eq!(stdout(&out), "");
        let err = stderr(&out);
        assert!(err.starts_with("error: no Instance with id "), "{err}");
        assert!(err.contains(UNKNOWN_ID));
        assert!(err.contains("actrader list"), "{err}");
    }
    let out = run(&home, &["stop", "not-an-id"]);
    assert_eq!(code(&out), 2);
    assert_eq!(stdout(&out), "");
}

#[test]
fn sigterm_stops_gracefully_with_the_signal_reason() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);
    let pid = s.guard.child().id().to_string();
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("run kill");
    assert!(status.success());
    assert!(wait_for_exit(&mut s).success(), "exit 0 after SIGTERM");
    let r = record(&home, &s.id);
    assert_eq!(r["state"], "Stopped");
    assert_eq!(r["state_reason"], "stopped by signal");
    assert_eq!(
        transitions(&r),
        ["Starting", "Running", "Stopping", "Stopped"]
    );
    assert!(!can_connect(s.address));
}

#[test]
fn five_instances_are_independent_of_each_other() {
    let home = Home::new();
    // One start per (exchange, pair, interval, mode): the same key would resume, not add (014).
    let keys = [
        ["BTC/USDT", "1h"],
        ["BTC/USDT", "15m"],
        ["BTC/USDT", "5m"],
        ["ETH/USDT", "1h"],
        ["ETH/USDT", "15m"],
    ];
    let mut all: Vec<Started> = keys.iter().map(|key| home.start(key)).collect();
    assert_eq!(code(&run(&home, &["stop", &all[0].id])), 0);
    kill_9(&mut all[1]);

    let v = json(&run(&home, &["list", "--json"]));
    let items = v["instances"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    let state_of = |id: &str| {
        items.iter().find(|i| i["id"] == id).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state_of(&all[0].id), "Stopped");
    assert_eq!(state_of(&all[1].id), "Failed");
    for s in &all[2..] {
        assert_eq!(state_of(&s.id), "Running");
        let page = s.get("/");
        assert_eq!(page.status, 200);
        assert_eq!(page.field("state"), "Running");
    }
}

#[test]
fn unreadable_and_newer_records_are_reported_without_failing_list() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let dir = instances_dir(&home);
    std::fs::write(dir.join("garbage.json"), b"{ not json").unwrap();
    let mut newer = record(&home, &s.id);
    newer["schema_version"] = Value::from(3);
    std::fs::write(
        dir.join("0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6b.json"),
        serde_json::to_vec(&newer).unwrap(),
    )
    .unwrap();

    let out = run(&home, &["list"]);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).contains(&s.id));
    let err = stderr(&out);
    assert!(err.contains("garbage.json"), "{err}");
    assert!(err.contains("schema_version 3"), "{err}");

    let v = json(&run(&home, &["list", "--json"]));
    assert_eq!(v["instances"].as_array().unwrap().len(), 1);
    let errors = v["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2);
    for e in errors {
        assert!(e["path"].is_string() && e["message"].is_string());
    }
}

#[test]
fn state_files_are_owner_only() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(instances_dir(&home)), 0o700);
    assert_eq!(mode(record_path(&home, &s.id)), 0o600);
    assert_eq!(
        mode(instances_dir(&home).join(format!("{}.lock", s.id))),
        0o600
    );
}

/// No escape byte (`ESC`, 0x1b) anywhere in `bytes`, even when the environment asks for colour.
fn assert_plain(what: &str, bytes: &[u8]) {
    assert!(
        !bytes.contains(&0x1b),
        "{what} contains an ANSI escape: {:?}",
        String::from_utf8_lossy(bytes)
    );
}

fn run_coloured(home: &Home, args: &[&str]) -> Output {
    home.command()
        .env("TERM", "xterm-256color")
        .env("CLICOLOR_FORCE", "1")
        .env("FORCE_COLOR", "1")
        .env_remove("NO_COLOR")
        .args(args)
        .output()
        .expect("run actrader")
}

/// stdout must be exactly one JSON document: it parses, and nothing follows it.
fn assert_single_json_document(what: &str, out: &Output) {
    let mut docs = serde_json::Deserializer::from_slice(&out.stdout).into_iter::<Value>();
    assert!(
        matches!(docs.next(), Some(Ok(_))),
        "{what}: stdout is not JSON: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        docs.next().is_none(),
        "{what}: more than one document on stdout"
    );
}

#[test]
fn no_output_contains_escape_codes_and_json_is_one_document() {
    let home = Home::new();
    let mut started = home.start(&["BTC/USDT", "1h"]);
    assert_plain("start summary", started.summary.as_bytes());
    let id = started.id.clone();

    for args in [
        vec!["list"],
        vec!["list", "--json"],
        vec!["status", &id],
        vec!["status", &id, "--json"],
    ] {
        let out = run_coloured(&home, &args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert_plain(&format!("{args:?} stdout"), &out.stdout);
        assert_plain(&format!("{args:?} stderr"), &out.stderr);
        if args.contains(&"--json") {
            assert_single_json_document(&format!("{args:?}"), &out);
        }
    }

    // Error paths: unknown id, malformed id, rejected start input, unknown subcommand.
    for args in [
        vec!["stop", UNKNOWN_ID],
        vec!["status", UNKNOWN_ID],
        vec!["status", UNKNOWN_ID, "--json"],
        vec!["stop", "not-an-id"],
        vec!["start", "BTC/USDT", "2m"],
        vec!["start", "BTCUSDT", "1h"],
        vec!["start", "BTC/USDT", "1h", "--mode", "live"],
        vec!["start", "BTC/USDT", "1h", "--limit", "risk_per_trade=3%"],
        vec!["start", "BTC/USDT", "1h", "--profile", "nope"],
        vec!["frobnicate"],
    ] {
        let out = run_coloured(&home, &args);
        assert_ne!(code(&out), 0, "{args:?}");
        assert_plain(&format!("{args:?} stdout"), &out.stdout);
        assert_plain(&format!("{args:?} stderr"), &out.stderr);
    }

    let out = run_coloured(&home, &["stop", &id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_plain("stop stdout", &out.stdout);
    assert_plain("stop stderr", &out.stderr);
    assert!(wait_for_exit(&mut started).success());

    // Repeated stop and a stopped Instance listing stay plain too.
    for args in [
        vec!["stop", &id],
        vec!["list"],
        vec!["list", "--json"],
        vec!["status", &id, "--json"],
    ] {
        let out = run_coloured(&home, &args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert_plain(&format!("{args:?} stdout"), &out.stdout);
        assert_plain(&format!("{args:?} stderr"), &out.stderr);
        if args.contains(&"--json") {
            assert_single_json_document(&format!("{args:?}"), &out);
        }
    }
}

// ---- Halted (003 US3) ---------------------------------------------------------------------

/// The closed 1h candle that opens at the top of the current hour, as the live feed sends it.
fn closed_frame_for_this_hour() -> String {
    const HOUR_MS: i64 = 3_600_000;
    let now_ms =
        i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap();
    let open = now_ms - now_ms % HOUR_MS;
    common::fake_binance::KLINE_CLOSED_FRAME
        .replace("1766242800000", &open.to_string())
        .replace("1766246399999", &(open + HOUR_MS - 1).to_string())
}

fn wait_for_state(home: &Home, id: &str, state: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = json(&run(home, &["status", id, "--json"]));
        if status["instance"]["state"] == state {
            return status;
        }
        assert!(Instant::now() < deadline, "never reached {state}: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_halted_instance_is_listed_shown_and_served_and_stops_cleanly() {
    let stub = common::fake_binance::FakeBinance::start();
    // Server time follows the machine's clock, so the history ends at the current hour.
    stub.set_clock_skew(0);
    let home = Home::new()
        .with_rest_url(stub.url.clone())
        .with_stream_url(stub.ws_url.clone());
    let mut s = home.start(&["BTC/USDT", "1h"]);
    assert!(stub.wait_until(Duration::from_secs(5), |b| b.open_connections() == 1));

    // Make the checkpoint impossible to replace (a directory in its place works for any user),
    // then close a candle: the record is written, the checkpoint is not, and the Instance halts.
    let checkpoint = instances_dir(&home).join(format!("{}.checkpoint.json", s.id));
    std::fs::remove_file(&checkpoint).unwrap();
    std::fs::create_dir(&checkpoint).unwrap();
    stub.send_frame(&closed_frame_for_this_hour());

    let status = wait_for_state(&home, &s.id, "Halted");
    let reason = status["instance"]["state_reason"].as_str().unwrap();
    assert!(
        reason.starts_with("the audit trail could not be written:"),
        "{reason}"
    );
    assert!(
        reason.contains("No automatic resume in this version"),
        "{reason}"
    );

    // list: Halted, with the dashboard address.
    let list = stdout(&run(&home, &["list"]));
    let row: Vec<_> = list.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(row[row.len() - 2], "Halted", "{list}");
    assert_eq!(row[row.len() - 1], s.url, "{list}");

    // status (text): the state line carries the whole reason.
    let text = stdout(&run(&home, &["status", &s.id]));
    assert!(text.contains(&format!("Halted ({reason})")), "{text}");

    // The dashboard keeps serving the Halted page with the reason.
    let page = s.get("/");
    assert_eq!(page.field("state"), "Halted");
    assert!(page.body.contains("No automatic resume in this version"));

    // stop works as on a Running Instance; the process exits 0.
    let out = run(&home, &["stop", &s.id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("Stopped"), "{}", stdout(&out));
    assert!(wait_for_exit(&mut s).success());
    assert_eq!(
        transitions(&record(&home, &s.id)),
        ["Starting", "Running", "Halted", "Stopping", "Stopped"]
    );
}

/// An open dashboard tab holds `GET /events`; stopping must end that stream, not wait for it.
#[test]
fn stop_completes_while_a_dashboard_page_is_listening() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);
    let mut page = SseReader::connect(s.address, "/events", &[]);
    let first = page
        .next_event(Duration::from_secs(5))
        .expect("first event");
    assert_eq!(first.event, "state");

    let id = s.id.clone();
    let out = run(&home, &["stop", &id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(wait_for_exit(&mut s).success());
    assert_eq!(record(&home, &id)["state"], "Stopped");

    let mut saw_stopped = false;
    while let Some(event) = page.next_event(Duration::from_secs(2)) {
        saw_stopped |= event.event == "stopped";
    }
    assert!(saw_stopped, "the page is told the Instance stopped");
}
