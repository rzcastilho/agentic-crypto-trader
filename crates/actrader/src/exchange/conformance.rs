//! The adapter conformance suite (contracts/conformance.md, FR-009, SC-008): the acceptance gate
//! for any [`ExchangeAdapter`]. [`run`] drives one adapter through every check and reports each
//! outcome; an adapter conforms when no check fails.
//!
//! The suite is generic over the adapter and names no exchange. What the environment guarantees
//! (which pair is tradable, what its rules are) and how to script failures come in through the
//! [`ConformanceFixture`].

use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use rust_decimal::Decimal;
use time::Duration;

use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::pair::Pair;
use crate::exchange::error::{ErrorCategory, ErrorReason, ExchangeError};
use crate::exchange::types::{
    BookTop, Candle, CandleRange, FeeSource, MarketEvent, RawCandle, TradingRules,
};
use crate::exchange::{ExchangeAdapter, PairListing};

/// Every check id, in report order.
pub const CHECK_IDS: [&str; 18] = [
    "CAP-1", "PAIR-1", "PAIR-2", "RULE-1", "RULE-2", "TIME-1", "HIST-1", "HIST-2", "HIST-3",
    "BOOK-1", "VOL-1", "LIVE-1", "LIVE-2", "ERR-1", "ERR-2", "RATE-1", "RATE-2", "NEUT-1",
];

/// Pages of this many candles; the suite asks for one more than the 200 indicators need.
const HISTORY_COUNT: u32 = 201;
const PAGE: u32 = 5;
/// Longest a single scripted call may take (a budget pause is at most a few seconds in a run).
const CALL_LIMIT: StdDuration = StdDuration::from_secs(20);

/// The rules the environment guarantees for the tradable pair.
#[derive(Debug, Clone)]
pub enum RulesExpectation {
    /// Recorded runs: the exact values.
    Exact(TradingRules),
    /// Live runs: every value present and positive.
    PresentAndPositive,
}

type Hook = Box<dyn Fn() + Send + Sync>;

/// How the environment makes the adapter fail on demand. Absent for live runs, where the checks
/// that need it are skipped.
pub struct Script {
    /// The next read call of the tradable pair fails in `category`.
    pub fail_next: Box<dyn Fn(ErrorCategory) + Send + Sync>,
    /// The next read call fails in a way the adapter has no mapping for.
    pub fail_unrecognised: Hook,
    /// The exchange reports 80 % of the request budget as used, in a window that ends within a
    /// few seconds.
    pub budget_at_80: Hook,
    /// The exchange answers with a long retry-after instruction on the next request, or already
    /// has one pending.
    pub retry_after: Hook,
    /// Requests that reached the exchange so far.
    pub requests: Box<dyn Fn() -> u64 + Send + Sync>,
    /// Undo every scripted failure, budget and instruction.
    pub clear: Hook,
}

/// How the environment drives and observes the live feed.
pub struct FeedProbe {
    /// Make the exchange deliver a book update and a candle update for the tradable pair. May be
    /// called repeatedly until both arrived.
    pub emit: Hook,
    /// True once the connection behind a closed feed is gone.
    pub released: Box<dyn Fn() -> bool + Send + Sync>,
}

