//! Adapter conformance (contracts/conformance.md, FR-009, SC-008): every check id passes for the
//! in-process fake and for the real Binance adapter pointed at the loopback stub that serves the
//! recorded responses. No network is involved.

mod common;

use std::sync::Arc;
use std::time::Duration as StdDuration;

use actrader::clock::{Clock, ManualClock};
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::conformance::{
    CHECK_IDS, CheckResult, ConformanceFixture, FeedProbe, RulesExpectation, Script, run,
};
use actrader::exchange::fake::{Call, FakeExchange};
use actrader::exchange::{
    BookTop, Candle, ErrorCategory, ExchangeError, FeeSchedule, FeeSource, MarketEvent, RawCandle,
    TradingRules, connect_to,
};
use common::fake_binance::{
    BOOK_PATH, BOOK_TICKER_FRAME, DAY_PATH, ERROR_RATE_LIMIT, ERROR_UNAVAILABLE, FakeBinance,
    INFO_PATH, KLINE_FRAME, KLINES_PATH, TIME_PATH,
};
use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime};

/// The stub's recorded server time.
const SERVER_TIME: i64 = 1_766_246_400;

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn pair(s: &str) -> Pair {
    s.parse().unwrap()
}

fn recorded_rules() -> TradingRules {
    TradingRules {
        pair: pair("BTC/USDT"),
        price_increment: dec("0.01"),
        quantity_increment: dec("0.00001"),
        min_order_size: dec("0.00001"),
        max_order_size: dec("9000"),
        min_order_value: dec("5"),
        fees: FeeSchedule {
            maker: dec("0.001"),
            taker: dec("0.001"),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn assert_conforms(report: &actrader::exchange::conformance::ConformanceReport) {
    assert!(report.conforms(), "the adapter does not conform:\n{report}");
    let ids: Vec<&str> = report.results.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, CHECK_IDS, "every check id runs, in order");
    assert!(
        report.skipped().is_empty(),
        "nothing is skipped in a scripted run:\n{report}"
    );
}

// ---- the in-process fake ---------------------------------------------------------------------

fn hourly(open: OffsetDateTime, n: i64) -> Candle {
    let open_time = open + Duration::hours(n);
    Candle::new(RawCandle {
        interval: Interval::H1,
        open_time,
        close_time: open_time + Duration::hours(1),
        open: dec("100"),
        high: dec("101"),
        low: dec("99"),
        close: dec("100.5"),
        volume: dec("3"),
        closed: true,
    })
    .unwrap()
}

fn fake_fixture(clock: Arc<ManualClock>, fake: &Arc<FakeExchange>) -> ConformanceFixture {
    let btc = pair("BTC/USDT");
    let now = clock.now();
    let forming = now - Duration::seconds(now.unix_timestamp() % 3600);
    fake.add_pair(&btc, true);
    fake.add_pair(&pair("XYZ/USDT"), false);
    fake.set_rules(recorded_rules());
    // 300 finished hours and the one forming now.
    fake.set_history(
        &btc,
        Interval::H1,
        (0..=300).map(|n| hourly(forming, n - 300)).collect(),
    );
    fake.set_book(&btc, dec("97012.10"), dec("97012.11"))
        .unwrap();
    fake.set_volume(&btc, dec("1.5"), dec("4200"));

    let f = Arc::clone(fake);
    let fail_next = Box::new(move |category| {
        f.inject_error(
            Call::BookTop,
            ExchangeError::new(category, "scripted failure"),
            1,
        );
    });
    let f = Arc::clone(fake);
    let fail_unrecognised = Box::new(move || {
        f.inject_error(
            Call::BookTop,
            ExchangeError::new(
                ErrorCategory::TemporarilyUnavailable,
                "something went wrong",
            ),
            1,
        );
    });
    let f = Arc::clone(fake);
    let budget_at_80 = Box::new(move || f.set_budget_used(100, 80, Duration::minutes(1)));
    let f = Arc::clone(fake);
    let retry_after = Box::new(move || f.set_retry_after(120));
    let f = Arc::clone(fake);
    let requests = Box::new(move || f.request_count() as u64);
    let f = Arc::clone(fake);
    let clear = Box::new(move || {
        f.clear_errors();
        f.clear_budget();
        f.clear_retry_after();
    });
    let f = Arc::clone(fake);
    let emit = Box::new(move || {
        let at = OffsetDateTime::UNIX_EPOCH;
        f.inject_event(MarketEvent::Book(
            BookTop::new(dec("97012.10"), dec("97012.11"), at).unwrap(),
        ));
        f.inject_event(MarketEvent::Candle(hourly(forming, 0)));
    });
    let f = Arc::clone(fake);
    let released = Box::new(move || f.feed_closed());

    ConformanceFixture {
        clock,
        tradable: btc,
        non_tradable: Some(pair("XYZ/USDT")),
        unlisted: pair("NOPE/USDT"),
        interval: Interval::H1,
        unoffered_interval: None,
        rules: RulesExpectation::Exact(recorded_rules()),
        script: Some(Script {
            fail_next,
            fail_unrecognised,
            budget_at_80,
            retry_after,
            requests,
            clear,
        }),
        feed: Some(FeedProbe { emit, released }),
        feed_wait: StdDuration::from_secs(5),
    }
}

#[test]
fn fake_conforms() {
    let clock = Arc::new(ManualClock::new(
        OffsetDateTime::from_unix_timestamp(SERVER_TIME).unwrap(),
    ));
    let fake = Arc::new(FakeExchange::new(clock.clone()));
    let fixture = fake_fixture(clock, &fake);
    let report = block_on(run(&*fake, &fixture));
    assert_conforms(&report);
}

#[test]
fn the_suite_fails_an_adapter_that_does_not_conform() {
    // A fake whose rules differ from what the fixture expects must fail RULE-1 and only that.
    let clock = Arc::new(ManualClock::new(
        OffsetDateTime::from_unix_timestamp(SERVER_TIME).unwrap(),
    ));
    let fake = Arc::new(FakeExchange::new(clock.clone()));
    let fixture = fake_fixture(clock, &fake);
    fake.set_rules(TradingRules {
        max_order_size: dec("0.000001"),
        ..recorded_rules()
    });
    let report = block_on(run(&*fake, &fixture));
    assert!(!report.conforms());
    let failed: Vec<&str> = report.failures().into_iter().map(|(id, _)| id).collect();
    assert_eq!(failed, ["RULE-1"], "{report}");
}

// ---- the real Binance adapter against the loopback stub ----------------------------------------

fn total_requests(stub: &FakeBinance) -> u64 {
    [INFO_PATH, KLINES_PATH, BOOK_PATH, DAY_PATH, TIME_PATH]
        .iter()
        .map(|p| u64::from(stub.requests(p)))
        .sum()
}

fn stub_fixture(clock: Arc<ManualClock>, stub: &Arc<FakeBinance>) -> ConformanceFixture {
    let s = Arc::clone(stub);
    let fail_next = Box::new(move |category| {
        s.retry_after(None);
        let (status, body) = match category {
            ErrorCategory::RejectedByRule => (400, r#"{"code":-1121,"msg":"Invalid symbol."}"#),
            ErrorCategory::InsufficientBalance => (
                400,
                r#"{"code":-2010,"msg":"Account has insufficient balance for requested action."}"#,
            ),
            ErrorCategory::RateLimited => (429, ERROR_RATE_LIMIT),
            ErrorCategory::TemporarilyUnavailable => (503, ERROR_UNAVAILABLE),
            ErrorCategory::AuthenticationFailure => (
                401,
                r#"{"code":-2015,"msg":"Invalid API-key, IP, or permissions for action."}"#,
            ),
            ErrorCategory::UnknownOutcome => (
                503,
                r#"{"code":-1007,"msg":"Timeout waiting for response from backend server. Send status unknown; execution status unknown."}"#,
            ),
        };
        s.fail(BOOK_PATH, status, body, Some(1));
    });
    let s = Arc::clone(stub);
    let fail_unrecognised = Box::new(move || {
        s.fail(
            BOOK_PATH,
            400,
            r#"{"code":-9999,"msg":"A brand new kind of failure."}"#,
            Some(1),
        );
    });
    let (s, c) = (Arc::clone(stub), Arc::clone(&clock));
    let budget_at_80 = Box::new(move || {
        // The stub's budget is 6000 a minute; end the window 1.5 s from now.
        let now = c.now();
        let minute = now
            - Duration::seconds(i64::from(now.second()))
            - Duration::nanoseconds(i64::from(now.nanosecond()));
        c.set_wall(minute + Duration::milliseconds(58_500));
        s.report_weight(4_800);
    });
    let s = Arc::clone(stub);
    let retry_after = Box::new(move || {
        s.retry_after(Some(120));
        s.fail(BOOK_PATH, 429, ERROR_RATE_LIMIT, Some(1));
    });
    let s = Arc::clone(stub);
    let requests = Box::new(move || total_requests(&s));
    let s = Arc::clone(stub);
    let clear = Box::new(move || {
        s.clear_failures();
        s.report_weight(4);
        s.retry_after(None);
    });
    let s = Arc::clone(stub);
    let emit = Box::new(move || {
        s.send_frame(KLINE_FRAME);
        s.send_frame(BOOK_TICKER_FRAME);
    });
    let s = Arc::clone(stub);
    let released = Box::new(move || s.open_connections() == 0);

    ConformanceFixture {
        clock,
        tradable: pair("BTC/USDT"),
        non_tradable: Some(pair("XYZ/USDT")),
        unlisted: pair("NOPE/USDT"),
        interval: Interval::H1,
        unoffered_interval: None,
        rules: RulesExpectation::Exact(recorded_rules()),
        script: Some(Script {
            fail_next,
            fail_unrecognised,
            budget_at_80,
            retry_after,
            requests,
            clear,
        }),
        feed: Some(FeedProbe { emit, released }),
        feed_wait: StdDuration::from_secs(10),
    }
}

#[test]
fn binance_recorded_conforms() {
    let stub = Arc::new(FakeBinance::start());
    let clock = Arc::new(ManualClock::new(
        OffsetDateTime::from_unix_timestamp(SERVER_TIME).unwrap(),
    ));
    let fixture = stub_fixture(clock.clone(), &stub);
    let report = block_on(async {
        let adapter = connect_to(Exchange::Binance, clock, &stub.url, &stub.ws_url)
            .await
            .expect("connect");
        run(&adapter, &fixture).await
    });
    assert_conforms(&report);
    drop(fixture);
}

#[test]
fn an_unscripted_run_skips_only_the_checks_that_need_scripting() {
    let stub = Arc::new(FakeBinance::start());
    let clock = Arc::new(ManualClock::new(
        OffsetDateTime::from_unix_timestamp(SERVER_TIME).unwrap(),
    ));
    let mut fixture = stub_fixture(clock.clone(), &stub);
    fixture.script = None;
    let report = block_on(async {
        let adapter = connect_to(Exchange::Binance, clock, &stub.url, &stub.ws_url)
            .await
            .expect("connect");
        run(&adapter, &fixture).await
    });
    assert!(report.conforms(), "{report}");
    assert_eq!(report.skipped(), ["ERR-1", "ERR-2", "RATE-1", "RATE-2"]);
    assert_eq!(report.result("NEUT-1"), Some(&CheckResult::Pass));
}
