//! US3: live candles, bid/ask, and volume stay current in `status` and on the dashboard
//! (spec US3-1…5, SC-007, quickstart §6). The real Binance adapter talks to the loopback stub in
//! `common/fake_binance.rs`, which also serves the combined WebSocket stream; no network is
//! involved.

mod common;

use std::time::{Duration, Instant};

use common::fake_binance::{
    BOOK_PATH, BOOK_TICKER_FRAME, DAY_PATH, FakeBinance, KLINE_CLOSED_FRAME, KLINE_FRAME,
    TICKER_FRAME,
};
use common::{Home, Started};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const SCHEMA: &str =
    include_str!("../../../specs/002-exchange-market-data/contracts/market-status.schema.json");

fn live_home() -> (FakeBinance, Home) {
    let stub = FakeBinance::start();
    let home = Home::new()
        .with_rest_url(stub.url.clone())
        .with_stream_url(stub.ws_url.clone());
    (stub, home)
}

fn status(home: &Home, s: &Started) -> Value {
    let out = home
        .command()
        .args(["status", &s.id, "--json"])
        .output()
        .expect("status");
    serde_json::from_slice(&out.stdout).expect("status json")
}

/// The frame for the 1h candle that opens at the stub's server time, closed.
fn next_closed_candle() -> String {
    KLINE_CLOSED_FRAME
        .replace("1766242800000", "1766246400000")
        .replace("1766246399999", "1766249999999")
}