/// What the environment guarantees, and how to script it.
pub struct ConformanceFixture {
    /// The clock injected into the adapter.
    pub clock: Arc<dyn Clock>,
    pub tradable: Pair,
    /// A listed pair that is not tradable on spot (optional for live runs).
    pub non_tradable: Option<Pair>,
    /// A pair the exchange does not list.
    pub unlisted: Pair,
    pub interval: Interval,
    /// An interval the exchange does not offer (if any).
    pub unoffered_interval: Option<Interval>,
    pub rules: RulesExpectation,
    pub script: Option<Script>,
    pub feed: Option<FeedProbe>,
    /// How long to wait for the first book and candle events.
    pub feed_wait: StdDuration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    Pass,
    Fail(String),
    /// The environment cannot run this check (live runs without scripting).
    Skipped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceReport {
    pub results: Vec<(&'static str, CheckResult)>,
}

impl ConformanceReport {
    pub fn result(&self, id: &str) -> Option<&CheckResult> {
        self.results.iter().find(|(i, _)| *i == id).map(|(_, r)| r)
    }

    pub fn failures(&self) -> Vec<(&'static str, &str)> {
        self.results
            .iter()
            .filter_map(|(id, r)| match r {
                CheckResult::Fail(why) => Some((*id, why.as_str())),
                _ => None,
            })
            .collect()
    }

    /// Every check ran or was skipped on purpose, and none failed.
    pub fn conforms(&self) -> bool {
        self.failures().is_empty() && self.results.len() == CHECK_IDS.len()
    }

    pub fn skipped(&self) -> Vec<&'static str> {
        self.results
            .iter()
            .filter(|(_, r)| matches!(r, CheckResult::Skipped(_)))
            .map(|(id, _)| *id)
            .collect()
    }
}

impl fmt::Display for ConformanceReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (id, result) in &self.results {
            match result {
                CheckResult::Pass => writeln!(f, "{id}: pass")?,
                CheckResult::Fail(why) => writeln!(f, "{id}: FAIL: {why}")?,
                CheckResult::Skipped(why) => writeln!(f, "{id}: skipped: {why}")?,
            }
        }
        Ok(())
    }
}

type Outcome = Result<(), String>;

fn ensure(condition: bool, why: impl FnOnce() -> String) -> Outcome {
    if condition { Ok(()) } else { Err(why()) }
}

fn verdict(outcome: Outcome) -> CheckResult {
    match outcome {
        Ok(()) => CheckResult::Pass,
        Err(why) => CheckResult::Fail(why),
    }
}

/// Every error an adapter returned during the run, for `NEUT-1`.
#[derive(Default)]
struct Seen(Mutex<Vec<ExchangeError>>);

impl Seen {
    fn note<T>(&self, result: Result<T, ExchangeError>) -> Result<T, ExchangeError> {
        if let Err(e) = &result {
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(e.clone());
        }
        result
    }

    fn all(&self) -> Vec<ExchangeError> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

async fn within<T>(
    what: &str,
    limit: StdDuration,
    future: impl Future<Output = T>,
) -> Result<T, String> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| format!("{what} did not finish within {} s", limit.as_secs()))
}

/// One adapter call with a time limit; its error is noted for `NEUT-1`.
async fn call<T>(
    seen: &Seen,
    what: &str,
    future: impl Future<Output = Result<T, ExchangeError>>,
) -> Result<T, String> {
    let result = within(what, CALL_LIMIT, future).await?;
    seen.note(result).map_err(|e| failed(what, &e))
}

fn failed(what: &str, e: &ExchangeError) -> String {
    format!("{what} failed in category '{}': {}", e.category, e.message)
}

