//! In-process, scriptable exchange for hermetic tests (FR-030). Always compiled so integration
//! tests and the conformance suite can use it. It reads time only from its injected clock.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime};

use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
use crate::exchange::ExchangeAdapter;
use crate::exchange::error::{AdapterHealth, ErrorCategory, ExchangeError};
use crate::exchange::types::{
    BookTop, Candle, CandlePage, CandleRange, Capabilities, ExchangeTime, FeedSender, LiveFeed,
    MarketEvent, NotYetProvided, PairListing, RecentVolume, TradingRules,
};

/// Largest `count` accepted by [`ExchangeAdapter::candles`], as on Binance.
pub const PAGE_LIMIT: u32 = 1_000;

/// One adapter method, used to script errors and to count calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Call {
    ListPairs,
    TradingRules,
    PairTrading,
    ExchangeTime,
    Candles,
    BookTop,
    Volume24h,
    Subscribe,
}

/// Simulated request budget: every call consumes `cost`; at 80 % of `limit` the exchange is
/// treated as paused until the window ends, and a call beyond `limit` fails as rate limited.
#[derive(Debug, Clone, Copy)]
struct Budget {
    limit: u32,
    cost: u32,
    window: Duration,
    window_start: OffsetDateTime,
    used: u32,
}

impl Budget {
    fn reset_if_over(&mut self, now: OffsetDateTime) {
        if now >= self.window_start + self.window {
            self.window_start = now;
            self.used = 0;
        }
    }

    fn pause_until(&self) -> Option<OffsetDateTime> {
        (u64::from(self.used) * 10 >= u64::from(self.limit) * 8)
            .then_some(self.window_start + self.window)
    }
}

#[derive(Debug)]
struct State {
    listings: Vec<PairListing>,
    rules: HashMap<Pair, TradingRules>,
    history: HashMap<(Pair, Interval), Vec<Candle>>,
    book: HashMap<Pair, BookTop>,
    volume: HashMap<Pair, RecentVolume>,
    exchange_offset: Duration,
    errors: HashMap<Call, VecDeque<ExchangeError>>,
    budget: Option<Budget>,
    /// No request is accepted before this instant (a retry-after instruction).
    retry_after: Option<OffsetDateTime>,
    reachable: bool,
    feed: Option<FeedSender>,
    calls: Vec<Call>,
}

pub struct FakeExchange {
    clock: Arc<dyn Clock>,
    capabilities: Capabilities,
    state: Mutex<State>,
}

impl std::fmt::Debug for FakeExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeExchange").finish_non_exhaustive()
    }
}