/// Poll `status` until `done` holds for its `market` object, or `within` passes.
fn wait_for_market(
    home: &Home,
    s: &Started,
    within: Duration,
    done: impl Fn(&Value) -> bool,
) -> Value {
    let end = Instant::now() + within;
    loop {
        let market = status(home, s)["market"].clone();
        if done(&market) || Instant::now() > end {
            return market;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn connected(stub: &FakeBinance, home: &Home) -> Started {
    let s = home.start(&["BTC/USDT", "1h"]);
    assert!(
        stub.wait_until(Duration::from_secs(5), |b| b.open_connections() == 1),
        "the Instance opens exactly one stream connection"
    );
    s
}

fn parse(time: &Value) -> OffsetDateTime {
    OffsetDateTime::parse(time.as_str().expect("time text"), &Rfc3339).expect("RFC 3339")
}

#[test]
fn scripted_ticks_appear_in_status_within_a_second_and_match_the_schema() {
    let (stub, home) = live_home();
    let s = connected(&stub, &home);
    let streams = stub.last_streams();
    for expected in ["kline_1h", "kline_4h", "bookTicker", "ticker"] {
        assert!(streams.contains(expected), "{streams}");
    }

    let sent = Instant::now();
    let sent_at = OffsetDateTime::now_utc();
    stub.send_frame(KLINE_FRAME);
    stub.send_frame(BOOK_TICKER_FRAME);
    stub.send_frame(TICKER_FRAME);
    let market = wait_for_market(&home, &s, Duration::from_secs(3), |m| {
        !m["book"].is_null() && !m["volume"]["last_24h"].is_null()
    });
    assert!(
        sent.elapsed() < Duration::from_secs(1),
        "{:?}",
        sent.elapsed()
    );

    assert_eq!(market["book"]["bid"], "97012.10000000");
    assert_eq!(market["book"]["ask"], "97012.11000000");
    assert_eq!(market["volume"]["last_24h"], "18234.01020000");
    assert_eq!(market["feed"]["state"], "live");
    assert_eq!(market["stale"]["stale"], false);
    let spread: f64 = market["book"]["spread"].as_str().unwrap().parse().unwrap();
    assert!((spread - 1.0e-7).abs() < 1.0e-8, "{spread}");
    let last = parse(&market["last_received"]["bid_ask"]);
    assert!(
        (last - sent_at).abs() < time::Duration::seconds(2),
        "{last}"
    );

    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    for key in schema["required"].as_array().unwrap() {
        assert!(market.get(key.as_str().unwrap()).is_some(), "missing {key}");
    }

    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains("  Bid / ask:     97012.10000000 / 97012.11000000 · spread "),
        "{text}"
    );
    assert!(text.contains("24h 18234.01020000"), "{text}");
    assert!(text.contains("  Feed:          live\n"), "{text}");
    assert!(text.contains("  Data:          fresh\n"), "{text}");
}

#[test]
fn a_closed_candle_is_appended_once_and_a_forming_one_never_counts() {
    let (stub, home) = live_home();
    let s = connected(&stub, &home);
    let closed_1h = |m: &Value| m["warm_up"]["series"][0]["closed"].as_u64();
    let before = status(&home, &s)["market"].clone();
    assert_eq!(closed_1h(&before), Some(200));

    // The forming candle shows in the current-candle volume and nowhere in the indicators.
    stub.send_frame(&KLINE_FRAME.replace("1766242800000", "1766246400000"));
    let market = wait_for_market(&home, &s, Duration::from_secs(3), |m| {
        !m["volume"]["current_candle"].is_null()
    });
    assert_eq!(market["volume"]["current_candle"], "12.53210000");
    assert_eq!(closed_1h(&market), Some(200));
    assert_eq!(market["indicators"]["1h"], before["indicators"]["1h"]);

    stub.send_frame(&next_closed_candle());
    let market = wait_for_market(&home, &s, Duration::from_secs(3), |m| {
        closed_1h(m) == Some(201)
    });
    assert_eq!(closed_1h(&market), Some(201));
    assert_ne!(market["indicators"]["1h"], before["indicators"]["1h"]);
    assert!(!market["last_received"]["candles"].is_null());

    // The same candle again changes nothing.
    stub.send_frame(&next_closed_candle());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(closed_1h(&status(&home, &s)["market"]), Some(201));
}

#[test]
fn the_dashboard_header_shows_last_received_and_fresh_or_stale() {
    let (stub, home) = live_home();
    let s = connected(&stub, &home);

    let page = s.get("/");
    assert_eq!(page.header_field("pair"), "BTC/USDT on binance");
    // The Instance view follows `/events`; it must not reload itself every few seconds.
    assert!(!page.body.contains("http-equiv=\"refresh\""));
    assert!(page.header_field("data-state").starts_with("STALE"));
    assert_eq!(page.field("pair"), "BTC/USDT", "the 001 table is unchanged");

    stub.send_frame(BOOK_TICKER_FRAME);
    let end = Instant::now() + Duration::from_secs(3);
    let page = loop {
        let page = s.get("/");
        if page.header_field("data-state") == "fresh" || Instant::now() > end {
            break page;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(page.header_field("data-state"), "fresh");
    assert_eq!(page.header_field("feed"), "live");
    assert!(
        OffsetDateTime::parse(&page.header_field("last-received"), &Rfc3339).is_ok(),
        "{}",
        page.header_field("last-received")
    );
    assert_eq!(page.header_field("warm-up"), "warm-up complete");
    assert!(page.header_field("clock").starts_with("clock offset"));
    assert!(page.body.contains("class=\"market fresh\""));

    // Nothing that names the exchange's own symbol, endpoint, or stream (FR-028, SC-008).
    for banned in ["BTCUSDT", "stream?", "127.0.0.1:", "binance.com", "ws://"] {
        assert!(!page.body.contains(banned), "found {banned}");
    }
}

#[test]
fn with_an_unreachable_live_feed_the_market_is_polled_from_the_start() {
    let stub = FakeBinance::start();
    // Nothing listens on the stream address, so the feed cannot open: the engine polls.
    let home = Home::new().with_rest_url(stub.url.clone());
    stub.set_book("200.50", "200.60");
    let s = home.start(&["BTC/USDT", "1h"]);

    let market = wait_for_market(&home, &s, Duration::from_secs(4), |m| !m["book"].is_null());
    // The exchange offers a live feed that cannot be reached yet: it is retried while polling.
    assert_eq!(market["feed"]["state"], "reconnecting_polling");
    assert_eq!(market["book"]["bid"], "200.50");
    assert_eq!(market["book"]["ask"], "200.60");
    assert_eq!(market["volume"]["last_24h"], "18234.01020000");
    assert_eq!(market["stale"]["stale"], false);
    let first = stub.requests(BOOK_PATH);
    assert!(first >= 1);
    assert!(stub.requests(DAY_PATH) >= 1);

    // The next round comes five seconds later, and a new quote shows up in status.
    stub.set_book("201.50", "201.60");
    let market = wait_for_market(&home, &s, Duration::from_secs(8), |m| {
        m["book"]["bid"] == "201.50"
    });
    assert_eq!(market["book"]["bid"], "201.50");
    assert!(stub.requests(BOOK_PATH) > first);
    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    assert!(String::from_utf8_lossy(&human.stdout).contains("  Feed:          reconnecting"));
}

// ---- US4: survive a dropped connection --------------------------------------------------------

#[test]
fn a_forced_disconnect_goes_stale_keeps_the_last_data_time_and_recovers_gapless() {
    let (stub, home) = live_home();
    let s = connected(&stub, &home);
    stub.send_frame(BOOK_TICKER_FRAME);
    let before = wait_for_market(&home, &s, Duration::from_secs(3), |m| !m["book"].is_null());
    assert_eq!(before["stale"]["stale"], false);
    let last_data = before["last_received"]["bid_ask"].clone();

    // The connection drops, cannot be remade, and the polled quotes fail too.
    stub.refuse_streams(true);
    stub.fail(BOOK_PATH, 500, "{}", None);
    stub.disconnect();
    let market = wait_for_market(&home, &s, Duration::from_secs(5), |m| {
        m["feed"]["state"] == "reconnecting_polling"
    });
    assert_eq!(market["feed"]["state"], "reconnecting_polling");
    assert!(market["feed"]["attempt"].as_u64().unwrap() >= 1);
    assert!(!market["feed"]["next_retry_at"].is_null());
    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains("  Feed:          reconnecting (attempt "),
        "{text}"
    );
    assert!(text.contains(", polling\n"), "{text}");

    let market = wait_for_market(&home, &s, Duration::from_secs(16), |m| {
        m["stale"]["stale"] == true
    });
    assert_eq!(market["stale"]["stale"], true);
    assert!(
        market["stale"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "bid/ask older than 10 seconds"),
        "{market}"
    );
    assert_eq!(
        market["last_received"]["bid_ask"], last_data,
        "unchanged while down"
    );
    assert_eq!(market["entries_blocked"], true);
    let human = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains("  Data:          STALE — bid/ask older than 10 seconds"),
        "{text}"
    );
    assert!(
        text.contains("  Entries:       will be blocked — data stale"),
        "{text}"
    );
    let page = s.get("/");
    assert!(page.header_field("data-state").starts_with("STALE"));
    assert!(page.header_field("feed").starts_with("reconnecting"));

    // The connection comes back: backfilled, live, and fresh once data flows again.
    stub.clear_failures();
    stub.refuse_streams(false);
    let market = wait_for_market(&home, &s, Duration::from_secs(40), |m| {
        m["feed"]["state"] == "live"
    });
    assert_eq!(market["feed"]["state"], "live");
    stub.send_frame(BOOK_TICKER_FRAME);
    let market = wait_for_market(&home, &s, Duration::from_secs(5), |m| {
        m["stale"]["stale"] == false
    });
    assert_eq!(market["stale"]["stale"], false, "{market}");
    // The stub answers a backfill with its whole history, so the series only grows; nothing is
    // left pending (no series-gap reason above).
    assert!(market["warm_up"]["series"][0]["closed"].as_u64() >= Some(200));
    assert_eq!(stub.open_connections(), 1);
}

#[test]
fn stop_releases_feed() {
    let (stub, home) = live_home();
    let s = connected(&stub, &home);
    let address = s.address;
    let out = home.command().args(["stop", &s.id]).output().expect("stop");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stub.wait_until(Duration::from_secs(5), |b| b.open_connections() == 0),
        "the stream connection is closed"
    );
    let accepted = stub.accepted_connections();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        stub.accepted_connections(),
        accepted,
        "no reconnect after stop"
    );
    assert!(!common::can_connect(address), "the dashboard port is free");
}

