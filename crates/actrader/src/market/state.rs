//! The pure market state machine (research M9): inputs and the time they arrive go in, actions
//! come out. It performs no I/O and reads no clock. It folds in history, rules, and live data
//! (user stories 2 and 3), reconnection and staleness (4), and the clock check (5).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use rust_decimal::Decimal;
use time::OffsetDateTime;

use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
use crate::exchange::types::{
    BookTop, Candle, CandlePage, MarketEvent, RecentVolume, TradingRules,
};
use crate::exchange::{ErrorReason, ExchangeError, ExchangeTime};
use crate::market::health::{
    self, BlockingConditions, ClockCheck, DataKind, FeedState, FreshnessSet, StaleInputs,
    StaleReason, retry_delay,
};
use crate::market::indicators::{IndicatorSet, IndicatorValue};
use crate::market::series::{CandleSeries, InsertOutcome};
use crate::market::snapshot::{
    BollingerView, BookView, ClockView, FeedStateView, FeedView, FeesView, IndicatorSetView,
    LastReceivedView, MacdView, MarketView, RulesView, SCHEMA_VERSION, StaleReasonView, StaleView,
    VolumeView, WarmUpSeriesView, WarmUpView,
};
use crate::market::warmup::WarmUp;

/// The injected clock's two readings: UTC wall time to display, and monotonic time to measure
/// ages with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub wall: OffsetDateTime,
    pub mono: Duration,
}

#[derive(Debug, Clone)]
pub enum MarketInput {
    /// A page of history for one series. Only candles that had finished at `exchange_now` count;
    /// the newest may still be forming and is dropped.
    History {
        interval: Interval,
        candles: Vec<Candle>,
        exchange_now: OffsetDateTime,
    },
    /// The result of a trading-rules refresh; a failure keeps the last good rules.
    Rules(Result<TradingRules, ExchangeError>),
    /// One event from the live feed.
    Event(MarketEvent),
    /// The answer to a bid/ask request (a poll or the quiet-market probe).
    PollBook(Result<BookTop, ExchangeError>),
    /// The answer to a request for the newest candles of one series.
    PollCandles {
        interval: Interval,
        result: Result<CandlePage, ExchangeError>,
    },
    /// The answer to a 24-hour volume request.
    PollVolume(Result<RecentVolume, ExchangeError>),
    /// The answer to a request for candles from `from` on, made to fill a gap.
    Backfill {
        interval: Interval,
        from: OffsetDateTime,
        result: Result<CandlePage, ExchangeError>,
    },
    /// The answer to "is the pair still trading normally?".
    PairStatus(Result<bool, ExchangeError>),
    /// The answer to an exchange-time request: how far the machine clock is from the exchange's.
    /// A failure leaves the offset unknown, which blocks entries.
    ClockChecked(Result<ExchangeTime, ExchangeError>),
    /// Time passed with nothing else to say; lets the state notice a quiet market and retry.
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The snapshot file should be rewritten.
    Persist,
    /// Ask the exchange for the best bid and ask once (quiet-market probe, FR-019).
    RequestBook,
    /// The live feed is down: poll bid/ask, the newest candles, and volume every 5 s.
    StartPolling,
    /// The live feed is back: stop polling.
    StopPolling,
    /// Fetch candles of `interval` from open time `from` on (paged by [`BACKFILL_PAGE`]).
    Backfill {
        interval: Interval,
        from: OffsetDateTime,
    },
    /// A call said the pair is not trading: ask whether it is (FR-022).
    RecheckPairStatus,
    /// A candle of the Instance's own interval closed and was appended for the first time; the
    /// execution task is told at once. Replays and other intervals never emit it.
    CandleClosed { close_time: OffsetDateTime },
    /// The audit cycle for the candle that closed at `close_time` may start, once per
    /// [`Action::CandleClosed`] (003 research A8). It comes with the close, except when the longer
    /// interval's candle has not arrived yet: then it waits for that one, up to [`CYCLE_HOLD`].
    StartCycle { close_time: OffsetDateTime },
}

/// How the data reaches the state (data-model.md `FeedState`).
pub type Feed = FeedState;

/// Candles asked for per backfill request (research M15).
pub const BACKFILL_PAGE: u32 = 1_000;

/// While the pair reads as not trading, the answer is asked for again this often.
const PAIR_RECHECK_EVERY: Duration = Duration::from_secs(30);

/// A gap being filled: where it began, where the next request starts, and the retry schedule.
#[derive(Debug, Clone, Copy)]
struct BackfillJob {
    start: OffsetDateTime,
    next: OffsetDateTime,
    failures: u32,
    in_flight: bool,
    retry_at: Option<Duration>,
}

/// The longer interval's candle closes at the same moment as some of the Instance's own, but the
/// exchange sends it separately. A cycle waits for it until this long after the close, which
/// leaves room before the close counts as learned late (10 s, 003 FR-004).
pub const CYCLE_HOLD: Duration = Duration::from_secs(8);

/// A longer candle still missing this long after a cycle began waiting is asked for, and again
/// each time this much more has passed.
pub const LONGER_CANDLE_FETCH_AFTER: Duration = Duration::from_secs(2);

/// A close whose cycle has not started. Both times are on the monotonic clock.
#[derive(Debug, Clone, Copy)]
struct HeldCycle {
    close_time: OffsetDateTime,
    give_up_at: Duration,
    fetch_at: Duration,
}

/// With no bid/ask update this long on a live feed, the state asks for it once (FR-019).
pub const QUIET_PROBE_AFTER: Duration = Duration::from_secs(5);

pub use crate::market::health::BID_ASK_STALE_AFTER;

#[derive(Debug, Clone)]
pub struct MarketState {
    exchange: Exchange,
    pair: Pair,
    interval: Interval,
    rules: TradingRules,
    series: BTreeMap<Interval, CandleSeries>,
    indicators: BTreeMap<Interval, IndicatorSet>,
    warm_up: WarmUp,
    feed: Feed,
    book: Option<BookTop>,
    volume_current_candle: Option<Decimal>,
    volume_24h: Option<Decimal>,
    freshness: FreshnessSet,
    /// When the quiet-market probe last fired, so one quiet spell asks once per window.
    last_probe: Option<Duration>,
    /// The exchange's own clock as last seen, with the monotonic reading it was seen at; candle
    /// deadlines are judged against it so a wall-clock step cannot move them.
    exchange_anchor: Option<(OffsetDateTime, Duration)>,
    backfills: BTreeMap<Interval, BackfillJob>,
    /// Closes whose cycle has yet to start, oldest first.
    held: VecDeque<HeldCycle>,
    pair_trading: bool,
    last_pair_recheck: Option<Duration>,
    clock: ClockCheck,
}

fn unavailable() -> IndicatorSetView {
    let none = || IndicatorValue::Unavailable;
    IndicatorSetView {
        as_of: None,
        sma20: none(),
        sma50: none(),
        sma200: none(),
        ema12: none(),
        ema26: none(),
        rsi14: none(),
        macd: MacdView {
            line: none(),
            signal: none(),
            histogram: none(),
        },
        atr14: none(),
        bollinger: BollingerView {
            middle: none(),
            upper: none(),
            lower: none(),
        },
        avg_volume20: none(),
    }
}

fn indicator_view(set: &IndicatorSet) -> IndicatorSetView {
    IndicatorSetView {
        as_of: set.as_of,
        sma20: set.sma20,
        sma50: set.sma50,
        sma200: set.sma200,
        ema12: set.ema12,
        ema26: set.ema26,
        rsi14: set.rsi14,
        macd: MacdView {
            line: set.macd.line,
            signal: set.macd.signal,
            histogram: set.macd.histogram,
        },
        atr14: set.atr14,
        bollinger: BollingerView {
            middle: set.bollinger.middle,
            upper: set.bollinger.upper,
            lower: set.bollinger.lower,
        },
        avg_volume20: set.avg_volume20,
    }
}