/// Run every check against `adapter`.
pub async fn run<A: ExchangeAdapter>(
    adapter: &A,
    fixture: &ConformanceFixture,
) -> ConformanceReport {
    let seen = Seen::default();
    let mut results: Vec<(&'static str, CheckResult)> = Vec::with_capacity(CHECK_IDS.len());
    let mut add = |id: &'static str, result: CheckResult| results.push((id, result));

    add("CAP-1", verdict(cap_1(adapter, fixture)));
    add("PAIR-1", verdict(pair_1(adapter, &seen).await));
    add("PAIR-2", verdict(pair_2(adapter, fixture, &seen).await));
    add("RULE-1", verdict(rule_1(adapter, fixture, &seen).await));
    add("RULE-2", verdict(rule_2(adapter, fixture, &seen).await));
    add("TIME-1", verdict(time_1(adapter, fixture, &seen).await));
    add("HIST-1", verdict(hist_1(adapter, fixture, &seen).await));
    add("HIST-2", verdict(hist_2(adapter, fixture, &seen).await));
    add("HIST-3", verdict(hist_3(adapter, fixture, &seen).await));
    add("BOOK-1", verdict(book_1(adapter, fixture, &seen).await));
    add("VOL-1", verdict(vol_1(adapter, fixture, &seen).await));
    let (live_1, live_2) = live(adapter, fixture, &seen).await;
    add("LIVE-1", verdict(live_1));
    add("LIVE-2", verdict(live_2));
    match &fixture.script {
        Some(script) => {
            add(
                "ERR-1",
                verdict(err_1(adapter, fixture, script, &seen).await),
            );
            add(
                "ERR-2",
                verdict(err_2(adapter, fixture, script, &seen).await),
            );
            add(
                "RATE-1",
                verdict(rate_1(adapter, fixture, script, &seen).await),
            );
            add(
                "RATE-2",
                verdict(rate_2(adapter, fixture, script, &seen).await),
            );
        }
        None => {
            for id in ["ERR-1", "ERR-2", "RATE-1", "RATE-2"] {
                add(
                    id,
                    CheckResult::Skipped("failures cannot be scripted here".into()),
                );
            }
        }
    }
    add("NEUT-1", verdict(neut_1(&seen)));
    ConformanceReport { results }
}

fn cap_1(adapter: &impl ExchangeAdapter, fixture: &ConformanceFixture) -> Outcome {
    let caps = adapter.capabilities();
    ensure(!caps.intervals.is_empty(), || {
        "no interval is offered".into()
    })?;
    if let Some(bad) = caps.intervals.iter().find(|i| !Interval::ALL.contains(i)) {
        return Err(format!("interval {bad} is outside the product set"));
    }
    ensure(caps.intervals.contains(&fixture.interval), || {
        format!("the fixture interval {} is not offered", fixture.interval)
    })?;
    if let Some(unoffered) = fixture.unoffered_interval {
        ensure(!caps.intervals.contains(&unoffered), || {
            format!("interval {unoffered} is listed but the environment does not offer it")
        })?;
    }
    // `realtime` and `test_environment` are plain booleans, so declaring them is structural; the
    // order and stop capabilities are `NotYetProvided` by type.
    Ok(())
}

fn is_canonical(pair: &Pair) -> bool {
    let text = pair.to_string();
    let mut sides = text.split('/');
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    matches!((sides.next(), sides.next(), sides.next()), (Some(b), Some(q), None) if valid(b) && valid(q))
}

async fn listings(adapter: &impl ExchangeAdapter, seen: &Seen) -> Result<Vec<PairListing>, String> {
    call(seen, "list_pairs", adapter.list_pairs()).await
}

async fn pair_1(adapter: &impl ExchangeAdapter, seen: &Seen) -> Outcome {
    let listed = listings(adapter, seen).await?;
    ensure(!listed.is_empty(), || "the pair list is empty".into())?;
    let mut unique = HashSet::new();
    for l in &listed {
        ensure(is_canonical(&l.pair), || {
            format!("pair '{}' is not in BASE/QUOTE form", l.pair)
        })?;
        ensure(unique.insert(l.pair.clone()), || {
            format!("pair '{}' is listed twice", l.pair)
        })?;
    }
    Ok(())
}

async fn pair_2(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let listed = listings(adapter, seen).await?;
    let find = |p: &Pair| listed.iter().find(|l| &l.pair == p);
    match find(&fixture.tradable) {
        Some(l) if l.tradable_spot => {}
        Some(_) => return Err(format!("'{}' is listed as not tradable", fixture.tradable)),
        None => return Err(format!("'{}' is not listed", fixture.tradable)),
    }
    if let Some(pair) = &fixture.non_tradable {
        match find(pair) {
            Some(l) if !l.tradable_spot => {}
            Some(_) => return Err(format!("'{pair}' is listed as tradable")),
            None => return Err(format!("'{pair}' is not listed")),
        }
    }
    Ok(())
}

async fn rules_of(
    adapter: &impl ExchangeAdapter,
    pair: &Pair,
    seen: &Seen,
) -> Result<TradingRules, String> {
    call(seen, "trading_rules", adapter.trading_rules(pair)).await
}

fn positive(name: &str, value: Decimal) -> Outcome {
    ensure(value > Decimal::ZERO, || {
        format!("{name} is not positive ({value})")
    })
}

async fn rule_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let rules = rules_of(adapter, &fixture.tradable, seen).await?;
    positive("TradingRules.price_increment", rules.price_increment)?;
    positive("TradingRules.quantity_increment", rules.quantity_increment)?;
    positive("TradingRules.min_order_size", rules.min_order_size)?;
    positive("TradingRules.max_order_size", rules.max_order_size)?;
    ensure(rules.min_order_size <= rules.max_order_size, || {
        format!(
            "TradingRules.min_order_size {} exceeds TradingRules.max_order_size {}",
            rules.min_order_size, rules.max_order_size
        )
    })?;
    ensure(rules.min_order_value >= Decimal::ZERO, || {
        format!(
            "TradingRules.min_order_value is negative ({})",
            rules.min_order_value
        )
    })?;
    ensure(rules.fees.source == FeeSource::ExchangeDefaultTier, || {
        format!("FeeSchedule.source is '{}'", rules.fees.source.as_str())
    })?;
    let fee_ok = |f: Decimal| f >= Decimal::ZERO && f < Decimal::ONE;
    ensure(fee_ok(rules.fees.maker) && fee_ok(rules.fees.taker), || {
        "a fee is not a fraction between 0 and 1".into()
    })?;
    ensure(rules.pair == fixture.tradable, || {
        format!("rules are for '{}', not '{}'", rules.pair, fixture.tradable)
    })?;
    if let RulesExpectation::Exact(expected) = &fixture.rules {
        let pairs = [
            (
                "TradingRules.price_increment",
                rules.price_increment,
                expected.price_increment,
            ),
            (
                "TradingRules.quantity_increment",
                rules.quantity_increment,
                expected.quantity_increment,
            ),
            (
                "TradingRules.min_order_size",
                rules.min_order_size,
                expected.min_order_size,
            ),
            (
                "TradingRules.max_order_size",
                rules.max_order_size,
                expected.max_order_size,
            ),
            (
                "TradingRules.min_order_value",
                rules.min_order_value,
                expected.min_order_value,
            ),
            ("FeeSchedule.maker", rules.fees.maker, expected.fees.maker),
            ("FeeSchedule.taker", rules.fees.taker, expected.fees.taker),
        ];
        for (name, got, want) in pairs {
            ensure(got == want, || format!("{name} is {got}, expected {want}"))?;
        }
        ensure(rules.fees.source == expected.fees.source, || {
            "FeeSchedule.source differs from the expected one".into()
        })?;
    }
    Ok(())
}