impl FakeExchange {
    /// Offers every product interval, real-time data, no pairs, and exchange time equal to the
    /// injected clock.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            capabilities: Capabilities {
                exchange: Exchange::Binance,
                intervals: Interval::ALL.into_iter().collect(),
                realtime: true,
                test_environment: true,
                order_types: NotYetProvided,
                stop_semantics: NotYetProvided,
            },
            state: Mutex::new(State {
                listings: Vec::new(),
                rules: HashMap::new(),
                history: HashMap::new(),
                book: HashMap::new(),
                volume: HashMap::new(),
                exchange_offset: Duration::ZERO,
                errors: HashMap::new(),
                budget: None,
                retry_after: None,
                reachable: true,
                feed: None,
                calls: Vec::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- scripting knobs -------------------------------------------------------------------

    /// List `pair`, tradable on spot or not. Re-adding replaces the listing.
    pub fn add_pair(&self, pair: &Pair, tradable_spot: bool) {
        let mut s = self.state();
        s.listings.retain(|l| &l.pair != pair);
        s.listings.push(PairListing {
            pair: pair.clone(),
            tradable_spot,
        });
    }

    /// Change whether an already listed pair is trading (what `pair_trading` reports).
    pub fn set_pair_trading(&self, pair: &Pair, tradable_spot: bool) {
        self.add_pair(pair, tradable_spot);
    }

    pub fn set_rules(&self, rules: TradingRules) {
        self.state().rules.insert(rules.pair.clone(), rules);
    }

    /// Offer only these intervals. Capabilities are fixed once the fake is shared.
    #[must_use]
    pub fn with_intervals(mut self, intervals: impl IntoIterator<Item = Interval>) -> Self {
        self.capabilities.intervals = intervals.into_iter().collect::<BTreeSet<_>>();
        self
    }

    /// `false` makes `subscribe` fail so the engine polls from the start.
    #[must_use]
    pub fn with_realtime(mut self, realtime: bool) -> Self {
        self.capabilities.realtime = realtime;
        self
    }

    /// Exchange time is the injected clock plus `offset`.
    pub fn set_exchange_offset(&self, offset: Duration) {
        self.state().exchange_offset = offset;
    }

    /// Replace the history for a series. Candles are kept ordered by open time.
    pub fn set_history(&self, pair: &Pair, interval: Interval, mut candles: Vec<Candle>) {
        candles.sort_by_key(|c| c.open_time);
        self.state()
            .history
            .insert((pair.clone(), interval), candles);
    }

    /// Append a candle (or replace the one with the same open time): the series forms a new one.
    pub fn push_candle(&self, pair: &Pair, candle: Candle) {
        let mut s = self.state();
        let series = s
            .history
            .entry((pair.clone(), candle.interval))
            .or_default();
        match series.iter().position(|c| c.open_time == candle.open_time) {
            Some(i) => series[i] = candle,
            None => {
                series.push(candle);
                series.sort_by_key(|c| c.open_time);
            }
        }
    }

    /// Remove the newest candle of a series.
    pub fn drop_last_candle(&self, pair: &Pair, interval: Interval) -> Option<Candle> {
        self.state()
            .history
            .get_mut(&(pair.clone(), interval))
            .and_then(Vec::pop)
    }

    pub fn set_book(&self, pair: &Pair, bid: Decimal, ask: Decimal) -> Result<(), ExchangeError> {
        let top = BookTop::new(bid, ask, self.clock.now())?;
        self.state().book.insert(pair.clone(), top);
        Ok(())
    }

    pub fn set_volume(&self, pair: &Pair, current_candle: Decimal, last_24h: Decimal) {
        let received_at = self.clock.now();
        self.state().volume.insert(
            pair.clone(),
            RecentVolume {
                current_candle,
                last_24h,
                received_at,
            },
        );
    }

    /// The next `times` calls of `call` fail with `error` (queued; each call consumes one).
    pub fn inject_error(&self, call: Call, error: ExchangeError, times: usize) {
        let mut s = self.state();
        let queue = s.errors.entry(call).or_default();
        for _ in 0..times {
            queue.push_back(error.clone());
        }
    }

    pub fn clear_errors(&self) {
        self.state().errors.clear();
    }

    /// Simulate the request budget: every call costs `cost` out of `limit` per `window`.
    pub fn set_budget(&self, limit: u32, cost: u32, window: Duration) {
        self.state().budget = Some(Budget {
            limit,
            cost,
            window,
            window_start: self.clock.now(),
            used: 0,
        });
    }

    /// Like [`FakeExchange::set_budget`] with `used` already consumed in the current window.
    pub fn set_budget_used(&self, limit: u32, used: u32, window: Duration) {
        self.set_budget(limit, 1, window);
        if let Some(b) = self.state().budget.as_mut() {
            b.used = used;
        }
    }

    /// Stop simulating a request budget.
    pub fn clear_budget(&self) {
        self.state().budget = None;
    }

    /// Instruct callers to wait `seconds`: until then every call fails as rate limited and is not
    /// counted as a request that reached the exchange.
    pub fn set_retry_after(&self, seconds: i64) {
        self.state().retry_after = Some(self.clock.now() + Duration::seconds(seconds));
    }

    pub fn clear_retry_after(&self) {
        self.state().retry_after = None;
    }

    /// Calls that reached the exchange.
    pub fn request_count(&self) -> usize {
        self.state().calls.len()
    }

    pub fn set_reachable(&self, reachable: bool) {
        self.state().reachable = reachable;
    }

    /// Push an event into the live subscription. `false` when nobody is subscribed or the
    /// subscriber closed the feed.
    pub fn inject_event(&self, event: MarketEvent) -> bool {
        self.state()
            .feed
            .as_ref()
            .is_some_and(|tx| tx.try_send(event))
    }

    /// True when the current subscription was closed or dropped by its owner.
    pub fn feed_closed(&self) -> bool {
        self.state().feed.as_mut().is_none_or(FeedSender::is_closed)
    }

    // ---- observation -----------------------------------------------------------------------

    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    pub fn call_count(&self, call: Call) -> usize {
        self.state().calls.iter().filter(|c| **c == call).count()
    }

    // ---- shared call prologue --------------------------------------------------------------

    /// Record the call, then apply reachability, scripted errors, and the request budget.
    fn enter(&self, call: Call) -> Result<(), ExchangeError> {
        let now = self.clock.now();
        let mut s = self.state();
        if s.retry_after.is_some_and(|until| now < until) {
            return Err(ExchangeError::new(
                ErrorCategory::RateLimited,
                "the exchange asked for a pause before the next request",
            ));
        }
        s.calls.push(call);
        if !s.reachable {
            return Err(ExchangeError::unreachable("the exchange cannot be reached"));
        }
        if let Some(e) = s.errors.get_mut(&call).and_then(VecDeque::pop_front) {
            return Err(e);
        }
        if let Some(b) = s.budget.as_mut() {
            b.reset_if_over(now);
            b.used = b.used.saturating_add(b.cost);
            if b.used > b.limit {
                return Err(ExchangeError::new(
                    ErrorCategory::RateLimited,
                    "the request budget is used up",
                ));
            }
        }
        Ok(())
    }

    fn exchange_now(&self) -> OffsetDateTime {
        let offset = self.state().exchange_offset;
        self.clock.now() + offset
    }
}

impl ExchangeAdapter for FakeExchange {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn list_pairs(&self) -> Result<Vec<PairListing>, ExchangeError> {
        self.enter(Call::ListPairs)?;
        Ok(self.state().listings.clone())
    }

    async fn trading_rules(&self, pair: &Pair) -> Result<TradingRules, ExchangeError> {
        self.enter(Call::TradingRules)?;
        let s = self.state();
        match s.rules.get(pair) {
            Some(r) => Ok(r.clone()),
            None => Err(unknown_pair(&s, pair)),
        }
    }

    async fn pair_trading(&self, pair: &Pair) -> Result<bool, ExchangeError> {
        self.enter(Call::PairTrading)?;
        let s = self.state();
        s.listings
            .iter()
            .find(|l| &l.pair == pair)
            .map(|l| l.tradable_spot)
            .ok_or_else(|| unknown_pair(&s, pair))
    }

    async fn exchange_time(&self) -> Result<ExchangeTime, ExchangeError> {
        let sent_at = self.clock.now();
        self.enter(Call::ExchangeTime)?;
        let exchange_time = self.exchange_now();
        Ok(ExchangeTime {
            exchange_time,
            sent_at,
            received_at: self.clock.now(),
        })
    }

    async fn candles(
        &self,
        pair: &Pair,
        interval: Interval,
        range: CandleRange,
    ) -> Result<CandlePage, ExchangeError> {
        self.enter(Call::Candles)?;
        let count = range.count();
        if count == 0 || count > PAGE_LIMIT {
            return Err(ExchangeError::new(
                ErrorCategory::RejectedByRule,
                format!("candle count must be between 1 and {PAGE_LIMIT}"),
            ));
        }
        let exchange_now = self.exchange_now();
        let s = self.state();
        if !self.capabilities.intervals.contains(&interval) {
            return Err(ExchangeError::new(
                ErrorCategory::RejectedByRule,
                format!("interval {interval} is not offered"),
            )
            .with_reason(crate::exchange::error::ErrorReason::InvalidInterval));
        }
        if !s.listings.iter().any(|l| &l.pair == pair) {
            return Err(unknown_pair(&s, pair));
        }
        let all: &[Candle] = s
            .history
            .get(&(pair.clone(), interval))
            .map_or(&[], Vec::as_slice);
        let picked: Vec<&Candle> = match range {
            CandleRange::Latest { count } => {
                let skip = all.len().saturating_sub(count as usize);
                all[skip..].iter().collect()
            }
            CandleRange::From { start, count } => all
                .iter()
                .filter(|c| c.open_time >= start)
                .take(count as usize)
                .collect(),
        };
        let candles = picked
            .into_iter()
            .map(|c| Candle {
                closed: c.close_time <= exchange_now,
                ..c.clone()
            })
            .collect();
        Ok(CandlePage {
            candles,
            exchange_now,
        })
    }

    async fn book_top(&self, pair: &Pair) -> Result<BookTop, ExchangeError> {
        self.enter(Call::BookTop)?;
        let received_at = self.clock.now();
        let s = self.state();
        let top = s.book.get(pair).ok_or_else(|| no_data(&s, pair))?;
        Ok(BookTop {
            received_at,
            ..top.clone()
        })
    }

    async fn volume_24h(&self, pair: &Pair) -> Result<RecentVolume, ExchangeError> {
        self.enter(Call::Volume24h)?;
        let received_at = self.clock.now();
        let s = self.state();
        let v = s.volume.get(pair).ok_or_else(|| no_data(&s, pair))?;
        Ok(RecentVolume {
            received_at,
            ..v.clone()
        })
    }

    async fn subscribe(
        &self,
        pair: &Pair,
        _intervals: &[Interval],
    ) -> Result<LiveFeed, ExchangeError> {
        self.enter(Call::Subscribe)?;
        let mut s = self.state();
        if !self.capabilities.realtime {
            return Err(ExchangeError::new(
                ErrorCategory::TemporarilyUnavailable,
                "the exchange has no real-time data",
            ));
        }
        if !s.listings.iter().any(|l| &l.pair == pair) {
            return Err(unknown_pair(&s, pair));
        }
        let (feed, sender) = LiveFeed::channel(256);
        s.feed = Some(sender);
        Ok(feed)
    }

    fn health(&self) -> AdapterHealth {
        let now = self.clock.now();
        let mut s = self.state();
        let reachable = s.reachable;
        match s.budget.as_mut() {
            Some(b) => {
                b.reset_if_over(now);
                AdapterHealth {
                    reachable,
                    rate_limited_until: b.pause_until(),
                    weight_used: b.used,
                    weight_limit: b.limit,
                }
            }
            None => AdapterHealth {
                reachable,
                ..AdapterHealth::idle(0)
            },
        }
    }
}

fn unknown_pair(s: &State, pair: &Pair) -> ExchangeError {
    match s.listings.iter().find(|l| &l.pair == pair) {
        Some(l) if !l.tradable_spot => {
            ExchangeError::pair_not_trading(format!("pair {pair} is not trading"))
        }
        _ => ExchangeError::pair_not_trading(format!("pair {pair} is not listed")),
    }
}

fn no_data(s: &State, pair: &Pair) -> ExchangeError {
    if s.listings
        .iter()
        .any(|l| &l.pair == pair && !l.tradable_spot)
    {
        return ExchangeError::pair_not_trading(format!("pair {pair} is not trading"));
    }
    ExchangeError::new(
        ErrorCategory::TemporarilyUnavailable,
        "no data is available yet",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::exchange::error::ErrorReason;
    use crate::exchange::types::{FeeSchedule, FeeSource, RawCandle};
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 16:30:00 UTC);

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn btc() -> Pair {
        "BTC/USDT".parse().unwrap()
    }

    fn setup() -> (Arc<ManualClock>, FakeExchange) {
        let clock = Arc::new(ManualClock::new(T0));
        let fake = FakeExchange::new(clock.clone());
        fake.add_pair(&btc(), true);
        (clock, fake)
    }

    fn candle(open_time: OffsetDateTime) -> Candle {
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

    /// Hourly candles opening at 10:00, 11:00, ... 16:00 (the last one is still forming at T0).
    fn history() -> Vec<Candle> {
        (0..7)
            .map(|h| candle(datetime!(2026-12-20 10:00:00 UTC) + Duration::hours(h)))
            .collect()
    }

    fn rules(pair: &Pair) -> TradingRules {
        TradingRules {
            pair: pair.clone(),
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
            fetched_at: T0,
        }
    }

    #[tokio::test]
    async fn lists_tradable_and_listed_but_not_tradable_pairs() {
        let (_c, fake) = setup();
        let xyz: Pair = "XYZ/USDT".parse().unwrap();
        fake.add_pair(&xyz, false);
        let listed = fake.list_pairs().await.unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|l| l.pair == btc() && l.tradable_spot));
        assert!(listed.iter().any(|l| l.pair == xyz && !l.tradable_spot));
        assert!(fake.pair_trading(&btc()).await.unwrap());
        assert!(!fake.pair_trading(&xyz).await.unwrap());
        let unknown: Pair = "NOPE/USDT".parse().unwrap();
        let e = fake.pair_trading(&unknown).await.unwrap_err();
        assert_eq!(e.category, ErrorCategory::RejectedByRule);
        assert_eq!(e.reason, Some(ErrorReason::PairNotTrading));
    }

    #[tokio::test]
    async fn a_pair_that_stops_trading_is_reported_with_the_pair_not_trading_reason() {
        let (_c, fake) = setup();
        fake.set_rules(rules(&btc()));
        fake.set_pair_trading(&btc(), false);
        assert!(!fake.pair_trading(&btc()).await.unwrap());
        let e = fake.trading_rules(&btc()).await;
        // rules stay readable for a listed pair; only the status flips
        assert!(e.is_ok());
        let e = fake
            .candles(&btc(), Interval::H1, CandleRange::Latest { count: 1 })
            .await;
        assert!(e.is_ok());
        let e = fake.book_top(&btc()).await.unwrap_err();
        assert_eq!(e.reason, Some(ErrorReason::PairNotTrading));
        assert_eq!(e.category, ErrorCategory::RejectedByRule);
    }

    #[tokio::test]
    async fn serves_scripted_rules_and_capabilities() {
        let (_c, fake) = setup();
        let fake = fake
            .with_intervals([Interval::M5, Interval::H1])
            .with_realtime(false);
        fake.set_rules(rules(&btc()));
        assert_eq!(fake.trading_rules(&btc()).await.unwrap(), rules(&btc()));
        let caps = fake.capabilities();
        assert_eq!(caps.intervals, BTreeSet::from([Interval::M5, Interval::H1]));
        assert!(!caps.realtime);
        assert_eq!(caps.exchange, Exchange::Binance);
        // an interval that is not offered is refused
        let e = fake
            .candles(&btc(), Interval::H4, CandleRange::Latest { count: 1 })
            .await
            .unwrap_err();
        assert_eq!(e.reason, Some(ErrorReason::InvalidInterval));
    }

    #[tokio::test]
    async fn exchange_time_is_the_injected_clock_plus_the_offset() {
        let (clock, fake) = setup();
        fake.set_exchange_offset(Duration::milliseconds(1500));
        let t = fake.exchange_time().await.unwrap();
        assert_eq!(t.sent_at, T0);
        assert_eq!(t.exchange_time, T0 + Duration::milliseconds(1500));
        assert_eq!(t.received_at, T0);
        clock.advance(std::time::Duration::from_secs(60));
        let t = fake.exchange_time().await.unwrap();
        assert_eq!(
            t.exchange_time,
            T0 + Duration::seconds(61) + Duration::milliseconds(500)
        );
        fake.set_exchange_offset(Duration::seconds(-2));
        let t = fake.exchange_time().await.unwrap();
        assert_eq!(t.exchange_time, T0 + Duration::seconds(58));
    }

    #[tokio::test]
    async fn pages_history_and_marks_only_finished_candles_closed() {
        let (_c, fake) = setup();
        fake.set_history(&btc(), Interval::H1, history());
        let page = fake
            .candles(&btc(), Interval::H1, CandleRange::Latest { count: 3 })
            .await
            .unwrap();
        assert_eq!(page.exchange_now, T0);
        let opens: Vec<_> = page.candles.iter().map(|c| c.open_time.hour()).collect();
        assert_eq!(opens, [14, 15, 16]);
        let closed: Vec<_> = page.candles.iter().map(|c| c.closed).collect();
        assert_eq!(
            closed,
            [true, true, false],
            "the 16:00 candle is still forming"
        );

        let from = fake
            .candles(
                &btc(),
                Interval::H1,
                CandleRange::From {
                    start: datetime!(2026-12-20 12:00:00 UTC),
                    count: 2,
                },
            )
            .await
            .unwrap();
        let opens: Vec<_> = from.candles.iter().map(|c| c.open_time.hour()).collect();
        assert_eq!(opens, [12, 13]);
    }

    #[tokio::test]
    async fn a_new_candle_forms_and_the_last_can_be_dropped() {
        let (clock, fake) = setup();
        fake.set_history(&btc(), Interval::H1, history());
        clock.advance(std::time::Duration::from_secs(30 * 60));
        fake.push_candle(&btc(), candle(datetime!(2026-12-20 17:00:00 UTC)));
        let page = fake
            .candles(&btc(), Interval::H1, CandleRange::Latest { count: 2 })
            .await
            .unwrap();
        assert_eq!(
            page.candles.iter().map(|c| c.closed).collect::<Vec<_>>(),
            [true, false],
            "16:00 closed at 17:00; the 17:00 candle is forming"
        );
        let dropped = fake.drop_last_candle(&btc(), Interval::H1).unwrap();
        assert_eq!(dropped.open_time.hour(), 17);
        let page = fake
            .candles(&btc(), Interval::H1, CandleRange::Latest { count: 1 })
            .await
            .unwrap();
        assert_eq!(page.candles[0].open_time.hour(), 16);
    }

    #[tokio::test]
    async fn refuses_a_page_larger_than_the_limit() {
        let (_c, fake) = setup();
        let e = fake
            .candles(
                &btc(),
                Interval::H1,
                CandleRange::Latest {
                    count: PAGE_LIMIT + 1,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(e.category, ErrorCategory::RejectedByRule);
    }

    #[tokio::test]
    async fn book_and_volume_carry_the_receive_time_from_the_injected_clock() {
        let (clock, fake) = setup();
        assert_eq!(
            fake.book_top(&btc()).await.unwrap_err().category,
            ErrorCategory::TemporarilyUnavailable,
            "no book scripted yet"
        );
        fake.set_book(&btc(), dec("97012.10"), dec("97012.11"))
            .unwrap();
        fake.set_volume(&btc(), dec("12.5"), dec("18234.01"));
        clock.advance(std::time::Duration::from_secs(5));
        let b = fake.book_top(&btc()).await.unwrap();
        assert_eq!((b.bid, b.ask), (dec("97012.10"), dec("97012.11")));
        assert_eq!(b.received_at, T0 + Duration::seconds(5));
        let v = fake.volume_24h(&btc()).await.unwrap();
        assert_eq!(v.last_24h, dec("18234.01"));
        assert_eq!(v.received_at, T0 + Duration::seconds(5));
        // a crossed book cannot be scripted
        assert!(fake.set_book(&btc(), dec("2"), dec("1")).is_err());
    }

    #[tokio::test]
    async fn live_events_flow_to_the_subscriber_and_closing_is_observable() {
        let (_c, fake) = setup();
        assert!(
            !fake.inject_event(MarketEvent::Connected),
            "nobody subscribed yet"
        );
        let mut feed = fake.subscribe(&btc(), &[Interval::H1]).await.unwrap();
        assert!(fake.inject_event(MarketEvent::Connected));
        assert_eq!(feed.recv().await, Some(MarketEvent::Connected));
        let at = T0;
        assert!(fake.inject_event(MarketEvent::Disconnected { since: at }));
        assert_eq!(
            feed.recv().await,
            Some(MarketEvent::Disconnected { since: at })
        );
        assert!(!fake.feed_closed());
        feed.close();
        assert!(fake.feed_closed());
        assert!(!fake.inject_event(MarketEvent::Connected));
    }

    #[tokio::test]
    async fn subscribe_fails_without_realtime_so_the_engine_polls() {
        let clock = Arc::new(ManualClock::new(T0));
        let fake = FakeExchange::new(clock).with_realtime(false);
        fake.add_pair(&btc(), true);
        let e = fake.subscribe(&btc(), &[Interval::H1]).await.unwrap_err();
        assert_eq!(e.category, ErrorCategory::TemporarilyUnavailable);
    }

    #[tokio::test]
    async fn injected_errors_cover_all_six_categories_and_are_consumed_per_call() {
        let (_c, fake) = setup();
        for category in ErrorCategory::ALL {
            fake.inject_error(Call::ListPairs, ExchangeError::new(category, "scripted"), 1);
            let e = fake.list_pairs().await.unwrap_err();
            assert_eq!(e.category, category);
            assert_eq!(e.message, "scripted");
            // the next call succeeds again
            assert!(fake.list_pairs().await.is_ok());
        }
        // errors are per call kind and counted
        fake.inject_error(
            Call::BookTop,
            ExchangeError::new(ErrorCategory::UnknownOutcome, "x"),
            2,
        );
        assert!(fake.list_pairs().await.is_ok());
        assert!(fake.book_top(&btc()).await.is_err());
        assert!(fake.book_top(&btc()).await.is_err());
        assert_eq!(fake.call_count(Call::BookTop), 2);
        assert_eq!(
            fake.call_count(Call::ListPairs),
            13,
            "six failing + six succeeding + one more"
        );
    }

    #[tokio::test]
    async fn an_unreachable_exchange_fails_every_call_as_unreachable() {
        let (_c, fake) = setup();
        fake.set_reachable(false);
        let e = fake.exchange_time().await.unwrap_err();
        assert_eq!(e.reason, Some(ErrorReason::Unreachable));
        assert!(!fake.health().reachable);
    }

    #[tokio::test]
    async fn request_budget_pauses_at_80_percent_and_fails_beyond_the_limit() {
        let (clock, fake) = setup();
        fake.set_budget(10, 1, Duration::minutes(1));
        assert_eq!(fake.health().rate_limited_until, None);
        for _ in 0..7 {
            fake.list_pairs().await.unwrap();
        }
        assert_eq!(fake.health().rate_limited_until, None, "70 % used");
        fake.list_pairs().await.unwrap();
        let h = fake.health();
        assert_eq!((h.weight_used, h.weight_limit), (8, 10));
        assert_eq!(
            h.rate_limited_until,
            Some(T0 + Duration::minutes(1)),
            "paused at 80 % until the window ends, read from the injected clock"
        );
        fake.list_pairs().await.unwrap();
        fake.list_pairs().await.unwrap();
        let e = fake.list_pairs().await.unwrap_err();
        assert_eq!(e.category, ErrorCategory::RateLimited);

        clock.advance(std::time::Duration::from_secs(60));
        let h = fake.health();
        assert_eq!(h.rate_limited_until, None);
        assert_eq!(h.weight_used, 0);
        assert!(fake.list_pairs().await.is_ok());
    }
}
