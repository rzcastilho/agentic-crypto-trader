//! US1: starting a paper Instance and seeing its dashboard (spec US1 scenarios 1-5, FR-002,
//! FR-008, FR-017, FR-025..FR-027, SC-002, edge cases "Concurrent starts" and lifecycle storage).

mod common;

use std::collections::HashSet;
use std::time::Duration;

use common::{Home, can_connect, free_port, request};

const LIMIT_LABELS: [&str; 13] = [
    "risk per trade",
    "position value cap",
    "minimum reward-to-risk",
    "liquidity fraction",
    "pair exposure",
    "placement window",
    "entries per day",
    "Instance daily loss",
    "Instance drawdown",
    "account daily loss",
    "account drawdown",
    "spread limit",
    "approval expiry",
];

fn row<'a>(summary: &'a str, label: &str) -> &'a str {
    summary
        .lines()
        .find(|l| l.starts_with(label))
        .unwrap_or_else(|| panic!("no row {label} in:\n{summary}"))
}

#[test]
fn summary_lists_every_required_value_with_its_source() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(s.summary.starts_with(&format!(
        "Instance {} is Running (startup complete)\nDashboard: http://127.0.0.1:",
        s.id
    )));
    for (label, value, source) in [
        ("exchange", "binance", "default"),
        ("pair", "BTC/USDT", "command line"),
        ("interval", "1h", "command line"),
        ("mode", "paper", "default"),
        ("allocation", "1000 USDT", "default"),
        ("port", "auto", "default"),
    ] {
        let line = row(&s.summary, label);
        assert!(line.contains(value), "{line}");
        assert!(line.ends_with(source), "{line}");
    }
    for label in LIMIT_LABELS {
        assert!(row(&s.summary, label).ends_with("default"), "{label}");
    }
    assert!(row(&s.summary, "risk per trade").contains("1%"));
    assert!(row(&s.summary, "minimum reward-to-risk").contains("1.5"));
    assert!(row(&s.summary, "approval expiry").contains("30m"));
    assert!(s.summary.contains("Setting"));
    assert!(s.summary.contains("Limit "));
    assert!(s.summary.contains("nothing trades in this version"));
    assert!(
        s.summary
            .contains(&format!("run `actrader stop {}` to stop", s.id))
    );
    assert!(!s.summary.contains('\u{1b}'), "no escape codes");
}

#[test]
fn page_shows_instance_fields_and_security_headers() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let page = s.get("/");
    assert_eq!(page.status, 200);
    assert_eq!(
        page.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        page.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(page.field("id"), s.id);
    assert_eq!(page.field("pair"), "BTC/USDT");
    assert_eq!(page.field("interval"), "1h");
    assert_eq!(page.field("mode"), "paper");
    assert_eq!(page.field("state"), "Running");
    assert_eq!(page.field("state-reason"), "startup complete");
    assert!(
        page.body
            .contains("<title>actrader — BTC/USDT 1h (Running)</title>")
    );

    // A state-changing request without the dashboard's own Origin is refused by the guard
    // (007 FR-028) before routing; 405 for guard-passing methods is covered in
    // dashboard_http_base.
    assert_eq!(request(s.address, "POST", "/").status, 403);
    assert_eq!(s.get("/elsewhere").status, 404);
    let head = request(s.address, "HEAD", "/");
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
}

#[test]
fn page_is_served_within_three_seconds_of_start() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    assert_eq!(s.get("/").status, 200);
    assert!(s.startup < Duration::from_secs(3), "took {:?}", s.startup);
}

#[test]
fn dashboard_is_bound_to_ipv4_loopback_only() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(s.address.ip().is_loopback());
    assert_eq!(s.address.ip().to_string(), "127.0.0.1");
    let v6 = std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, s.address.port()));
    assert!(!can_connect(v6), "must not listen on ::1");
}