impl MarketState {
    pub fn new(exchange: Exchange, pair: Pair, interval: Interval, rules: TradingRules) -> Self {
        let warm_up = WarmUp::new(interval);
        let series = warm_up
            .required()
            .iter()
            .map(|i| (*i, CandleSeries::new(*i)))
            .collect();
        Self {
            exchange,
            pair,
            interval,
            rules,
            series,
            indicators: BTreeMap::new(),
            warm_up,
            feed: Feed::PollingOnly,
            book: None,
            volume_current_candle: None,
            volume_24h: None,
            freshness: FreshnessSet::default(),
            last_probe: None,
            exchange_anchor: None,
            backfills: BTreeMap::new(),
            held: VecDeque::new(),
            pair_trading: true,
            last_pair_recheck: None,
            clock: ClockCheck::default(),
        }
    }

    pub fn feed(&self) -> Feed {
        self.feed
    }

    pub fn pair_trading(&self) -> bool {
        self.pair_trading
    }

    pub fn clock(&self) -> &ClockCheck {
        &self.clock
    }

    pub fn book(&self) -> Option<&BookTop> {
        self.book.as_ref()
    }

    pub fn freshness(&self) -> &FreshnessSet {
        &self.freshness
    }

    pub fn warm_up(&self) -> &WarmUp {
        &self.warm_up
    }

    /// Every required series as the audit trail copies it, Instance interval first.
    pub fn audit_series(&self) -> Vec<crate::audit::record::SeriesSnapshot> {
        self.warm_up
            .required()
            .iter()
            .filter_map(|i| self.series.get(i))
            .map(crate::market::snapshot::audit_series)
            .collect()
    }

    pub fn series(&self, interval: Interval) -> Option<&CandleSeries> {
        self.series.get(&interval)
    }

    pub fn indicators(&self, interval: Interval) -> Option<&IndicatorSet> {
        self.indicators.get(&interval)
    }

    pub fn rules(&self) -> &TradingRules {
        &self.rules
    }

    /// Fold one input in and say what the driver must do about it.
    pub fn apply(&mut self, input: MarketInput, now: Now) -> Vec<Action> {
        let mut actions = self.fold(input, now);
        self.start_cycles(now, &mut actions);
        self.plan_backfills(now, &mut actions);
        actions
    }

    /// Start the cycle of each close in `actions` and of each one held from before, oldest first,
    /// except the newest while the longer interval's candle it needs is still on its way.
    fn start_cycles(&mut self, now: Now, actions: &mut Vec<Action>) {
        for action in actions.iter() {
            if let Action::CandleClosed { close_time } = action {
                let age = Duration::try_from(now.wall - *close_time).unwrap_or_default();
                self.held.push_back(HeldCycle {
                    close_time: *close_time,
                    give_up_at: now.mono + CYCLE_HOLD.saturating_sub(age),
                    fetch_at: now.mono + LONGER_CANDLE_FETCH_AFTER,
                });
            }
        }
        while let Some(cycle) = self.held.front().copied() {
            let missing = self.missing_longer(cycle.close_time);
            if let (Some((longer, from)), 1, true) =
                (missing, self.held.len(), now.mono < cycle.give_up_at)
            {
                if now.mono >= cycle.fetch_at {
                    if let Some(held) = self.held.front_mut() {
                        held.fetch_at = now.mono + LONGER_CANDLE_FETCH_AFTER;
                    }
                    self.begin_backfill(longer, from, now, actions);
                }
                return;
            }
            self.held.pop_front();
            actions.push(Action::StartCycle {
                close_time: cycle.close_time,
            });
        }
    }

    /// The longer series when it lacks a candle that had closed by `close_time`, and the open time
    /// to ask for it from. A series with no candle at all is warm-up's business, not a late one.
    fn missing_longer(&self, close_time: OffsetDateTime) -> Option<(Interval, OffsetDateTime)> {
        let longer = self.interval.next_longer()?;
        let last = self.series.get(&longer)?.last_closed()?;
        (last.close_time < longer.last_close_by(close_time)).then_some((longer, last.open_time))
    }

    fn fold(&mut self, input: MarketInput, now: Now) -> Vec<Action> {
        match input {
            MarketInput::History {
                interval,
                candles,
                exchange_now,
            } => {
                self.anchor(exchange_now, now);
                self.load_history(interval, candles, exchange_now)
            }
            MarketInput::Rules(Ok(rules)) => {
                self.rules = rules;
                vec![Action::Persist]
            }
            MarketInput::Rules(Err(_)) => Vec::new(),
            MarketInput::Event(event) => self.event(event, now),
            MarketInput::PollBook(Ok(book)) => self.take_book(&book, now),
            MarketInput::PollCandles {
                result: Ok(page), ..
            } => {
                self.anchor(page.exchange_now, now);
                let mut changed = false;
                let mut closes = Vec::new();
                for candle in page.candles {
                    // The page already says which candles had finished by the exchange's clock.
                    let (took, closed) = self.take_candle_closing(candle, now);
                    changed |= took;
                    closes.extend(closed);
                }
                Self::persist_then_closes(changed, closes)
            }
            MarketInput::PollVolume(Ok(volume)) => self.take_volume(&volume, now),
            // A failed poll changes nothing; the data simply ages.
            MarketInput::PollBook(Err(error))
            | MarketInput::PollCandles {
                result: Err(error), ..
            }
            | MarketInput::PollVolume(Err(error)) => self.failed_call(&error, now),
            MarketInput::Backfill {
                interval,
                from,
                result,
            } => self.backfilled(interval, from, result, now),
            MarketInput::PairStatus(Ok(trading)) => {
                self.pair_trading = trading;
                self.last_pair_recheck = Some(now.mono);
                vec![Action::Persist]
            }
            MarketInput::PairStatus(Err(_)) => {
                self.last_pair_recheck = Some(now.mono);
                Vec::new()
            }
            MarketInput::ClockChecked(result) => {
                self.clock = ClockCheck::record(result, now.wall);
                vec![Action::Persist]
            }
            MarketInput::Tick => self.tick(now),
        }
    }

    fn event(&mut self, event: MarketEvent, now: Now) -> Vec<Action> {
        match event {
            MarketEvent::Connected => {
                let recovered = matches!(self.feed, Feed::ReconnectingPolling { .. });
                self.feed = Feed::Live;
                let mut actions = vec![Action::Persist];
                if recovered {
                    actions.push(Action::StopPolling);
                    // The feed carries nothing from the time it was down: ask for it all.
                    self.start_recovery_backfills(now, &mut actions);
                }
                actions
            }
            MarketEvent::Candle(candle) => {
                let (changed, closed) = self.take_candle_closing(candle, now);
                Self::persist_then_closes(changed, closed)
            }
            MarketEvent::Book(book) => self.take_book(&book, now),
            MarketEvent::Volume24h { volume, .. } => {
                self.volume_24h = Some(volume);
                self.freshness.record(DataKind::Volume, now.wall, now.mono);
                vec![Action::Persist]
            }
            // The adapter keeps retrying; each failed attempt reports again, which counts one
            // more attempt and pushes the next try out by its backoff.
            MarketEvent::Disconnected { .. } => {
                let first = !matches!(self.feed, Feed::ReconnectingPolling { .. });
                self.feed = self.feed.disconnected(now.wall);
                let mut actions = vec![Action::Persist];
                if first {
                    actions.push(Action::StartPolling);
                }
                actions
            }
            MarketEvent::RateLimited { .. } => Vec::new(),
        }
    }

