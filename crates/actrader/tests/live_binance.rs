//! Opt-in conformance run against the real public endpoints (FR-030, quickstart §8). It needs
//! network access and is excluded from the default suite: `mise run test-live`.
//!
//! Failures cannot be scripted against a real exchange, so `ERR-1`, `ERR-2`, `RATE-1` and
//! `RATE-2` are skipped; rule values are only required to be present and positive.

use std::sync::Arc;
use std::time::Duration;

use actrader::clock::SystemClock;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::exchange::conformance::{CheckResult, ConformanceFixture, RulesExpectation, run};
use actrader::exchange::connect;

#[tokio::test]
#[ignore = "talks to the real exchange; run with `mise run test-live`"]
async fn binance_live_conforms() {
    let clock = Arc::new(SystemClock);
    let adapter = connect(Exchange::Binance, clock.clone())
        .await
        .expect("the adapter connects");
    let fixture = ConformanceFixture {
        clock,
        tradable: "BTC/USDT".parse().unwrap(),
        non_tradable: None,
        unlisted: "NOPE/USDT".parse().unwrap(),
        interval: Interval::H1,
        unoffered_interval: None,
        rules: RulesExpectation::PresentAndPositive,
        script: None,
        feed: None,
        feed_wait: Duration::from_secs(30),
    };
    let report = run(&adapter, &fixture).await;
    assert!(report.conforms(), "the adapter does not conform:\n{report}");
    for id in ["ERR-1", "RATE-1"] {
        assert!(
            matches!(report.result(id), Some(CheckResult::Skipped(_))),
            "{id} is skipped against a real exchange"
        );
    }
}