#[test]
fn two_instances_get_distinct_ids_and_ports_and_are_independent() {
    let home = Home::new();
    let mut a = home.start(&["BTC/USDT", "1h"]);
    let b = home.start(&["ETH/USDT", "15m"]);
    assert_ne!(a.id, b.id);
    assert_ne!(a.address.port(), b.address.port());
    assert_eq!(a.get("/").field("pair"), "BTC/USDT");
    assert_eq!(b.get("/").field("pair"), "ETH/USDT");

    a.guard.kill();
    assert!(!can_connect(a.address), "stopped process no longer serves");
    let still = b.get("/");
    assert_eq!(still.status, 200);
    assert_eq!(still.field("state"), "Running");
}

#[test]
fn simultaneous_starts_never_share_an_id_or_a_port() {
    let home = Home::new();
    // One key per start: the same key would resume or refuse, never add (feature 014, FR-002).
    let spawned: Vec<_> = ["1h", "15m", "5m", "30m"]
        .iter()
        .map(|interval| home.spawn(&["BTC/USDT", interval]))
        .collect();
    let started: Vec<_> = spawned.into_iter().map(common::Started::wait).collect();
    let ids: HashSet<_> = started.iter().map(|s| s.id.clone()).collect();
    let ports: HashSet<_> = started.iter().map(|s| s.address.port()).collect();
    assert_eq!(ids.len(), 4);
    assert_eq!(ports.len(), 4);
    for s in &started {
        assert_eq!(s.get("/").field("id"), s.id);
    }
}

#[test]
fn pinned_free_port_is_served_exactly() {
    let home = Home::new();
    let port = free_port().max(20000);
    let p = port.to_string();
    let s = home.start(&["BTC/USDT", "1h", "--port", &p]);
    assert_eq!(s.address.port(), port);
    assert!(row(&s.summary, "port").contains(&p));
    assert!(row(&s.summary, "port").ends_with("command line"));
    assert_eq!(s.get("/").status, 200);
}

#[test]
fn options_are_reported_with_command_line_source() {
    let home = Home::new();
    let s = home.start(&["ETH/USDT", "5m", "--allocation", "250.5"]);
    let line = row(&s.summary, "allocation");
    assert!(line.contains("250.5 USDT"), "{line}");
    assert!(line.ends_with("command line"));
    assert_eq!(s.get("/").field("allocation"), "250.5 USDT");
}

#[test]
fn unwritable_state_location_exits_1_naming_it_and_reports_no_instance() {
    let home = Home::new();
    std::fs::write(home.path().join("state"), b"in the way").unwrap();
    let out = home
        .command()
        .args(["start", "BTC/USDT", "1h"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stderr.contains(&home.path().join("state").display().to_string()),
        "{stderr}"
    );
    assert!(stderr.contains("fix:"), "{stderr}");
    assert!(!stdout.contains("Running"), "{stdout}");
}

/// Every directory under the state root is `drwx------`, every file in it `-rw-------`
/// (FR-015, NFR-3.9, quickstart §5).
fn assert_owner_only(root: &std::path::Path, seen: &mut Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    for entry in std::fs::read_dir(root).expect("read dir") {
        let path = entry.expect("entry").path();
        let meta = std::fs::symlink_metadata(&path).expect("metadata");
        let mode = meta.permissions().mode() & 0o777;
        if meta.is_dir() {
            assert_eq!(mode, 0o700, "{} should be drwx------", path.display());
            assert_owner_only(&path, seen);
        } else {
            assert_eq!(mode, 0o600, "{} should be -rw-------", path.display());
            seen.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
}

#[test]
fn files_the_product_creates_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    // Make the umask irrelevant: the product must set the modes itself.
    let s = home.start(&["BTC/USDT", "1h"]);

    let state = home.path().join("state");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&state), 0o700, "state dir");
    assert_eq!(mode(&state.join("instances")), 0o700, "instances dir");

    let mut files = Vec::new();
    assert_owner_only(&state, &mut files);
    assert!(
        files.contains(&format!("{}.json", s.id)),
        "record present: {files:?}"
    );
    assert!(
        files.contains(&format!("{}.lock", s.id)),
        "lock present: {files:?}"
    );
}