async fn rule_2(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let result = within(
        "trading_rules",
        CALL_LIMIT,
        adapter.trading_rules(&fixture.unlisted),
    )
    .await?;
    match seen.note(result) {
        Ok(_) => Err(format!(
            "rules were returned for unlisted pair '{}'",
            fixture.unlisted
        )),
        Err(e) => ensure(
            e.category == ErrorCategory::RejectedByRule
                && e.reason == Some(ErrorReason::PairNotTrading),
            || {
                format!(
                    "unlisted pair gave '{}' / {:?}, not rejected by rule / pair not trading",
                    e.category, e.reason
                )
            },
        ),
    }
}

async fn time_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let t = call(seen, "exchange_time", adapter.exchange_time()).await?;
    ensure(t.sent_at <= t.received_at, || {
        "the request was received before it was sent".into()
    })?;
    let off = (t.exchange_time - fixture.clock.now()).abs();
    ensure(off <= Duration::hours(1), || {
        format!(
            "the exchange time is {} s from the injected clock",
            off.whole_seconds()
        )
    })
}

async fn candles_of(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    range: CandleRange,
    seen: &Seen,
) -> Result<Vec<Candle>, String> {
    let page = call(
        seen,
        "candles",
        adapter.candles(&fixture.tradable, fixture.interval, range),
    )
    .await?;
    Ok(page.candles)
}

fn span(interval: Interval) -> Duration {
    Duration::seconds(interval.duration().as_secs() as i64)
}

fn aligned(c: &Candle, interval: Interval) -> bool {
    let since_epoch = (c.open_time - time::OffsetDateTime::UNIX_EPOCH).whole_seconds();
    since_epoch.rem_euclid(span(interval).whole_seconds()) == 0
        && c.close_time == c.open_time + span(interval)
}