    /// Accept a book only if it is still valid; an invalid one neither shows nor refreshes
    /// freshness (FR-021).
    fn take_book(&mut self, book: &BookTop, now: Now) -> Vec<Action> {
        let Ok(valid) = BookTop::new(book.bid, book.ask, book.received_at) else {
            return Vec::new();
        };
        self.book = Some(valid);
        self.freshness.record(DataKind::BidAsk, now.wall, now.mono);
        vec![Action::Persist]
    }

    fn take_volume(&mut self, volume: &RecentVolume, now: Now) -> Vec<Action> {
        self.volume_24h = Some(volume.last_24h);
        // The forming candle is the better source for the current candle's volume.
        if self.volume_current_candle.is_none() && volume.current_candle > Decimal::ZERO {
            self.volume_current_candle = Some(volume.current_candle);
        }
        self.freshness.record(DataKind::Volume, now.wall, now.mono);
        vec![Action::Persist]
    }

    /// `Persist` when something changed, then one `CandleClosed` per close, in the order seen.
    fn persist_then_closes(
        changed: bool,
        closes: impl IntoIterator<Item = OffsetDateTime>,
    ) -> Vec<Action> {
        let mut actions: Vec<Action> = changed.then_some(Action::Persist).into_iter().collect();
        actions.extend(
            closes
                .into_iter()
                .map(|close_time| Action::CandleClosed { close_time }),
        );
        actions
    }

    /// Fold one live or polled candle in. Returns whether anything visible changed, and the close
    /// time when this was the first append of a closed candle of the Instance's own interval.
    fn take_candle_closing(&mut self, candle: Candle, now: Now) -> (bool, Option<OffsetDateTime>) {
        let interval = candle.interval;
        let close_time = candle.close_time;
        let Some(series) = self.series.get_mut(&interval) else {
            return (false, None);
        };
        let mut changed = false;
        let mut closed_now = None;
        if candle.closed {
            let outcome = series.insert_closed(candle);
            if matches!(outcome, InsertOutcome::Appended) && interval == self.interval {
                closed_now = Some(close_time);
            }
            if outcome.changes_closed() {
                let closed: Vec<Candle> = series.closed().iter().cloned().collect();
                self.warm_up.record(interval, closed.len());
                self.indicators
                    .insert(interval, IndicatorSet::compute(&closed));
                changed = true;
            }
        } else {
            // A forming candle shows up in volume and freshness, never in the indicators.
            let volume = candle.volume;
            if series.set_forming(candle) {
                if interval == self.interval {
                    self.volume_current_candle = Some(volume);
                    self.freshness.record(DataKind::Volume, now.wall, now.mono);
                }
                changed = true;
            }
        }
        if changed {
            self.freshness.record(DataKind::Candles, now.wall, now.mono);
        }
        (changed, closed_now)
    }

    fn tick(&mut self, now: Now) -> Vec<Action> {
        let mut actions = self.retry_backfills(now);
        if !self.pair_trading
            && self
                .last_pair_recheck
                .is_none_or(|at| now.mono.saturating_sub(at) >= PAIR_RECHECK_EVERY)
        {
            self.last_pair_recheck = Some(now.mono);
            actions.push(Action::RecheckPairStatus);
        }
        if self.feed == Feed::Live {
            actions.extend(self.quiet_probe(now));
        }
        actions
    }

    /// The quiet-market probe: no bid/ask for 5 s on a live feed asks once (FR-019).
    fn quiet_probe(&mut self, now: Now) -> Vec<Action> {
        let quiet = self
            .freshness
            .get(DataKind::BidAsk)
            .age(now.mono)
            .is_none_or(|age| age >= QUIET_PROBE_AFTER);
        // Never since a probe either: a failed probe waits a full window before the next.
        let due = self
            .last_probe
            .is_none_or(|at| now.mono.saturating_sub(at) >= QUIET_PROBE_AFTER);
        if quiet && due {
            self.last_probe = Some(now.mono);
            vec![Action::RequestBook]
        } else {
            Vec::new()
        }
    }

    /// Remember what the exchange's clock said when `now` was read.
    fn anchor(&mut self, exchange_now: OffsetDateTime, now: Now) {
        self.exchange_anchor = Some((exchange_now, now.mono));
    }

    /// The exchange's time at `now`, carried forward on the monotonic clock from the last reading.
    fn exchange_now(&self, now: Now) -> Option<OffsetDateTime> {
        let (at, seen) = self.exchange_anchor?;
        let elapsed = now.mono.saturating_sub(seen);
        Some(at + time::Duration::seconds(elapsed.as_secs() as i64))
    }

    /// A poll or backfill failed. A "not trading" answer is the pair's status speaking.
    fn failed_call(&mut self, error: &ExchangeError, now: Now) -> Vec<Action> {
        if error.reason != Some(ErrorReason::PairNotTrading) {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if self.pair_trading {
            self.pair_trading = false;
            actions.push(Action::Persist);
        }
        if self.last_pair_recheck.is_none() {
            self.last_pair_recheck = Some(now.mono);
            actions.push(Action::RecheckPairStatus);
        }
        actions
    }

    /// After a reconnect, every series is refilled from its last closed candle on.
    fn start_recovery_backfills(&mut self, now: Now, actions: &mut Vec<Action>) {
        let jobs: Vec<(Interval, OffsetDateTime)> = self
            .series
            .iter()
            .filter_map(|(i, s)| s.last_closed().map(|c| (*i, c.open_time)))
            .collect();
        for (interval, from) in jobs {
            self.begin_backfill(interval, from, now, actions);
        }
    }

    fn begin_backfill(
        &mut self,
        interval: Interval,
        from: OffsetDateTime,
        _now: Now,
        actions: &mut Vec<Action>,
    ) {
        if self.backfills.contains_key(&interval) {
            return;
        }
        self.backfills.insert(
            interval,
            BackfillJob {
                start: from,
                next: from,
                failures: 0,
                in_flight: true,
                retry_at: None,
            },
        );
        actions.push(Action::Backfill { interval, from });
    }

    /// Any gap in a series that nobody is filling starts a backfill from its first missing candle.
    fn plan_backfills(&mut self, now: Now, actions: &mut Vec<Action>) {
        let gaps: Vec<(Interval, OffsetDateTime)> = self
            .series
            .iter()
            .filter_map(|(i, s)| s.gaps().first().map(|g| (*i, g.from)))
            .collect();
        for (interval, from) in gaps {
            self.begin_backfill(interval, from, now, actions);
        }
    }

    /// Failed backfills are asked for again once their backoff has passed.
    fn retry_backfills(&mut self, now: Now) -> Vec<Action> {
        let mut actions = Vec::new();
        for (interval, job) in &mut self.backfills {
            if !job.in_flight && job.retry_at.is_some_and(|at| now.mono >= at) {
                job.in_flight = true;
                job.retry_at = None;
                actions.push(Action::Backfill {
                    interval: *interval,
                    from: job.next,
                });
            }
        }
        actions
    }

    fn backfilled(
        &mut self,
        interval: Interval,
        from: OffsetDateTime,
        result: Result<CandlePage, ExchangeError>,
        now: Now,
    ) -> Vec<Action> {
        let Some(mut job) = self.backfills.get(&interval).copied() else {
            return Vec::new();
        };
        if job.next != from {
            // An answer to a request that is no longer the current one.
            return Vec::new();
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                job.failures = job.failures.saturating_add(1);
                job.in_flight = false;
                job.retry_at = Some(now.mono + retry_delay(job.failures));
                self.backfills.insert(interval, job);
                let mut actions = self.failed_call(&error, now);
                actions.push(Action::Persist);
                return actions;
            }
        };
        self.anchor(page.exchange_now, now);
        let last_open = page.candles.last().map(|c| c.open_time);
        let full = page.candles.len() >= BACKFILL_PAGE as usize;
        let mut closes = Vec::new();
        for candle in page.candles {
            closes.extend(self.take_candle_closing(candle, now).1);
        }
        let mut actions = vec![Action::Persist];
        actions.extend(
            closes
                .into_iter()
                .map(|close_time| Action::CandleClosed { close_time }),
        );
        if let (true, Some(last)) = (full, last_open) {
            let step = time::Duration::seconds(interval.duration().as_secs() as i64);
            job.next = last + step;
            job.failures = 0;
            self.backfills.insert(interval, job);
            actions.push(Action::Backfill {
                interval,
                from: job.next,
            });
            return actions;
        }
        // The exchange answered for everything from `start` on: what is still missing in that
        // range is not there to be had (research M11).
        self.backfills.remove(&interval);
        if let Some(series) = self.series.get_mut(&interval) {
            let holes: Vec<_> = series
                .gaps()
                .iter()
                .filter(|g| g.from >= job.start)
                .copied()
                .collect();
            for hole in holes {
                series.record_exchange_gap(hole);
            }
        }
        actions
    }