/// The offset in a `Clock offset:` line such as `  Clock offset:  +1500 ms (…)`.
fn clock_offset_ms(text: &str) -> i64 {
    let line = text
        .lines()
        .find(|l| l.starts_with("  Clock offset:"))
        .unwrap_or_else(|| panic!("no clock line in {text}"));
    line.split_whitespace()
        .nth(2)
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no offset in {line}"))
}

fn status_text(home: &Home, s: &Started) -> String {
    let out = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_clock_skewed_by_one_and_a_half_seconds_is_flagged_in_status_and_on_the_dashboard() {
    let stub = FakeBinance::start();
    stub.set_clock_skew(1500);
    let home = Home::new()
        .with_rest_url(stub.url.clone())
        .with_stream_url(stub.ws_url.clone());
    let s = connected(&stub, &home);

    // The offset is the stub's skew less the (tiny) loopback delay, so it is near +1500 ms.
    let text = status_text(&home, &s);
    let offset = clock_offset_ms(&text);
    assert!((1400..=1600).contains(&offset), "{text}");
    assert!(
        text.contains(&format!(
            "  Clock offset:  +{offset} ms (BEYOND 1 s TOLERANCE)\n"
        )),
        "{text}"
    );
    assert!(
        text.contains("  Entries:       will be blocked — "),
        "{text}"
    );
    assert!(text.contains("clock offset beyond tolerance"), "{text}");

    let market = status(&home, &s)["market"].clone();
    assert_eq!(market["clock"]["blocking"], true);
    assert_eq!(market["entries_blocked"], true);
    assert!(
        market["blocking_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "clock offset beyond tolerance"),
        "{market}"
    );

    let clock = s.get("/").header_field("clock");
    assert_eq!(
        clock,
        format!("clock offset +{offset} ms (entries will be blocked)")
    );
}

#[test]
fn a_clock_within_one_second_is_reported_ok_and_does_not_block() {
    let stub = FakeBinance::start();
    stub.set_clock_skew(-900);
    let home = Home::new()
        .with_rest_url(stub.url.clone())
        .with_stream_url(stub.ws_url.clone());
    let s = connected(&stub, &home);

    let text = status_text(&home, &s);
    let offset = clock_offset_ms(&text);
    assert!((-1000..=-800).contains(&offset), "{text}");
    assert!(
        text.contains(&format!("  Clock offset:  {offset} ms (ok)\n")),
        "{text}"
    );
    assert!(!text.contains("clock offset beyond tolerance"), "{text}");
    assert_eq!(
        s.get("/").header_field("clock"),
        format!("clock offset {offset} ms (ok)")
    );
}