async fn hist_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let candles = candles_of(
        adapter,
        fixture,
        CandleRange::Latest {
            count: HISTORY_COUNT,
        },
        seen,
    )
    .await?;
    ensure(!candles.is_empty(), || "no candle was returned".into())?;
    ensure(candles.len() <= HISTORY_COUNT as usize, || {
        format!("{} candles for a request of {HISTORY_COUNT}", candles.len())
    })?;
    for pair in candles.windows(2) {
        ensure(pair[0].open_time < pair[1].open_time, || {
            "Candle.open_time does not strictly increase".into()
        })?;
    }
    for c in &candles {
        ensure(aligned(c, fixture.interval), || {
            format!(
                "candle opening {} is not aligned to {} (Candle.open_time, Candle.close_time)",
                c.open_time, fixture.interval
            )
        })?;
    }
    let open: Vec<usize> = candles
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.closed)
        .map(|(i, _)| i)
        .collect();
    ensure(
        open.is_empty() || (open.len() == 1 && open[0] == candles.len() - 1),
        || "a candle that is not closed is not the single last one".into(),
    )
}

async fn hist_2(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let latest = candles_of(
        adapter,
        fixture,
        CandleRange::Latest {
            count: HISTORY_COUNT,
        },
        seen,
    )
    .await?;
    ensure(latest.len() > 2 * PAGE as usize, || {
        "too little history to page".into()
    })?;
    let start = latest[latest.len() / 2].open_time;
    let first = candles_of(
        adapter,
        fixture,
        CandleRange::From { start, count: PAGE },
        seen,
    )
    .await?;
    ensure(!first.is_empty(), || "the first page is empty".into())?;
    ensure(first[0].open_time >= start, || {
        "the first page starts before the requested start".into()
    })?;
    let next_start = first[first.len() - 1].open_time + span(fixture.interval);
    let second = candles_of(
        adapter,
        fixture,
        CandleRange::From {
            start: next_start,
            count: PAGE,
        },
        seen,
    )
    .await?;
    ensure(!second.is_empty(), || "the second page is empty".into())?;
    ensure(second[0].open_time >= next_start, || {
        "the second page starts before the requested start".into()
    })?;
    let mut opens = HashSet::new();
    for c in first.iter().chain(&second) {
        ensure(opens.insert(c.open_time), || {
            format!("candle opening {} appears on both pages", c.open_time)
        })?;
    }
    Ok(())
}

async fn hist_3(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let candles = candles_of(
        adapter,
        fixture,
        CandleRange::Latest {
            count: HISTORY_COUNT,
        },
        seen,
    )
    .await?;
    for c in candles {
        let at = c.open_time;
        Candle::new(RawCandle {
            interval: c.interval,
            open_time: c.open_time,
            close_time: c.close_time,
            open: c.open,
            high: c.high,
            low: c.low,
            close: c.close,
            volume: c.volume,
            closed: c.closed,
        })
        .map_err(|e| format!("candle opening {at} breaks the candle rules: {}", e.message))?;
    }
    Ok(())
}

async fn book_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let book: BookTop = call(seen, "book_top", adapter.book_top(&fixture.tradable)).await?;
    ensure(book.bid > Decimal::ZERO && book.ask > Decimal::ZERO, || {
        "a book price is not positive".into()
    })?;
    ensure(book.bid < book.ask, || {
        format!("bid {} is not below ask {}", book.bid, book.ask)
    })
}

async fn vol_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Outcome {
    let v = call(seen, "volume_24h", adapter.volume_24h(&fixture.tradable)).await?;
    ensure(v.last_24h >= Decimal::ZERO, || {
        format!("24 h volume is negative ({})", v.last_24h)
    })
}