    fn load_history(
        &mut self,
        interval: Interval,
        candles: Vec<Candle>,
        exchange_now: OffsetDateTime,
    ) -> Vec<Action> {
        let Some(series) = self.series.get_mut(&interval) else {
            return Vec::new();
        };
        let mut changed = false;
        for candle in candles {
            // The candle must have finished by the exchange's own clock, whatever it claims.
            if candle.closed && candle.close_time <= exchange_now {
                changed |= series.insert_closed(candle).changes_closed();
            }
        }
        if !changed {
            return Vec::new();
        }
        let closed: Vec<Candle> = series.closed().iter().cloned().collect();
        self.warm_up.record(interval, closed.len());
        self.indicators
            .insert(interval, IndicatorSet::compute(&closed));
        vec![Action::Persist]
    }

    fn warm_up_view(&self) -> WarmUpView {
        let remaining = self.warm_up.remaining();
        WarmUpView {
            complete: self.warm_up.complete(),
            series: self
                .warm_up
                .required()
                .iter()
                .map(|i| WarmUpSeriesView {
                    interval: *i,
                    closed: self.warm_up.closed(*i),
                    remaining: remaining.get(i).copied().unwrap_or(0),
                })
                .collect(),
            estimate_seconds: self.warm_up.estimate().map(|d| d.as_secs()),
        }
    }

    /// Why the data is stale at `now` (data-model.md `Staleness.reasons`), each decided alone.
    fn stale_reasons(&self, now: Now) -> Vec<StaleReasonView> {
        let exchange_now = self.exchange_now(now);
        let candle_missed = exchange_now.is_some_and(|at| {
            self.series.iter().any(|(interval, series)| {
                health::candle_missed(*interval, series.last_closed().map(|c| c.open_time), at)
            })
        });
        let series_gap =
            !self.backfills.is_empty() || self.series.values().any(|s| !s.gaps().is_empty());
        health::evaluate(StaleInputs {
            bid_ask_age: self.freshness.get(DataKind::BidAsk).age(now.mono),
            candle_missed,
            series_gap,
            pair_trading: self.pair_trading,
        })
        .into_iter()
        .map(|reason| match reason {
            StaleReason::NoDataYet => StaleReasonView::NoDataYet,
            StaleReason::BidAskOlderThan10s => StaleReasonView::BidAskOlderThan10s,
            StaleReason::CandleMissed => StaleReasonView::CandleMissed,
            StaleReason::SeriesGap => StaleReasonView::SeriesGap,
            StaleReason::PairNotTrading => StaleReasonView::PairNotTrading,
        })
        .collect()
    }

    /// Whether the data is stale at `now` (any reason at all).
    pub fn is_stale(&self, now: Now) -> bool {
        !self.stale_reasons(now).is_empty()
    }

    /// What the Operator can see at `now`. Anything the live feed has not delivered reads as
    /// "no data yet", which blocks entries (Constitution II).
    pub fn view(&self, now: Now) -> MarketView {
        let rules = &self.rules;
        let warm_up = self.warm_up_view();
        let stale_reasons = self.stale_reasons(now);
        let stale = !stale_reasons.is_empty();
        let blocking = BlockingConditions::evaluate(stale, &self.clock, warm_up.complete);
        let received = |kind| self.freshness.get(kind).last_received_wall;
        MarketView {
            schema_version: SCHEMA_VERSION,
            written_at: now.wall,
            current: true,
            exchange: self.exchange,
            pair: self.pair.clone(),
            interval: self.interval,
            rules: RulesView {
                price_increment: rules.price_increment,
                quantity_increment: rules.quantity_increment,
                min_order_size: rules.min_order_size,
                max_order_size: rules.max_order_size,
                min_order_value: rules.min_order_value,
                fees: FeesView {
                    maker: rules.fees.maker,
                    taker: rules.fees.taker,
                    source: rules.fees.source.as_str().to_owned(),
                },
                fetched_at: rules.fetched_at,
                age_seconds: u64::try_from(rules.age(now.wall).whole_seconds()).unwrap_or(0),
                stale: rules.stale(now.wall),
            },
            warm_up,
            feed: FeedView {
                state: match self.feed {
                    Feed::Live => FeedStateView::Live,
                    Feed::ReconnectingPolling { .. } => FeedStateView::ReconnectingPolling,
                    Feed::PollingOnly => FeedStateView::PollingOnly,
                },
                attempt: match self.feed {
                    Feed::ReconnectingPolling { attempt, .. } => attempt,
                    Feed::Live | Feed::PollingOnly => 0,
                },
                next_retry_at: match self.feed {
                    Feed::ReconnectingPolling { next_retry_at, .. } => Some(next_retry_at),
                    Feed::Live | Feed::PollingOnly => None,
                },
            },
            last_received: LastReceivedView {
                bid_ask: received(DataKind::BidAsk),
                candles: received(DataKind::Candles),
                volume: received(DataKind::Volume),
            },
            book: self.book.as_ref().map(|b| BookView {
                bid: b.bid,
                ask: b.ask,
                spread: b.spread,
            }),
            volume: VolumeView {
                current_candle: self.volume_current_candle,
                last_24h: self.volume_24h,
            },
            indicators: self
                .warm_up
                .required()
                .iter()
                .map(|i| {
                    let view = self
                        .indicators
                        .get(i)
                        .map_or_else(unavailable, indicator_view);
                    (*i, view)
                })
                .collect(),
            stale: StaleView {
                stale,
                reasons: stale_reasons,
            },
            clock: ClockView {
                offset_ms: self.clock.offset_ms,
                checked_at: self.clock.checked_at,
                blocking: self.clock.blocking(),
            },
            entries_blocked: blocking.entries_blocked(),
            blocking_reasons: blocking.reasons,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::exchange::types::{FeeSchedule, FeeSource, RawCandle};
    use crate::market::snapshot::BlockingReasonView;
    use rust_decimal::Decimal;
    use time::Duration as TimeDuration;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 00:00:00 UTC);

    fn pair() -> Pair {
        "BTC/USDT".parse().unwrap()
    }

    fn rules() -> TradingRules {
        TradingRules {
            pair: pair(),
            price_increment: Decimal::new(1, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn candle(interval: Interval, index: i64, closed: bool) -> Candle {
        let span = TimeDuration::seconds(interval.duration().as_secs() as i64);
        let open_time = T0 - span * 1000_i32 + span * i32::try_from(index).unwrap();
        let price = Decimal::from(100 + index);
        Candle::new(RawCandle {
            interval,
            open_time,
            close_time: open_time + span,
            open: price,
            high: price + Decimal::ONE,
            low: price - Decimal::ONE,
            close: price,
            volume: Decimal::from(10),
            closed,
        })
        .unwrap()
    }

    fn history(interval: Interval, count: i64) -> Vec<Candle> {
        (0..count).map(|i| candle(interval, i, true)).collect()
    }

    fn state(interval: Interval) -> (MarketState, ManualClock) {
        let clock = ManualClock::new(T0);
        (
            MarketState::new(Exchange::Binance, pair(), interval, rules()),
            clock,
        )
    }

    fn now(clock: &ManualClock) -> Now {
        Now {
            wall: clock.now(),
            mono: clock.monotonic(),
        }
    }

    fn load(
        s: &mut MarketState,
        clock: &ManualClock,
        interval: Interval,
        candles: Vec<Candle>,
    ) -> Vec<Action> {
        // The exchange's clock reads the moment the newest candle finished.
        let exchange_now = candles.last().map_or(clock.now(), |c| c.close_time);
        s.apply(
            MarketInput::History {
                interval,
                candles,
                exchange_now,
            },
            now(clock),
        )
    }

    #[test]
    fn full_history_completes_warm_up_and_computes_indicators() {
        let (mut s, clock) = state(Interval::H1);
        assert_eq!(
            load(&mut s, &clock, Interval::H1, history(Interval::H1, 200)),
            vec![Action::Persist]
        );
        assert!(!s.warm_up().complete());
        load(&mut s, &clock, Interval::H4, history(Interval::H4, 200));
        assert!(s.warm_up().complete());
        let view = s.view(now(&clock));
        assert!(view.warm_up.complete);
        assert_eq!(view.warm_up.estimate_seconds, None);
        assert!(
            !view
                .blocking_reasons
                .contains(&BlockingReasonView::InsufficientHistory)
        );
        let h1 = &view.indicators[&Interval::H1];
        assert_eq!(h1.sma200, s.indicators(Interval::H1).unwrap().sma200);
        assert!(h1.sma200.value().is_some());
        assert_eq!(h1.as_of, Some(candle(Interval::H1, 199, true).open_time));
    }

    #[test]
    fn short_history_counts_down_and_leaves_long_indicators_unavailable() {
        let (mut s, clock) = state(Interval::H1);
        load(&mut s, &clock, Interval::H1, history(Interval::H1, 40));
        load(&mut s, &clock, Interval::H4, history(Interval::H4, 10));
        let view = s.view(now(&clock));
        assert!(!view.warm_up.complete);
        let rem: Vec<_> = view
            .warm_up
            .series
            .iter()
            .map(|w| (w.interval, w.remaining))
            .collect();
        assert_eq!(rem, vec![(Interval::H1, 160), (Interval::H4, 190)]);
        assert_eq!(view.warm_up.estimate_seconds, Some(760 * 3600));
        assert!(
            view.blocking_reasons
                .contains(&BlockingReasonView::InsufficientHistory)
        );
        let h1 = &view.indicators[&Interval::H1];
        assert!(h1.sma20.value().is_some());
        assert_eq!(h1.sma50, IndicatorValue::Unavailable);
        assert_eq!(h1.sma200, IndicatorValue::Unavailable);
        assert_eq!(
            view.indicators[&Interval::H4].sma20,
            IndicatorValue::Unavailable
        );
    }

    #[test]
    fn a_still_open_candle_never_enters_the_series() {
        let (mut s, clock) = state(Interval::H1);
        let mut candles = history(Interval::H1, 30);
        candles.push(candle(Interval::H1, 30, false));
        load(&mut s, &clock, Interval::H1, candles);
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 30);
        // A candle that claims to be closed but ends after the exchange's clock is dropped too.
        let early = history(Interval::H1, 40);
        let (mut s2, _) = state(Interval::H1);
        s2.apply(
            MarketInput::History {
                interval: Interval::H1,
                candles: early,
                exchange_now: early_cutoff(),
            },
            Now {
                wall: T0,
                mono: Duration::ZERO,
            },
        );
        assert!(s2.series(Interval::H1).unwrap().closed_count() < 40);
    }

    fn early_cutoff() -> OffsetDateTime {
        candle(Interval::H1, 20, true).close_time
    }

    #[test]
    fn repeated_history_is_idempotent_and_asks_for_nothing() {
        let (mut s, clock) = state(Interval::H1);
        load(&mut s, &clock, Interval::H1, history(Interval::H1, 50));
        let before = s.indicators(Interval::H1).copied();
        assert!(load(&mut s, &clock, Interval::H1, history(Interval::H1, 50)).is_empty());
        assert_eq!(s.indicators(Interval::H1).copied(), before);
    }

    #[test]
    fn history_for_an_unrelated_interval_is_ignored() {
        let (mut s, clock) = state(Interval::H1);
        assert!(load(&mut s, &clock, Interval::M5, history(Interval::M5, 10)).is_empty());
    }

    #[test]
    fn rules_refresh_replaces_rules_and_a_failure_keeps_them() {
        let (mut s, clock) = state(Interval::D1);
        let mut newer = rules();
        newer.price_increment = Decimal::new(1, 1);
        assert_eq!(
            s.apply(MarketInput::Rules(Ok(newer)), now(&clock)),
            vec![Action::Persist]
        );
        assert_eq!(s.rules().price_increment, Decimal::new(1, 1));
        let failed = MarketInput::Rules(Err(ExchangeError::unreachable("down")));
        assert!(s.apply(failed, now(&clock)).is_empty());
        assert_eq!(s.rules().price_increment, Decimal::new(1, 1));
    }

    #[test]
    fn one_day_instances_need_only_their_own_series() {
        let (mut s, clock) = state(Interval::D1);
        load(&mut s, &clock, Interval::D1, history(Interval::D1, 200));
        let view = s.view(now(&clock));
        assert!(view.warm_up.complete);
        assert_eq!(view.warm_up.series.len(), 1);
        assert_eq!(view.indicators.len(), 1);
    }

    // ---- live data (US3) ---------------------------------------------------------------------

    fn book(bid: i64, ask: i64) -> BookTop {
        BookTop::new(Decimal::from(bid), Decimal::from(ask), T0).unwrap()
    }

    fn live(s: &mut MarketState, clock: &ManualClock) {
        s.apply(MarketInput::Event(MarketEvent::Connected), now(clock));
    }

    fn after_history(interval: Interval) -> (MarketState, ManualClock) {
        let (mut s, clock) = state(interval);
        load(&mut s, &clock, interval, history(interval, 60));
        live(&mut s, &clock);
        (s, clock)
    }

    #[test]
    fn a_book_event_sets_bid_ask_spread_and_the_last_received_time() {
        let (mut s, clock) = after_history(Interval::H1);
        clock.advance(Duration::from_secs(3));
        let actions = s.apply(
            MarketInput::Event(MarketEvent::Book(book(99, 101))),
            now(&clock),
        );
        assert_eq!(actions, vec![Action::Persist]);
        let view = s.view(now(&clock));
        let shown = view.book.unwrap();
        assert_eq!(
            (shown.bid, shown.ask),
            (Decimal::from(99), Decimal::from(101))
        );
        assert_eq!(shown.spread, Decimal::new(2, 2));
        assert_eq!(view.last_received.bid_ask, Some(clock.now()));
        assert!(!view.stale.stale);
        assert_eq!(view.feed.state, FeedStateView::Live);
    }

    #[test]
    fn an_invalid_book_is_rejected_and_does_not_refresh_freshness() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(
            MarketInput::Event(MarketEvent::Book(book(99, 101))),
            now(&clock),
        );
        let first = s.view(now(&clock)).last_received.bid_ask;
        clock.advance(Duration::from_secs(2));
        let crossed = BookTop {
            bid: Decimal::from(101),
            ask: Decimal::from(99),
            ..book(99, 101)
        };
        let zero = BookTop {
            bid: Decimal::ZERO,
            ..book(99, 101)
        };
        for bad in [crossed, zero] {
            assert!(
                s.apply(
                    MarketInput::Event(MarketEvent::Book(bad.clone())),
                    now(&clock)
                )
                .is_empty()
            );
            assert!(
                s.apply(MarketInput::PollBook(Ok(bad)), now(&clock))
                    .is_empty()
            );
        }
        let view = s.view(now(&clock));
        assert_eq!(view.last_received.bid_ask, first);
        assert_eq!(view.book.unwrap().bid, Decimal::from(99));
    }

    #[test]
    fn a_closed_candle_is_appended_once_and_indicators_are_recomputed() {
        let (mut s, clock) = after_history(Interval::H1);
        let before = s.indicators(Interval::H1).copied().unwrap();
        let next = candle(Interval::H1, 60, true);
        let close_time = next.close_time;
        let first = s.apply(
            MarketInput::Event(MarketEvent::Candle(next.clone())),
            now(&clock),
        );
        assert_eq!(
            first,
            vec![
                Action::Persist,
                Action::CandleClosed { close_time },
                Action::StartCycle { close_time }
            ]
        );
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 61);
        assert_ne!(s.indicators(Interval::H1).copied().unwrap(), before);
        let again = s.apply(MarketInput::Event(MarketEvent::Candle(next)), now(&clock));
        assert!(again.is_empty());
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 61);
        assert_eq!(s.view(now(&clock)).last_received.candles, Some(clock.now()));
    }