/// `LIVE-1` and `LIVE-2` share one subscription.
async fn live(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> (Outcome, Outcome) {
    let subscribed = within(
        "subscribe",
        CALL_LIMIT,
        adapter.subscribe(&fixture.tradable, &[fixture.interval]),
    )
    .await
    .map(|r| seen.note(r));
    if !adapter.capabilities().realtime {
        let live_1 = match subscribed {
            Ok(Err(e)) if e.category == ErrorCategory::TemporarilyUnavailable => Ok(()),
            Ok(Err(e)) => Err(format!(
                "without real-time data subscribe gave '{}'",
                e.category
            )),
            Ok(Ok(_)) => Err("without real-time data subscribe returned a feed".into()),
            Err(why) => Err(why),
        };
        return (live_1, Ok(()));
    }
    let mut feed = match subscribed {
        Ok(Ok(feed)) => feed,
        Ok(Err(e)) => {
            let why = failed("subscribe", &e);
            return (Err(why.clone()), Err(why));
        }
        Err(why) => return (Err(why.clone()), Err(why)),
    };

    let (mut book, mut candle) = (false, false);
    let deadline = tokio::time::Instant::now() + fixture.feed_wait;
    while !(book && candle) && tokio::time::Instant::now() < deadline {
        if let Some(probe) = &fixture.feed {
            (probe.emit)();
        }
        let step = StdDuration::from_millis(100);
        if let Ok(Some(event)) = tokio::time::timeout(step, feed.recv()).await {
            match event {
                MarketEvent::Book(_) => book = true,
                MarketEvent::Candle(_) => candle = true,
                _ => {}
            }
        }
    }
    let live_1 = ensure(book && candle, || {
        format!(
            "within {} s the feed delivered {}{}",
            fixture.feed_wait.as_secs(),
            if book {
                "a book update"
            } else {
                "no book update"
            },
            if candle {
                " and a candle"
            } else {
                " and no candle"
            }
        )
    });

    feed.close();
    let drained = tokio::time::timeout(StdDuration::from_secs(5), async {
        while feed.recv().await.is_some() {}
    })
    .await;
    let live_2 = match (drained, &fixture.feed) {
        (Err(_), _) => Err("events kept arriving after the feed was closed".to_owned()),
        (Ok(()), None) => Ok(()),
        (Ok(()), Some(probe)) => {
            let end = tokio::time::Instant::now() + StdDuration::from_secs(5);
            while !(probe.released)() && tokio::time::Instant::now() < end {
                tokio::time::sleep(StdDuration::from_millis(50)).await;
            }
            ensure((probe.released)(), || {
                "the connection was not released after close".into()
            })
        }
    };
    (live_1, live_2)
}

async fn book_failure(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    seen: &Seen,
) -> Result<ExchangeError, String> {
    let result = within("book_top", CALL_LIMIT, adapter.book_top(&fixture.tradable)).await?;
    match seen.note(result) {
        Ok(_) => Err("the scripted failure did not happen".into()),
        Err(e) => Ok(e),
    }
}

async fn err_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    script: &Script,
    seen: &Seen,
) -> Outcome {
    for category in ErrorCategory::ALL {
        (script.clear)();
        (script.fail_next)(category);
        let e = book_failure(adapter, fixture, seen).await?;
        (script.clear)();
        ensure(e.category == category, || {
            format!("a '{category}' failure surfaced as '{}'", e.category)
        })?;
    }
    Ok(())
}

async fn err_2(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    script: &Script,
    seen: &Seen,
) -> Outcome {
    (script.clear)();
    (script.fail_unrecognised)();
    let e = book_failure(adapter, fixture, seen).await?;
    (script.clear)();
    ensure(e.category == ErrorCategory::TemporarilyUnavailable, || {
        format!("an unrecognised failure surfaced as '{}'", e.category)
    })
}