    #[test]
    fn a_forming_candle_never_alters_indicators() {
        let (mut s, clock) = after_history(Interval::H1);
        let before = s.indicators(Interval::H1).copied().unwrap();
        let mut forming = candle(Interval::H1, 60, false);
        forming.volume = Decimal::from(7);
        s.apply(
            MarketInput::Event(MarketEvent::Candle(forming)),
            now(&clock),
        );
        assert_eq!(s.indicators(Interval::H1).copied().unwrap(), before);
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 60);
        assert!(s.series(Interval::H1).unwrap().forming().is_some());
        assert_eq!(
            s.view(now(&clock)).volume.current_candle,
            Some(Decimal::from(7))
        );
    }

    #[test]
    fn volume_updates_the_current_candle_and_the_24_hour_figure() {
        let (mut s, clock) = after_history(Interval::H1);
        let mut forming = candle(Interval::H1, 60, false);
        forming.volume = Decimal::from(3);
        s.apply(
            MarketInput::Event(MarketEvent::Candle(forming.clone())),
            now(&clock),
        );
        forming.volume = Decimal::from(4);
        s.apply(
            MarketInput::Event(MarketEvent::Candle(forming)),
            now(&clock),
        );
        clock.advance(Duration::from_secs(1));
        s.apply(
            MarketInput::Event(MarketEvent::Volume24h {
                volume: Decimal::from(1234),
                at: clock.now(),
            }),
            now(&clock),
        );
        let view = s.view(now(&clock));
        assert_eq!(view.volume.current_candle, Some(Decimal::from(4)));
        assert_eq!(view.volume.last_24h, Some(Decimal::from(1234)));
        assert_eq!(view.last_received.volume, Some(clock.now()));
    }

    #[test]
    fn polled_answers_update_the_same_state_as_live_events() {
        let (mut s, clock) = state(Interval::H1);
        load(&mut s, &clock, Interval::H1, history(Interval::H1, 60));
        assert_eq!(s.view(now(&clock)).feed.state, FeedStateView::PollingOnly);
        s.apply(MarketInput::PollBook(Ok(book(10, 11))), now(&clock));
        s.apply(
            MarketInput::PollVolume(Ok(RecentVolume {
                current_candle: Decimal::ZERO,
                last_24h: Decimal::from(55),
                received_at: clock.now(),
            })),
            now(&clock),
        );
        s.apply(
            MarketInput::PollCandles {
                interval: Interval::H1,
                result: Ok(CandlePage {
                    candles: vec![
                        candle(Interval::H1, 60, true),
                        candle(Interval::H1, 61, false),
                    ],
                    exchange_now: clock.now(),
                }),
            },
            now(&clock),
        );
        let view = s.view(now(&clock));
        assert_eq!(view.book.unwrap().ask, Decimal::from(11));
        assert_eq!(view.volume.last_24h, Some(Decimal::from(55)));
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 61);
        // A failed poll changes nothing.
        let failed = MarketInput::PollBook(Err(ExchangeError::unreachable("down")));
        assert!(s.apply(failed, now(&clock)).is_empty());
        assert!(
            s.apply(MarketInput::Tick, now(&clock)).is_empty(),
            "no probe when polling"
        );
    }

    #[test]
    fn a_quiet_market_is_probed_once_after_five_seconds() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(
            MarketInput::Event(MarketEvent::Book(book(99, 101))),
            now(&clock),
        );
        clock.advance(Duration::from_secs(4));
        assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            s.apply(MarketInput::Tick, now(&clock)),
            vec![Action::RequestBook]
        );
        // Asked once for this quiet spell; the next ask is a full window later.
        clock.advance(Duration::from_secs(1));
        assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
        // A valid answer counts as received and ends the quiet spell.
        s.apply(MarketInput::PollBook(Ok(book(100, 102))), now(&clock));
        clock.advance(Duration::from_secs(4));
        assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
    }

    #[test]
    fn bid_ask_older_than_ten_seconds_is_stale_and_blocks_entries() {
        let (mut s, clock) = after_history(Interval::H1);
        assert_eq!(
            s.view(now(&clock)).stale.reasons,
            vec![StaleReasonView::NoDataYet]
        );
        s.apply(
            MarketInput::Event(MarketEvent::Book(book(99, 101))),
            now(&clock),
        );
        clock.advance(Duration::from_secs(10));
        assert!(!s.view(now(&clock)).stale.stale);
        clock.advance(Duration::from_secs(1));
        let view = s.view(now(&clock));
        assert_eq!(
            view.stale.reasons,
            vec![StaleReasonView::BidAskOlderThan10s]
        );
        assert!(
            view.blocking_reasons
                .contains(&BlockingReasonView::DataStale)
        );
    }

    // ---- resilience (US4) --------------------------------------------------------------------

    fn disconnected(s: &mut MarketState, clock: &ManualClock) -> Vec<Action> {
        s.apply(
            MarketInput::Event(MarketEvent::Disconnected { since: clock.now() }),
            now(clock),
        )
    }

    fn page(interval: Interval, range: std::ops::Range<i64>) -> CandlePage {
        let candles: Vec<Candle> = range.map(|i| candle(interval, i, true)).collect();
        let exchange_now = candles.last().map_or(T0, |c| c.close_time);
        CandlePage {
            candles,
            exchange_now,
        }
    }

    fn backfill_result(
        s: &mut MarketState,
        clock: &ManualClock,
        from: i64,
        result: Result<CandlePage, ExchangeError>,
    ) -> Vec<Action> {
        s.apply(
            MarketInput::Backfill {
                interval: Interval::H1,
                from: candle(Interval::H1, from, true).open_time,
                result,
            },
            now(clock),
        )
    }

    fn stale_reasons(s: &MarketState, clock: &ManualClock) -> Vec<StaleReasonView> {
        s.view(now(clock)).stale.reasons
    }

    #[test]
    fn a_dropped_feed_starts_polling_and_counts_attempts_with_growing_delays() {
        let (mut s, clock) = after_history(Interval::H1);
        let actions = disconnected(&mut s, &clock);
        assert_eq!(actions, vec![Action::Persist, Action::StartPolling]);
        let feed = s.view(now(&clock)).feed;
        assert_eq!(feed.state, FeedStateView::ReconnectingPolling);
        assert_eq!(feed.attempt, 1);
        assert_eq!(
            feed.next_retry_at,
            Some(clock.now() + TimeDuration::seconds(1))
        );
        // Each failed attempt reports again: one more attempt, a longer wait, no second poll start.
        let mut waits = Vec::new();
        for _ in 0..8 {
            assert_eq!(disconnected(&mut s, &clock), vec![Action::Persist]);
            let feed = s.view(now(&clock)).feed;
            waits.push((feed.next_retry_at.unwrap() - clock.now()).whole_seconds());
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(s.view(now(&clock)).feed.attempt, 9);
    }

    #[test]
    fn polling_every_five_seconds_keeps_the_data_fresh_while_disconnected() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        disconnected(&mut s, &clock);
        for _ in 0..6 {
            clock.advance(Duration::from_secs(5));
            s.apply(PollBookOk(), now(&clock));
            assert!(!s.view(now(&clock)).stale.stale);
        }
        // Polls stop arriving: stale as soon as the bid/ask is over ten seconds old.
        clock.advance(Duration::from_secs(10));
        assert!(!s.view(now(&clock)).stale.stale);
        clock.advance(Duration::from_millis(1));
        assert_eq!(
            stale_reasons(&s, &clock),
            vec![StaleReasonView::BidAskOlderThan10s]
        );
    }

    #[allow(non_snake_case)]
    fn PollBookOk() -> MarketInput {
        MarketInput::PollBook(Ok(book(99, 101)))
    }

    #[test]
    fn recovery_backfills_from_the_last_closed_candle_and_clears_stale_only_when_gapless() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        disconnected(&mut s, &clock);
        clock.advance(Duration::from_secs(3));
        s.apply(PollBookOk(), now(&clock));
        let last_open = candle(Interval::H1, 59, true).open_time;
        let actions = s.apply(MarketInput::Event(MarketEvent::Connected), now(&clock));
        assert_eq!(
            actions,
            vec![
                Action::Persist,
                Action::StopPolling,
                Action::Backfill {
                    interval: Interval::H1,
                    from: last_open
                }
            ]
        );
        assert_eq!(s.view(now(&clock)).feed.state, FeedStateView::Live);
        // Live again, but the missed candles are not in yet: still stale.
        assert_eq!(stale_reasons(&s, &clock), vec![StaleReasonView::SeriesGap]);
        assert!(s.view(now(&clock)).entries_blocked);

        backfill_result(&mut s, &clock, 59, Ok(page(Interval::H1, 59..63)));
        assert!(!s.view(now(&clock)).stale.stale);
        assert_eq!(s.series(Interval::H1).unwrap().closed_count(), 63);
        assert!(s.series(Interval::H1).unwrap().gaps().is_empty());
    }

    #[test]
    fn a_failed_backfill_stays_stale_and_is_retried_with_backoff() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        disconnected(&mut s, &clock);
        s.apply(MarketInput::Event(MarketEvent::Connected), now(&clock));
        let unavailable = || ExchangeError::unreachable("down");
        // First failure: retry after 1 s, then 2 s, then 4 s.
        for wait in [1_u64, 2, 4] {
            backfill_result(&mut s, &clock, 59, Err(unavailable()));
            assert_eq!(stale_reasons(&s, &clock), vec![StaleReasonView::SeriesGap]);
            clock.advance(Duration::from_millis(wait * 1000 - 1));
            s.apply(PollBookOk(), now(&clock));
            assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
            clock.advance(Duration::from_millis(1));
            assert_eq!(
                s.apply(MarketInput::Tick, now(&clock)),
                vec![Action::Backfill {
                    interval: Interval::H1,
                    from: candle(Interval::H1, 59, true).open_time
                }]
            );
        }
        backfill_result(&mut s, &clock, 59, Ok(page(Interval::H1, 59..61)));
        assert!(!s.view(now(&clock)).stale.stale);
    }

    #[test]
    fn a_hole_the_exchange_confirms_is_recorded_and_does_not_keep_the_data_stale() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        // Candles 60 and 61 never existed at the exchange; 62 arrives live.
        let actions = s.apply(
            MarketInput::Event(MarketEvent::Candle(candle(Interval::H1, 62, true))),
            now(&clock),
        );
        let gap_start = candle(Interval::H1, 60, true).open_time;
        assert!(actions.contains(&Action::Backfill {
            interval: Interval::H1,
            from: gap_start
        }));
        assert_eq!(stale_reasons(&s, &clock), vec![StaleReasonView::SeriesGap]);
        backfill_result(&mut s, &clock, 60, Ok(page(Interval::H1, 62..63)));
        assert!(!s.view(now(&clock)).stale.stale);
        let series = s.series(Interval::H1).unwrap();
        assert!(series.gaps().is_empty());
        assert_eq!(series.exchange_gaps().len(), 1);
        // Nothing asks for it again.
        assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
    }

    #[test]
    fn a_full_page_of_backfill_asks_for_the_next_page() {
        let (mut s, clock) = after_history(Interval::H1);
        disconnected(&mut s, &clock);
        s.apply(MarketInput::Event(MarketEvent::Connected), now(&clock));
        let full = page(Interval::H1, 59..1059);
        assert_eq!(full.candles.len(), BACKFILL_PAGE as usize);
        let actions = backfill_result(&mut s, &clock, 59, Ok(full));
        assert!(actions.contains(&Action::Backfill {
            interval: Interval::H1,
            from: candle(Interval::H1, 1059, true).open_time
        }));
        assert_eq!(stale_reasons(&s, &clock).len(), 2, "no book, still filling");
        let last = backfill_result(&mut s, &clock, 1059, Ok(page(Interval::H1, 1059..1060)));
        assert!(!last.iter().any(|a| matches!(a, Action::Backfill { .. })));
        assert!(!stale_reasons(&s, &clock).contains(&StaleReasonView::SeriesGap));
    }

    #[test]
    fn a_candle_missed_ten_seconds_after_its_close_makes_the_data_stale_on_the_monotonic_clock() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        // The exchange clock reads the close of candle 59; candle 60 is due one hour later.
        let due = 3600_u64;
        clock.advance(Duration::from_secs(due + 10));
        s.apply(PollBookOk(), now(&clock));
        assert!(!s.view(now(&clock)).stale.stale, "inside the 10 s grace");
        clock.advance(Duration::from_secs(1));
        s.apply(PollBookOk(), now(&clock));
        assert_eq!(
            stale_reasons(&s, &clock),
            vec![StaleReasonView::CandleMissed]
        );
        // The candle arrives: fresh again.
        s.apply(
            MarketInput::Event(MarketEvent::Candle(candle(Interval::H1, 60, true))),
            now(&clock),
        );
        assert!(!s.view(now(&clock)).stale.stale);
    }

    #[test]
    fn a_wall_clock_jump_does_not_change_freshness() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        clock.advance(Duration::from_secs(2));
        s.apply(PollBookOk(), now(&clock));
        clock.set_wall(T0 + TimeDuration::days(30));
        assert!(!s.view(now(&clock)).stale.stale);
        clock.set_wall(T0 - TimeDuration::days(30));
        assert!(!s.view(now(&clock)).stale.stale);
    }

    #[test]
    fn a_not_trading_error_asks_for_the_pair_status_and_marks_the_data_stale_until_it_trades() {
        let (mut s, clock) = after_history(Interval::H1);
        s.apply(PollBookOk(), now(&clock));
        let not_trading = ExchangeError::pair_not_trading("BTC/USDT is halted");
        let actions = s.apply(MarketInput::PollBook(Err(not_trading)), now(&clock));
        assert!(actions.contains(&Action::RecheckPairStatus));
        assert_eq!(
            stale_reasons(&s, &clock),
            vec![StaleReasonView::PairNotTrading]
        );
        // Asked again later, not on every tick.
        assert!(s.apply(MarketInput::Tick, now(&clock)).is_empty());
        clock.advance(Duration::from_secs(30));
        s.apply(PollBookOk(), now(&clock));
        assert_eq!(
            s.apply(MarketInput::Tick, now(&clock)),
            vec![Action::RecheckPairStatus]
        );
        s.apply(MarketInput::PairStatus(Ok(true)), now(&clock));
        assert!(!s.view(now(&clock)).stale.stale);
    }

    fn live_candle(s: &mut MarketState, clock: &ManualClock, candle: Candle) -> Vec<Action> {
        s.apply(MarketInput::Event(MarketEvent::Candle(candle)), now(clock))
    }

    fn closes(actions: &[Action]) -> Vec<OffsetDateTime> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::CandleClosed { close_time } => Some(*close_time),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_new_own_interval_close_emits_candle_closed_exactly_once() {
        let (mut s, clock) = state(Interval::H1);
        load(&mut s, &clock, Interval::H1, history(Interval::H1, 10));
        let next = candle(Interval::H1, 10, true);
        let close_time = next.close_time;
        let first = live_candle(&mut s, &clock, next.clone());
        assert_eq!(
            first,
            vec![
                Action::Persist,
                Action::CandleClosed { close_time },
                Action::StartCycle { close_time }
            ]
        );
        // The same close replayed, or the same candle seen again by a poll, changes nothing.
        assert!(closes(&live_candle(&mut s, &clock, next)).is_empty());
    }

    #[test]
    fn forming_other_interval_and_older_candles_never_emit_candle_closed() {
        let (mut s, clock) = state(Interval::H1);
        load(&mut s, &clock, Interval::H1, history(Interval::H1, 10));
        load(&mut s, &clock, Interval::H4, history(Interval::H4, 10));
        let forming = live_candle(&mut s, &clock, candle(Interval::H1, 10, false));
        assert!(closes(&forming).is_empty());
        let longer = live_candle(&mut s, &clock, candle(Interval::H4, 10, true));
        assert!(
            closes(&longer).is_empty(),
            "a longer interval is not this Instance's"
        );
        let older = live_candle(&mut s, &clock, candle(Interval::H1, 3, true));
        assert!(closes(&older).is_empty());
    }

    fn starts(actions: &[Action]) -> Vec<OffsetDateTime> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::StartCycle { close_time } => Some(*close_time),
                _ => None,
            })
            .collect()
    }

    fn fetches(actions: &[Action]) -> usize {
        actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    Action::Backfill {
                        interval: Interval::H4,
                        ..
                    }
                )
            })
            .count()
    }

    /// The candle of `interval` that closes at `close_time`.
    fn closing_at(interval: Interval, close_time: OffsetDateTime) -> Candle {
        let mut candle = candle(interval, 0, true);
        candle.open_time = close_time - TimeDuration::seconds(interval.duration().as_secs() as i64);
        candle.close_time = close_time;
        candle
    }

    /// A 1h state holding every candle before the ones that close at [`T0`], where a 1h and a 4h
    /// candle close together; the clock reads one second after that.
    fn before_a_shared_close() -> (MarketState, ManualClock) {
        let (mut s, clock) = state(Interval::H1);
        for interval in [Interval::H1, Interval::H4] {
            let span = TimeDuration::seconds(interval.duration().as_secs() as i64);
            let past = (1..=10)
                .rev()
                .map(|n| closing_at(interval, T0 - span * n))
                .collect();
            load(&mut s, &clock, interval, past);
        }
        clock.set_wall(T0 + TimeDuration::seconds(1));
        (s, clock)
    }

    #[test]
    fn a_cycle_waits_for_the_longer_candle_that_closes_with_its_own() {
        let (mut s, clock) = before_a_shared_close();
        let own = live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        assert_eq!(closes(&own), [T0], "the close itself is told at once");
        assert!(starts(&own).is_empty());
        let longer = live_candle(&mut s, &clock, closing_at(Interval::H4, T0));
        assert_eq!(starts(&longer), [T0]);
        clock.advance(CYCLE_HOLD);
        let later = s.apply(MarketInput::Tick, now(&clock));
        assert!(starts(&later).is_empty(), "once");
    }

    #[test]
    fn a_longer_candle_that_comes_first_leaves_nothing_to_wait_for() {
        let (mut s, clock) = before_a_shared_close();
        let longer = live_candle(&mut s, &clock, closing_at(Interval::H4, T0));
        assert!(starts(&longer).is_empty());
        let own = live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        assert_eq!(starts(&own), [T0]);
    }

    #[test]
    fn a_close_the_longer_interval_does_not_share_starts_its_cycle_at_once() {
        let (mut s, clock) = before_a_shared_close();
        live_candle(&mut s, &clock, closing_at(Interval::H4, T0));
        live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        let next = T0 + TimeDuration::hours(1);
        clock.set_wall(next);
        let own = live_candle(&mut s, &clock, closing_at(Interval::H1, next));
        assert_eq!(starts(&own), [next]);
    }

    #[test]
    fn a_longer_candle_that_does_not_arrive_is_fetched_and_starts_the_cycle() {
        let (mut s, clock) = before_a_shared_close();
        live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        assert_eq!(fetches(&s.apply(MarketInput::Tick, now(&clock))), 0);
        clock.advance(LONGER_CANDLE_FETCH_AFTER);
        let asked = s.apply(MarketInput::Tick, now(&clock));
        let from = T0 - TimeDuration::hours(8);
        assert!(asked.contains(&Action::Backfill {
            interval: Interval::H4,
            from
        }));
        assert!(starts(&asked).is_empty());
        let answered = s.apply(
            MarketInput::Backfill {
                interval: Interval::H4,
                from,
                result: Ok(CandlePage {
                    candles: vec![closing_at(Interval::H4, T0)],
                    exchange_now: clock.now(),
                }),
            },
            now(&clock),
        );
        assert_eq!(starts(&answered), [T0]);
    }

    #[test]
    fn a_longer_candle_that_never_comes_ends_the_wait_before_the_close_counts_as_late() {
        let (mut s, clock) = before_a_shared_close();
        live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        // One second had passed when the close was learned.
        clock.advance(CYCLE_HOLD - Duration::from_millis(1_001));
        assert!(starts(&s.apply(MarketInput::Tick, now(&clock))).is_empty());
        clock.advance(Duration::from_millis(1));
        assert_eq!(starts(&s.apply(MarketInput::Tick, now(&clock))), [T0]);
        assert!(clock.now() - T0 <= CYCLE_HOLD);
    }

    #[test]
    fn a_newer_close_starts_the_held_cycle_first() {
        let (mut s, clock) = before_a_shared_close();
        live_candle(&mut s, &clock, closing_at(Interval::H1, T0));
        let next = T0 + TimeDuration::hours(1);
        let actions = live_candle(&mut s, &clock, closing_at(Interval::H1, next));
        assert_eq!(starts(&actions), [T0]);
        let longer = live_candle(&mut s, &clock, closing_at(Interval::H4, T0));
        assert_eq!(starts(&longer), [next]);
    }
}