async fn rate_1(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    script: &Script,
    seen: &Seen,
) -> Outcome {
    (script.clear)();
    (script.budget_at_80)();
    // This answer is the one that tells the adapter the budget is at 80 %.
    call(
        seen,
        "the call that reported the budget",
        adapter.book_top(&fixture.tradable),
    )
    .await?;
    let mut paused = adapter.health().rate_limited_until.is_some();
    let mut next = Box::pin(adapter.book_top(&fixture.tradable));
    let outcome = tokio::time::timeout(CALL_LIMIT, async {
        loop {
            tokio::select! {
                result = &mut next => break result,
                () = tokio::time::sleep(StdDuration::from_millis(25)) => {
                    paused |= adapter.health().rate_limited_until.is_some();
                }
            }
        }
    })
    .await;
    paused |= adapter.health().rate_limited_until.is_some();
    (script.clear)();
    let result = outcome.map_err(|_| "the delayed request never finished".to_owned())?;
    seen.note(result).map_err(|e| {
        format!(
            "with the budget at 80 % the next request failed as '{}'",
            e.category
        )
    })?;
    ensure(paused, || {
        "health().rate_limited_until was never set at 80 % of the budget".into()
    })
}

async fn rate_2(
    adapter: &impl ExchangeAdapter,
    fixture: &ConformanceFixture,
    script: &Script,
    seen: &Seen,
) -> Outcome {
    (script.clear)();
    (script.retry_after)();
    let first = book_failure(adapter, fixture, seen).await?;
    ensure(first.category == ErrorCategory::RateLimited, || {
        format!("a retry-after instruction surfaced as '{}'", first.category)
    })?;
    let before = (script.requests)();
    let second = book_failure(adapter, fixture, seen).await;
    let after = (script.requests)();
    (script.clear)();
    let second = second.map_err(|_| "a request was sent during the retry-after wait".to_owned())?;
    ensure(after == before, || {
        format!(
            "{} request(s) reached the exchange during the retry-after wait",
            after - before
        )
    })?;
    ensure(second.category == ErrorCategory::RateLimited, || {
        format!("during the wait the call failed as '{}'", second.category)
    })
}

/// A word that looks like an exchange symbol: 6 or more upper-case letters and digits.
fn looks_like_symbol(word: &str) -> bool {
    word.len() >= 6
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_uppercase())
}

/// A sign followed by four digits.
fn has_numeric_code(message: &str) -> bool {
    let bytes = message.as_bytes();
    (0..bytes.len()).any(|i| {
        bytes[i] == b'-'
            && bytes
                .get(i + 1..i + 5)
                .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    })
}

fn leak_in(message: &str) -> Option<&'static str> {
    let lower = message.to_ascii_lowercase();
    if lower.contains("://") || lower.contains("www.") || lower.contains("/api") {
        return Some("a URL");
    }
    if message
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(looks_like_symbol)
    {
        return Some("an exchange symbol");
    }
    has_numeric_code(message).then_some("a numeric code")
}

fn neut_1(seen: &Seen) -> Outcome {
    for e in seen.all() {
        if let Some(what) = leak_in(&e.message) {
            return Err(format!("an error message contains {what}: '{}'", e.message));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_messages_pass_and_leaky_ones_do_not() {
        assert_eq!(leak_in("the exchange is limiting requests"), None);
        assert_eq!(leak_in("pair BTC/USDT is not trading"), None);
        assert_eq!(leak_in("candle count must be between 1 and 1000"), None);
        assert_eq!(leak_in("see https://example.test/x"), Some("a URL"));
        assert_eq!(
            leak_in(&format!("unknown symbol {}{}", "BTC", "USDT")),
            Some("an exchange symbol")
        );
        assert_eq!(
            leak_in(&format!("error -{} returned", 1121)),
            Some("a numeric code")
        );
    }

    #[test]
    fn canonical_pairs_are_base_slash_quote_only() {
        assert!(is_canonical(&"BTC/USDT".parse().unwrap()));
    }

    #[test]
    fn a_report_conforms_only_when_every_check_ran_and_none_failed() {
        let results: Vec<_> = CHECK_IDS
            .iter()
            .map(|id| (*id, CheckResult::Pass))
            .collect();
        let mut report = ConformanceReport { results };
        assert!(report.conforms());
        report.results[3].1 = CheckResult::Fail("x".into());
        assert!(!report.conforms());
        assert_eq!(report.failures(), vec![("RULE-1", "x")]);
        report.results.pop();
        report.results[3].1 = CheckResult::Skipped("live".into());
        assert!(!report.conforms(), "a missing check is not a pass");
        assert_eq!(report.skipped(), vec!["RULE-1"]);
    }
}
