//! The async side of the market engine. It loads the trading rules and the warm-up history,
//! follows the live feed (polling while it is down or where the exchange has none), fills gaps
//! the state asks for, refreshes the rules every 60 minutes, measures the machine clock against
//! the exchange's at the start and every 5 minutes, and keeps the market snapshot file current
//! (research M9, M14, M15, M16, M19).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::instrument::WithSubscriber as _;

use crate::audit::market_store::SharedMarketStore;
use crate::audit::record::SeriesSnapshot;
use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
#[cfg(test)]
use crate::exchange::TradingRules;
use crate::exchange::{
    BookTop, Candle, CandleRange, ErrorCategory, ExchangeAdapter, ExchangeError, LiveFeed,
    MarketEvent,
};
use crate::market::health::{self, CLOCK_CHECK_EVERY};
use crate::market::snapshot::{self, MarketView};
use crate::market::state::{Action, BACKFILL_PAGE, MarketInput, MarketState, Now};

/// Trading rules are re-fetched this often (research M16).
pub const RULES_REFRESH: Duration = Duration::from_secs(60 * 60);

/// The snapshot is rewritten at least this often so readers can tell a live owner (research M19).
pub const HEARTBEAT: Duration = Duration::from_secs(1);

/// Changes reach the snapshot file at most this often, so a busy feed writes at most 5 times a
/// second (research M19); the heartbeat covers quiet spells.
const PERSIST_EVERY: Duration = Duration::from_millis(200);

/// How often the state is asked whether the market has gone quiet (research M15).
const TICK_EVERY: Duration = Duration::from_millis(250);

/// Without a live feed, bid/ask, the newest candles, and 24-hour volume are requested this often
/// (research M15).
pub const POLL_EVERY: Duration = Duration::from_secs(5);

/// Candles asked for per series when polling: the one that just closed and the forming one.
const POLL_CANDLES: u32 = 2;

/// The newest market view for readers in this process (the dashboard); `None` until the first
/// snapshot.
pub type SharedMarket = Arc<RwLock<Option<MarketView>>>;

/// Loading the rules and the warm-up history may take this long before the start is abandoned.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// How long warm-up waits before asking again after a rate-limited answer.
const RATE_LIMIT_PAUSE: Duration = Duration::from_secs(1);

/// Klines requested per required series: 200 closed candles plus the one that may still be open.
const WARM_UP_FETCH: u32 = 201;

/// A candle of the Instance's own interval closed: what the audit cycle needs, copied by value when
/// its cycle may start (003 research A8, A16).
#[derive(Debug, Clone)]
pub struct CandleClose {
    pub close_time: OffsetDateTime,
    pub view: MarketView,
    pub series: Vec<SeriesSnapshot>,
    /// Every required series as the agents are shown it (feature 004).
    pub candles: std::collections::BTreeMap<Interval, super::agent_view::AgentSeries>,
}

/// One observation of the Instance's pair, in the order the driver saw it (006 research E4). The
/// execution task follows these to fill resting orders and watch stops and targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketTick {
    /// A new best bid/ask.
    Book(BookTop),
    /// The forming candle of the Instance's own interval.
    Forming(Candle),
    /// A candle of the Instance's own interval closed.
    Closed(Candle),
    /// The data turned stale at `since`; resting orders are not evaluated on stale quotes.
    Stale { since: OffsetDateTime },
    /// The data is fresh again.
    Fresh,
}

#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub exchange: Exchange,
    pub pair: Pair,
    pub interval: Interval,
    pub snapshot_path: PathBuf,
    pub heartbeat: Duration,
    /// Bound on loading rules and history together, rate-limit pauses included (FR-014).
    pub load_timeout: Duration,
    /// Where each written view is also published for readers in this process.
    pub sink: Option<SharedMarket>,
    /// Where each own-interval candle close is forwarded for the audit cycle runner.
    pub closes: Option<mpsc::UnboundedSender<CandleClose>>,
    /// Where the Instance pair's book, forming and closed candles, and stale/fresh changes go, in
    /// feed order. The driver awaits room, so nothing (a close above all) is ever dropped; a
    /// consumer that never reads slows the driver. `None` sends nothing.
    pub ticks: Option<mpsc::Sender<MarketTick>>,
    /// Where closed candles and best bid/ask observations are kept as they arrive (003 A15).
    pub market_store: Option<SharedMarketStore>,
    /// Where the driver task's events (operational log) go; `None` keeps the current dispatcher.
    pub dispatch: Option<tracing::Dispatch>,
}

impl DriverConfig {
    pub fn new(exchange: Exchange, pair: Pair, interval: Interval, snapshot_path: PathBuf) -> Self {
        Self {
            exchange,
            pair,
            interval,
            snapshot_path,
            heartbeat: HEARTBEAT,
            load_timeout: LOAD_TIMEOUT,
            sink: None,
            closes: None,
            ticks: None,
            market_store: None,
            dispatch: None,
        }
    }

    /// The Instance interval and the next longer one.
    fn required_series(&self) -> Vec<Interval> {
        std::iter::once(self.interval)
            .chain(self.interval.next_longer())
            .collect()
    }
}

/// What the Operator can see now for `rules` before any history is loaded (tests and the status
/// view share this with the live path).
#[cfg(test)]
pub(crate) fn build_view(
    config: &DriverConfig,
    rules: &TradingRules,
    now: OffsetDateTime,
) -> MarketView {
    MarketState::new(
        config.exchange,
        config.pair.clone(),
        config.interval,
        rules.clone(),
    )
    .view(Now {
        wall: now,
        mono: Duration::ZERO,
    })
}

struct Shared {
    config: DriverConfig,
    clock: Arc<dyn Clock>,
    state: Mutex<MarketState>,
    /// Set when the state changed since the snapshot was last written.
    dirty: AtomicBool,
    /// What the last snapshot said, so each transition is logged once.
    logged: Mutex<Logged>,
    /// Ticks waiting to be sent, and the staleness last announced.
    outbox: Mutex<Outbox>,
}

#[derive(Default)]
struct Outbox {
    pending: Vec<MarketTick>,
    stale: bool,
}

/// The conditions whose changes are worth a log line.
#[derive(Default)]
struct Logged {
    stale: bool,
    clock_blocking: bool,
    warm_up_complete: bool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, MarketState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> Now {
        Now {
            wall: self.clock.now(),
            mono: self.clock.monotonic(),
        }
    }

    fn view(&self) -> MarketView {
        self.state().view(self.now())
    }

    /// Hand a close to the audit cycle runner, with the market as it is right now.
    fn forward_close(&self, close_time: OffsetDateTime) {
        let Some(closes) = &self.config.closes else {
            return;
        };
        let (view, series, candles) = {
            let state = self.state();
            let candles = state
                .warm_up()
                .required()
                .iter()
                .filter_map(|interval| {
                    let closed = state.series(*interval)?.closed();
                    Some((*interval, super::agent_view::AgentSeries::of(closed.iter())))
                })
                .collect();
            (state.view(self.now()), state.audit_series(), candles)
        };
        // A runner that has gone (halted or stopping) simply stops hearing about closes.
        let _ = closes.send(CandleClose {
            close_time,
            view,
            series,
            candles,
        });
    }

    /// Fold `input` in; a change is written out by the next [`Shared::flush`] or heartbeat.
    fn apply(&self, input: MarketInput) -> Vec<Action> {
        let observed = self.observed(&input);
        let actions = self.state().apply(input, self.now());
        if actions.contains(&Action::Persist) {
            self.dirty.store(true, Ordering::Relaxed);
        }
        self.keep_raw_data();
        self.queue_ticks(observed, &actions);
        actions
    }

    /// Whether anyone listens for ticks.
    fn ticking(&self) -> bool {
        self.config.ticks.as_ref().is_some_and(|t| !t.is_closed())
    }

    /// The book and forming candle of the Instance's own interval that `input` carries.
    fn observed(&self, input: &MarketInput) -> Vec<MarketTick> {
        if !self.ticking() {
            return Vec::new();
        }
        let forming = |candle: &Candle| {
            (!candle.closed && candle.interval == self.config.interval)
                .then(|| MarketTick::Forming(candle.clone()))
        };
        match input {
            MarketInput::Event(MarketEvent::Book(book)) | MarketInput::PollBook(Ok(book)) => {
                vec![MarketTick::Book(book.clone())]
            }
            MarketInput::Event(MarketEvent::Candle(candle)) => {
                forming(candle).into_iter().collect()
            }
            MarketInput::PollCandles {
                result: Ok(page), ..
            } => page.candles.iter().filter_map(forming).collect(),
            _ => Vec::new(),
        }
    }

    /// Line up, after the state took `input` in: what it carried, each candle it closed, and a
    /// change of staleness.
    fn queue_ticks(&self, observed: Vec<MarketTick>, actions: &[Action]) {
        if !self.ticking() {
            return;
        }
        let now = self.now();
        let (closed, stale) = {
            let state = self.state();
            let closed: Vec<Candle> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::CandleClosed { close_time } => state
                        .series(self.config.interval)?
                        .closed()
                        .iter()
                        .rev()
                        .find(|candle| candle.close_time == *close_time)
                        .cloned(),
                    _ => None,
                })
                .collect();
            (closed, state.is_stale(now))
        };
        let mut outbox = self.outbox.lock().unwrap_or_else(|e| e.into_inner());
        outbox.pending.extend(observed);
        outbox
            .pending
            .extend(closed.into_iter().map(MarketTick::Closed));
        if stale != outbox.stale {
            outbox.stale = stale;
            outbox.pending.push(if stale {
                MarketTick::Stale { since: now.wall }
            } else {
                MarketTick::Fresh
            });
        }
    }

    /// Send the queued ticks, in order. Waits for room rather than dropping one.
    async fn send_ticks(&self) {
        let Some(ticks) = &self.config.ticks else {
            return;
        };
        let pending = std::mem::take(
            &mut self
                .outbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending,
        );
        for tick in pending {
            if ticks.send(tick).await.is_err() {
                // The consumer has gone; `ticking` stops further queuing.
                return;
            }
        }
    }

    /// Hand the raw market data the state now holds to the market store: every closed candle not
    /// yet stored, and the best bid/ask. The store throttles and reports its own failures, so
    /// nothing here can stop the market.
    fn keep_raw_data(&self) {
        let Some(store) = &self.config.market_store else {
            return;
        };
        let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
        let state = self.state();
        for interval in self.config.required_series() {
            let Some(series) = state.series(interval) else {
                continue;
            };
            for candle in series.closed() {
                store.record_candle(candle);
            }
        }
        if let Some(book) = state.book() {
            store.record_book(book);
        }
    }

    fn write_snapshot(&self) {
        self.dirty.store(false, Ordering::Relaxed);
        let view = self.view();
        self.log_transitions(&view);
        if let Err(error) = snapshot::write(&self.config.snapshot_path, &view) {
            tracing::warn!(
                path = %self.config.snapshot_path.display(),
                cause = %error,
                "storage warning"
            );
        }
        if let Some(sink) = &self.config.sink {
            *sink.write().unwrap_or_else(|e| e.into_inner()) = Some(view);
        }
    }

    /// Say once when the data turns stale or fresh, the clock goes out of tolerance or back, and
    /// warm-up completes (research M21). Pairs only; no exchange symbol is logged here.
    fn log_transitions(&self, view: &MarketView) {
        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        if view.stale.stale != logged.stale {
            if view.stale.stale {
                tracing::warn!(
                    pair = %view.pair,
                    reasons = ?view.stale.reasons,
                    "market data stale"
                );
            } else {
                tracing::info!(pair = %view.pair, "market data fresh");
            }
            logged.stale = view.stale.stale;
        }
        if view.clock.blocking != logged.clock_blocking {
            if view.clock.blocking {
                tracing::warn!(
                    offset_ms = ?view.clock.offset_ms,
                    "machine clock is out of tolerance or unknown; entries blocked"
                );
            } else {
                tracing::info!(offset_ms = ?view.clock.offset_ms, "machine clock is within tolerance");
            }
            logged.clock_blocking = view.clock.blocking;
        }
        if view.warm_up.complete && !logged.warm_up_complete {
            tracing::info!(pair = %view.pair, "warm-up complete");
        }
        logged.warm_up_complete = view.warm_up.complete;
    }

    fn flush(&self) {
        if self.dirty.load(Ordering::Relaxed) {
            self.write_snapshot();
        }
    }
}

/// Which part of loading the market failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Rules,
    History,
}

#[derive(Debug)]
pub struct StartError {
    pub stage: Stage,
    pub error: ExchangeError,
}

/// Owns the background task that keeps rules and the snapshot current.
pub struct MarketDriver {
    shared: Arc<Shared>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl MarketDriver {
    /// Load the trading rules and the warm-up history (an error here ends the start), write the
    /// first snapshot, and begin refreshing. A short history is not an error: the Instance runs
    /// with a countdown. The caller bounds the whole call (rate-limit pauses included).
    pub async fn start<E: ExchangeAdapter>(
        exchange: Arc<E>,
        clock: Arc<dyn Clock>,
        config: DriverConfig,
    ) -> Result<Self, StartError> {
        let bound = config.load_timeout;
        let rate_limited = AtomicBool::new(false);
        let loading = load(&exchange, clock, config, &rate_limited);
        let (shared, startup) = match tokio::time::timeout(bound, loading).await {
            Ok(loaded) => loaded?,
            Err(_) => {
                let (category, why) = if rate_limited.load(Ordering::Relaxed) {
                    (
                        ErrorCategory::RateLimited,
                        "exchange is rate limiting requests",
                    )
                } else {
                    (
                        ErrorCategory::TemporarilyUnavailable,
                        "the exchange did not answer in time",
                    )
                };
                return Err(StartError {
                    stage: Stage::History,
                    error: ExchangeError::new(
                        category,
                        format!(
                            "market history could not be loaded within {} seconds ({why})",
                            bound.as_secs()
                        ),
                    ),
                });
            }
        };
        let (stop, stopped) = oneshot::channel();
        // Timers start now, not when the task is first polled.
        let begun = tokio::time::Instant::now();
        let mut refresh = tokio::time::interval_at(begun + RULES_REFRESH, RULES_REFRESH);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let heartbeat = shared.config.heartbeat;
        let mut beat = tokio::time::interval_at(begun + heartbeat, heartbeat);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let feed = follow_feed(&shared, exchange.as_ref()).await;
        let timers = Timers {
            clock: interval_after(begun, CLOCK_CHECK_EVERY),
            refresh,
            beat,
            tick: interval_after(begun, TICK_EVERY),
            flush: interval_after(begun, PERSIST_EVERY),
            poll: tokio::time::interval(POLL_EVERY),
        };
        let polling = feed.is_none();
        let dispatch = shared
            .config
            .dispatch
            .clone()
            .unwrap_or_else(|| tracing::dispatcher::get_default(tracing::Dispatch::clone));
        let task = tokio::spawn(
            run(
                Arc::clone(&shared),
                exchange,
                stopped,
                feed,
                polling,
                startup,
                timers,
            )
            .with_subscriber(dispatch),
        );
        Ok(Self { shared, stop, task })
    }

    /// The market as it is right now.
    pub fn view(&self) -> MarketView {
        self.shared.view()
    }

    /// End the background task and wait for it.
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// Load the rules and the warm-up history and write the first snapshot. A short history is not
/// an error: the Instance runs with a countdown.
async fn load<E: ExchangeAdapter>(
    exchange: &Arc<E>,
    clock: Arc<dyn Clock>,
    config: DriverConfig,
    rate_limited: &AtomicBool,
) -> Result<(Arc<Shared>, Vec<Action>), StartError> {
    let mut startup = Vec::new();
    let rules = exchange
        .trading_rules(&config.pair)
        .await
        .map_err(|error| StartError {
            stage: Stage::Rules,
            error,
        })?;
    tracing::info!(pair = %config.pair, "trading rules loaded");
    let state = MarketState::new(config.exchange, config.pair.clone(), config.interval, rules);
    let shared = Arc::new(Shared {
        config,
        clock,
        state: Mutex::new(state),
        dirty: AtomicBool::new(false),
        logged: Mutex::new(Logged::default()),
        outbox: Mutex::new(Outbox::default()),
    });
    check_clock(&shared, exchange.as_ref()).await;
    for interval in shared.config.required_series() {
        let page = loop {
            let range = CandleRange::Latest {
                count: WARM_UP_FETCH,
            };
            match exchange.candles(&shared.config.pair, interval, range).await {
                Ok(page) => break page,
                // The adapter is pausing itself; the bound on the whole load ends the wait.
                Err(error) if error.category == ErrorCategory::RateLimited => {
                    rate_limited.store(true, Ordering::Relaxed);
                    tracing::warn!(%interval, "history request rate limited; waiting");
                    tokio::time::sleep(RATE_LIMIT_PAUSE).await;
                }
                Err(error) => {
                    return Err(StartError {
                        stage: Stage::History,
                        error,
                    });
                }
            }
        };
        rate_limited.store(false, Ordering::Relaxed);
        let actions = shared.apply(MarketInput::History {
            interval,
            candles: page.candles,
            exchange_now: page.exchange_now,
        });
        // A hole in the history is filled once the driver runs.
        startup.extend(actions);
    }
    tracing::info!(pair = %shared.config.pair, "history loaded");
    shared.write_snapshot();
    Ok((shared, startup))
}

fn interval_after(begun: tokio::time::Instant, period: Duration) -> tokio::time::Interval {
    let mut timer = tokio::time::interval_at(begun + period, period);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    timer
}

/// Subscribe when the exchange has a real-time feed; otherwise (or when it cannot be opened) the
/// caller polls from the start.
async fn follow_feed<E: ExchangeAdapter>(shared: &Shared, exchange: &E) -> Option<LiveFeed> {
    if !exchange.capabilities().realtime {
        return None;
    }
    let intervals = shared.config.required_series();
    match exchange.subscribe(&shared.config.pair, &intervals).await {
        Ok(feed) => {
            shared.apply(MarketInput::Event(MarketEvent::Connected));
            shared.write_snapshot();
            Some(feed)
        }
        Err(error) => {
            tracing::warn!(%error, "cannot open the live feed; polling instead");
            None
        }
    }
}

/// The next live event; never resolves when there is no feed.
async fn next_event(feed: &mut Option<LiveFeed>) -> Option<MarketEvent> {
    match feed {
        Some(feed) => feed.recv().await,
        None => std::future::pending().await,
    }
}

struct Timers {
    clock: tokio::time::Interval,
    refresh: tokio::time::Interval,
    beat: tokio::time::Interval,
    tick: tokio::time::Interval,
    flush: tokio::time::Interval,
    poll: tokio::time::Interval,
}

/// Measure the machine clock against the exchange's. A failed request leaves the offset unknown
/// until the next period (FR-025).
async fn check_clock<E: ExchangeAdapter>(shared: &Shared, exchange: &E) {
    let time = exchange.exchange_time().await;
    match &time {
        Ok(time) => tracing::debug!(offset_ms = health::offset_ms(time), "clock checked"),
        Err(error) => tracing::warn!(%error, "cannot read the exchange time; clock offset unknown"),
    }
    shared.apply(MarketInput::ClockChecked(time));
}

/// Read whether the pair still trades; what the answer asks for follows.
async fn recheck_pair<E: ExchangeAdapter>(shared: &Shared, exchange: &E) -> Vec<Action> {
    let status = exchange.pair_trading(&shared.config.pair).await;
    shared.apply(MarketInput::PairStatus(status))
}

async fn request_book<E: ExchangeAdapter>(shared: &Shared, exchange: &E) {
    let book = exchange.book_top(&shared.config.pair).await;
    shared.apply(MarketInput::PollBook(book));
}

/// One round of polling: bid/ask, 24-hour volume, and the newest candles of each series. What the
/// answers ask for (a gap to fill, the pair's status) is returned.
async fn poll_once<E: ExchangeAdapter>(shared: &Shared, exchange: &E) -> Vec<Action> {
    let book = exchange.book_top(&shared.config.pair).await;
    let mut actions = shared.apply(MarketInput::PollBook(book));
    let volume = exchange.volume_24h(&shared.config.pair).await;
    actions.extend(shared.apply(MarketInput::PollVolume(volume)));
    for interval in shared.config.required_series() {
        let range = CandleRange::Latest {
            count: POLL_CANDLES,
        };
        let result = exchange.candles(&shared.config.pair, interval, range).await;
        actions.extend(shared.apply(MarketInput::PollCandles { interval, result }));
    }
    actions
}

/// Carry out what the state asked for, including what answering it asks for in turn.
async fn dispatch<E: ExchangeAdapter>(
    shared: &Shared,
    exchange: &E,
    actions: Vec<Action>,
    polling: &mut bool,
) {
    let mut queue = std::collections::VecDeque::from(actions);
    while let Some(action) = queue.pop_front() {
        match action {
            Action::Persist => {}
            Action::RequestBook => request_book(shared, exchange).await,
            Action::StartPolling => *polling = true,
            Action::StopPolling => *polling = false,
            Action::Backfill { interval, from } => {
                tracing::info!(%interval, %from, "filling candles");
                let range = CandleRange::From {
                    start: from,
                    count: BACKFILL_PAGE,
                };
                let result = exchange.candles(&shared.config.pair, interval, range).await;
                match &result {
                    Ok(page) => tracing::info!(
                        %interval,
                        count = page.candles.len(),
                        "candle backfill page received"
                    ),
                    Err(error) => {
                        tracing::warn!(%interval, %error, "cannot fill candles; will retry");
                    }
                }
                queue.extend(shared.apply(MarketInput::Backfill {
                    interval,
                    from,
                    result,
                }));
            }
            Action::RecheckPairStatus => queue.extend(recheck_pair(shared, exchange).await),
            Action::CandleClosed { .. } => {
                // The tick for this close goes first, so a consumer of both has the candle
                // before the close that reports it.
                shared.send_ticks().await;
            }
            Action::StartCycle { close_time } => shared.forward_close(close_time),
        }
    }
}

async fn run<E: ExchangeAdapter>(
    shared: Arc<Shared>,
    exchange: Arc<E>,
    mut stopped: oneshot::Receiver<()>,
    mut feed: Option<LiveFeed>,
    mut polling: bool,
    startup: Vec<Action>,
    mut timers: Timers,
) {
    dispatch(&shared, exchange.as_ref(), startup, &mut polling).await;
    shared.send_ticks().await;
    loop {
        tokio::select! {
            _ = &mut stopped => {
                // Closing the feed ends the connection and every reconnect attempt (US4-7).
                if let Some(feed) = feed.as_mut() {
                    feed.close();
                }
                return;
            }
            event = next_event(&mut feed) => {
                let actions = match event {
                    Some(event) => {
                        match &event {
                            MarketEvent::Connected => tracing::info!("live feed connected"),
                            MarketEvent::Disconnected { .. } => {
                                tracing::info!("live feed lost; reconnecting while polling");
                            }
                            _ => {}
                        }
                        shared.apply(MarketInput::Event(event))
                    }
                    // The adapter ended the feed for good; keep the data coming by polling.
                    None => {
                        feed = None;
                        shared.apply(MarketInput::Event(MarketEvent::Disconnected {
                            since: shared.clock.now(),
                        }))
                    }
                };
                dispatch(&shared, exchange.as_ref(), actions, &mut polling).await;
            }
            _ = timers.refresh.tick() => {
                let refreshed = exchange.trading_rules(&shared.config.pair).await;
                if let Err(error) = &refreshed {
                    tracing::warn!(
                        pair = %shared.config.pair,
                        %error,
                        "cannot refresh the trading rules; keeping the last good ones"
                    );
                }
                shared.apply(MarketInput::Rules(refreshed));
                let actions = recheck_pair(&shared, exchange.as_ref()).await;
                dispatch(&shared, exchange.as_ref(), actions, &mut polling).await;
                shared.write_snapshot();
            }
            _ = timers.clock.tick() => {
                check_clock(&shared, exchange.as_ref()).await;
                let actions = recheck_pair(&shared, exchange.as_ref()).await;
                dispatch(&shared, exchange.as_ref(), actions, &mut polling).await;
                shared.write_snapshot();
            }
            _ = timers.beat.tick() => shared.write_snapshot(),
            _ = timers.tick.tick() => {
                let actions = shared.apply(MarketInput::Tick);
                dispatch(&shared, exchange.as_ref(), actions, &mut polling).await;
            }
            _ = timers.flush.tick() => shared.flush(),
            _ = timers.poll.tick(), if polling => {
                let actions = poll_once(&shared, exchange.as_ref()).await;
                dispatch(&shared, exchange.as_ref(), actions, &mut polling).await;
            }
        }
        shared.send_ticks().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::exchange::fake::{Call, FakeExchange};
    use crate::exchange::{ErrorCategory, FeeSchedule, FeeSource};
    use rust_decimal::Decimal;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn pair() -> Pair {
        "BTC/USDT".parse().unwrap()
    }

    fn rules(price_step: i64, fetched_at: OffsetDateTime) -> TradingRules {
        TradingRules {
            pair: pair(),
            price_increment: Decimal::new(price_step, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at,
        }
    }

    struct Setup {
        clock: Arc<ManualClock>,
        exchange: Arc<FakeExchange>,
        config: DriverConfig,
        _dir: tempfile::TempDir,
    }

    fn setup() -> Setup {
        let clock = Arc::new(ManualClock::new(T0));
        let exchange = Arc::new(FakeExchange::new(clock.clone()));
        exchange.add_pair(&pair(), true);
        exchange.set_rules(rules(1, T0));
        let dir = tempfile::tempdir().unwrap();
        let mut config = DriverConfig::new(
            Exchange::Binance,
            pair(),
            Interval::H1,
            dir.path().join("x.market.json"),
        );
        config.heartbeat = Duration::from_secs(600);
        Setup {
            clock,
            exchange,
            config,
            _dir: dir,
        }
    }

    async fn pass(clock: &ManualClock, by: Duration) {
        clock.advance(by);
        tokio::time::advance(by).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
    }

    fn written(config: &DriverConfig) -> MarketView {
        snapshot::read(&config.snapshot_path).unwrap().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn rules_are_fetched_once_at_start_and_the_first_snapshot_is_written() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(s.exchange.call_count(Call::TradingRules), 1);
        let view = written(&s.config);
        assert_eq!(view.pair, pair());
        assert_eq!(view.rules.price_increment, Decimal::new(1, 2));
        assert_eq!(view.rules.fetched_at, T0);
        assert!(view.entries_blocked, "no data yet blocks entries");
        let required: Vec<_> = view.warm_up.series.iter().map(|s| s.interval).collect();
        assert_eq!(required, [Interval::H1, Interval::H4]);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn rules_are_refetched_every_sixty_minutes() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_secs(59 * 60)).await;
        assert_eq!(s.exchange.call_count(Call::TradingRules), 1);

        let refreshed = T0 + time::Duration::minutes(60);
        s.exchange.set_rules(rules(5, refreshed));
        pass(&s.clock, Duration::from_secs(60)).await;
        assert_eq!(s.exchange.call_count(Call::TradingRules), 2);
        assert_eq!(driver.view().rules.price_increment, Decimal::new(5, 2));
        assert_eq!(driver.view().rules.fetched_at, refreshed);

        pass(&s.clock, Duration::from_secs(60 * 60)).await;
        assert_eq!(s.exchange.call_count(Call::TradingRules), 3);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_refresh_keeps_the_last_good_rules() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        s.exchange.inject_error(
            Call::TradingRules,
            ExchangeError::new(ErrorCategory::TemporarilyUnavailable, "down"),
            1,
        );
        pass(&s.clock, Duration::from_secs(60 * 60)).await;
        assert_eq!(s.exchange.call_count(Call::TradingRules), 2);
        let view = driver.view();
        assert_eq!(view.rules.fetched_at, T0, "the last good rules are kept");
        assert_eq!(view.rules.price_increment, Decimal::new(1, 2));
        assert!(!view.rules.stale);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn rules_not_refreshed_for_over_24_hours_are_reported_stale_in_the_snapshot() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        s.exchange.inject_error(
            Call::TradingRules,
            ExchangeError::new(ErrorCategory::TemporarilyUnavailable, "down"),
            100,
        );
        for _ in 0..24 {
            pass(&s.clock, Duration::from_secs(60 * 60)).await;
        }
        assert!(!written(&s.config).rules.stale, "exactly 24 hours is fresh");
        pass(&s.clock, Duration::from_secs(10 * 60)).await;
        let view = written(&s.config);
        assert!(view.rules.stale);
        assert_eq!(view.rules.age_seconds, 24 * 3600 + 600);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_loading_the_first_rules_is_returned() {
        let s = setup();
        s.exchange.inject_error(
            Call::TradingRules,
            ExchangeError::unreachable("timed out"),
            1,
        );
        let err = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.stage, Stage::Rules);
        assert_eq!(err.error.message, "timed out");
        assert!(!s.config.snapshot_path.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn the_heartbeat_rewrites_the_snapshot() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let first = written(&s.config).written_at;
        pass(&s.clock, Duration::from_secs(601)).await;
        assert!(written(&s.config).written_at > first);
        driver.stop().await;
    }

    fn closed_candles(interval: Interval, count: i64) -> Vec<crate::exchange::Candle> {
        use crate::exchange::RawCandle;
        let span = time::Duration::seconds(interval.duration().as_secs() as i64);
        (1..=count)
            .map(|n| {
                let open_time = T0 - span * i32::try_from(n).unwrap();
                crate::exchange::Candle::new(RawCandle {
                    interval,
                    open_time,
                    close_time: open_time + span,
                    open: Decimal::from(100),
                    high: Decimal::from(110),
                    low: Decimal::from(99),
                    close: Decimal::from(100) + Decimal::from(n % 7),
                    volume: Decimal::from(5),
                    closed: true,
                })
                .unwrap()
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn warm_up_loads_both_series_and_reports_complete() {
        let s = setup();
        s.exchange
            .set_history(&pair(), Interval::H1, closed_candles(Interval::H1, 250));
        s.exchange
            .set_history(&pair(), Interval::H4, closed_candles(Interval::H4, 205));
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let view = driver.view();
        assert!(view.warm_up.complete);
        assert!(view.indicators[&Interval::H4].sma200.value().is_some());
        assert_eq!(s.exchange.call_count(Call::Candles), 2);
        assert!(
            !view.entries_blocked || view.stale.stale,
            "still blocked by missing live data"
        );
        assert_eq!(written(&s.config).warm_up, view.warm_up);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_short_history_starts_with_a_countdown_and_an_empty_one_too() {
        let s = setup();
        s.exchange
            .set_history(&pair(), Interval::H1, closed_candles(Interval::H1, 40));
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let view = driver.view();
        assert!(!view.warm_up.complete);
        let remaining: Vec<u32> = view.warm_up.series.iter().map(|w| w.remaining).collect();
        assert_eq!(remaining, vec![160, 200]);
        assert_eq!(view.warm_up.estimate_seconds, Some(200 * 4 * 3600));
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limited_history_is_retried_until_it_succeeds() {
        let s = setup();
        s.exchange.inject_error(
            Call::Candles,
            ExchangeError::new(ErrorCategory::RateLimited, "slow down"),
            3,
        );
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(
            s.exchange.call_count(Call::Candles),
            5,
            "three refusals, then both series"
        );
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn history_still_rate_limited_at_the_bound_fails_the_start() {
        let s = setup();
        s.exchange.inject_error(
            Call::Candles,
            ExchangeError::new(ErrorCategory::RateLimited, "slow down"),
            1000,
        );
        let err = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.stage, Stage::History);
        assert_eq!(err.error.category, ErrorCategory::RateLimited);
        assert_eq!(
            err.error.message,
            "market history could not be loaded within 60 seconds (exchange is rate limiting requests)"
        );
        assert!(!s.config.snapshot_path.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn a_history_failure_other_than_rate_limiting_is_returned_at_once() {
        let s = setup();
        s.exchange
            .inject_error(Call::Candles, ExchangeError::unreachable("down"), 1);
        let err = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.stage, Stage::History);
        assert_eq!(err.error.message, "down");
    }

    fn book(bid: i64, ask: i64) -> crate::exchange::BookTop {
        crate::exchange::BookTop::new(Decimal::from(bid), Decimal::from(ask), T0).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn live_events_reach_the_view_and_are_persisted_within_a_second() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(s.exchange.call_count(Call::Subscribe), 1);
        assert_eq!(driver.view().feed.state, snapshot::FeedStateView::Live);
        assert!(s.exchange.inject_event(MarketEvent::Book(book(99, 101))));
        pass(&s.clock, Duration::from_millis(300)).await;
        let on_disk = written(&s.config);
        assert_eq!(on_disk.book.unwrap().ask, Decimal::from(101));
        assert!(!on_disk.stale.stale);
        assert_eq!(
            on_disk.last_received.bid_ask,
            driver.view().last_received.bid_ask
        );
        driver.stop().await;
        assert!(s.exchange.feed_closed(), "stopping closes the subscription");
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_feed_writes_at_most_five_times_a_second() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let first = written(&s.config).written_at;
        for n in 0..50 {
            s.exchange
                .inject_event(MarketEvent::Book(book(99, 101 + n % 3)));
        }
        pass(&s.clock, Duration::from_millis(100)).await;
        assert_eq!(
            written(&s.config).written_at,
            first,
            "coalesced, not per event"
        );
        pass(&s.clock, Duration::from_millis(200)).await;
        assert!(written(&s.config).written_at > first);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_live_market_is_asked_for_bid_ask_once() {
        let s = setup();
        s.exchange
            .set_book(&pair(), Decimal::from(50), Decimal::from(51))
            .unwrap();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(s.exchange.call_count(Call::BookTop), 0);
        pass(&s.clock, Duration::from_millis(5250)).await;
        assert_eq!(s.exchange.call_count(Call::BookTop), 1);
        assert_eq!(driver.view().book.unwrap().bid, Decimal::from(50));
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn without_real_time_data_the_market_is_polled_from_the_start() {
        let clock = Arc::new(ManualClock::new(T0));
        let exchange = Arc::new(FakeExchange::new(clock.clone()).with_realtime(false));
        exchange.add_pair(&pair(), true);
        exchange.set_rules(rules(1, T0));
        exchange
            .set_book(&pair(), Decimal::from(50), Decimal::from(51))
            .unwrap();
        exchange.set_volume(&pair(), Decimal::ZERO, Decimal::from(900));
        let dir = tempfile::tempdir().unwrap();
        let mut config = DriverConfig::new(
            Exchange::Binance,
            pair(),
            Interval::H1,
            dir.path().join("x.market.json"),
        );
        config.heartbeat = Duration::from_secs(600);
        let driver = MarketDriver::start(exchange.clone(), clock.clone(), config.clone())
            .await
            .unwrap();
        assert_eq!(exchange.call_count(Call::Subscribe), 0);
        pass(&clock, Duration::from_millis(500)).await;
        let view = driver.view();
        assert_eq!(view.feed.state, snapshot::FeedStateView::PollingOnly);
        assert_eq!(view.book.unwrap().ask, Decimal::from(51));
        assert_eq!(view.volume.last_24h, Some(Decimal::from(900)));
        let polled = exchange.call_count(Call::BookTop);
        pass(&clock, Duration::from_secs(5)).await;
        assert_eq!(exchange.call_count(Call::BookTop), polled + 1);
        driver.stop().await;
    }

    fn candle_at(interval: Interval, open_time: OffsetDateTime) -> crate::exchange::Candle {
        use crate::exchange::RawCandle;
        let span = time::Duration::seconds(interval.duration().as_secs() as i64);
        crate::exchange::Candle::new(RawCandle {
            interval,
            open_time,
            close_time: open_time + span,
            open: Decimal::from(100),
            high: Decimal::from(110),
            low: Decimal::from(99),
            close: Decimal::from(101),
            volume: Decimal::from(5),
            closed: true,
        })
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_feed_is_polled_and_the_missed_candles_are_backfilled_on_return() {
        let s = setup();
        s.exchange
            .set_history(&pair(), Interval::H1, closed_candles(Interval::H1, 250));
        s.exchange
            .set_history(&pair(), Interval::H4, closed_candles(Interval::H4, 205));
        s.exchange
            .set_book(&pair(), Decimal::from(50), Decimal::from(51))
            .unwrap();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert!(
            s.exchange
                .inject_event(MarketEvent::Disconnected { since: T0 })
        );
        pass(&s.clock, Duration::from_millis(500)).await;
        let view = driver.view();
        assert_eq!(
            view.feed.state,
            snapshot::FeedStateView::ReconnectingPolling
        );
        assert_eq!(view.feed.attempt, 1);
        let polled = s.exchange.call_count(Call::BookTop);
        pass(&s.clock, Duration::from_secs(5)).await;
        assert_eq!(s.exchange.call_count(Call::BookTop), polled + 1);

        // Three hourly candles close while the feed is down.
        for n in 0..3 {
            s.exchange.push_candle(
                &pair(),
                candle_at(Interval::H1, T0 + time::Duration::hours(n)),
            );
        }
        pass(&s.clock, Duration::from_secs(3 * 3600)).await;
        pass(&s.clock, Duration::from_millis(100)).await;
        let closed = |view: &MarketView| view.warm_up.series[0].closed;
        assert_eq!(
            closed(&driver.view()),
            204,
            "polling and gap filling got them all"
        );

        let asked = s.exchange.call_count(Call::Candles);
        assert!(s.exchange.inject_event(MarketEvent::Connected));
        pass(&s.clock, Duration::from_millis(300)).await;
        let view = driver.view();
        assert_eq!(view.feed.state, snapshot::FeedStateView::Live);
        assert!(
            s.exchange.call_count(Call::Candles) > asked,
            "recovery refills from the last closed candle"
        );
        assert_eq!(closed(&view), 204);
        assert!(
            !view
                .stale
                .reasons
                .contains(&snapshot::StaleReasonView::SeriesGap)
        );
        driver.stop().await;
        assert!(s.exchange.feed_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn written_views_are_also_published_to_the_in_process_sink() {
        let mut s = setup();
        let sink: SharedMarket = Arc::default();
        s.config.sink = Some(Arc::clone(&sink));
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(sink.read().unwrap().as_ref().unwrap().pair, pair());
        driver.stop().await;
    }

    fn offset(ms: i64) -> time::Duration {
        time::Duration::milliseconds(ms)
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_is_measured_at_start_and_flagged_beyond_one_second() {
        let s = setup();
        s.exchange.set_exchange_offset(offset(1500));
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(s.exchange.call_count(Call::ExchangeTime), 1);
        let view = driver.view();
        assert_eq!(view.clock.offset_ms, Some(1500));
        assert_eq!(view.clock.checked_at, Some(T0));
        assert!(view.clock.blocking);
        assert!(view.entries_blocked);
        assert!(
            view.blocking_reasons
                .contains(&snapshot::BlockingReasonView::ClockBeyondTolerance)
        );
        assert_eq!(written(&s.config).clock.offset_ms, Some(1500));
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_is_measured_again_every_five_minutes_and_a_flag_clears() {
        let s = setup();
        s.exchange.set_exchange_offset(offset(1500));
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_secs(299)).await;
        assert_eq!(s.exchange.call_count(Call::ExchangeTime), 1);
        assert!(driver.view().clock.blocking);

        // 0.9 s and exactly 1.0 s are within tolerance.
        for (n, ms) in [900, 1000, -1_000].into_iter().enumerate() {
            s.exchange.set_exchange_offset(offset(ms));
            pass(&s.clock, Duration::from_secs(if n == 0 { 1 } else { 300 })).await;
            let clock = driver.view().clock;
            assert_eq!(clock.offset_ms, Some(ms));
            assert!(!clock.blocking, "{ms} ms is within 1 s");
            assert_eq!(s.exchange.call_count(Call::ExchangeTime), n + 2);
        }
        assert!(
            !driver
                .view()
                .blocking_reasons
                .contains(&snapshot::BlockingReasonView::ClockBeyondTolerance)
        );

        s.exchange.set_exchange_offset(offset(-2_000));
        pass(&s.clock, Duration::from_secs(300)).await;
        assert!(driver.view().clock.blocking);
        s.exchange.set_exchange_offset(offset(400));
        pass(&s.clock, Duration::from_secs(300)).await;
        assert_eq!(driver.view().clock.offset_ms, Some(400));
        assert!(!driver.view().clock.blocking);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_clock_fetch_is_unknown_and_blocking_until_the_next_period() {
        let s = setup();
        let down = || ExchangeError::new(ErrorCategory::TemporarilyUnavailable, "time unavailable");
        // The start itself survives a failed check.
        s.exchange.inject_error(Call::ExchangeTime, down(), 1);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let view = driver.view();
        assert_eq!(view.clock.offset_ms, None);
        assert!(view.clock.blocking);
        assert!(
            view.blocking_reasons
                .contains(&snapshot::BlockingReasonView::ClockUnknown)
        );

        pass(&s.clock, Duration::from_secs(60)).await;
        assert_eq!(
            s.exchange.call_count(Call::ExchangeTime),
            1,
            "retried at the next 5-minute period, not sooner"
        );
        pass(&s.clock, Duration::from_secs(240)).await;
        assert_eq!(s.exchange.call_count(Call::ExchangeTime), 2);
        assert_eq!(driver.view().clock.offset_ms, Some(0));
        assert!(!driver.view().clock.blocking);

        // A good reading goes back to unknown when a later fetch fails.
        s.exchange.inject_error(Call::ExchangeTime, down(), 1);
        pass(&s.clock, Duration::from_secs(300)).await;
        assert_eq!(driver.view().clock.offset_ms, None);
        assert!(driver.view().clock.blocking);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn pair_trading_is_read_on_every_five_minute_tick_and_every_rules_refresh() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert_eq!(s.exchange.call_count(Call::PairTrading), 0);
        pass(&s.clock, Duration::from_secs(299)).await;
        assert_eq!(s.exchange.call_count(Call::PairTrading), 0);
        pass(&s.clock, Duration::from_secs(1)).await;
        assert_eq!(s.exchange.call_count(Call::PairTrading), 1);

        // Ticks at 10, 15, … 55 minutes.
        for _ in 0..10 {
            pass(&s.clock, Duration::from_secs(300)).await;
        }
        assert_eq!(s.exchange.call_count(Call::PairTrading), 11);
        // At 60 minutes the clock tick and the rules refresh each read it.
        pass(&s.clock, Duration::from_secs(300)).await;
        assert_eq!(s.exchange.call_count(Call::TradingRules), 2);
        assert_eq!(s.exchange.call_count(Call::PairTrading), 13);
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_not_trading_answer_sets_the_stale_reason_and_a_trading_answer_clears_it() {
        let s = setup();
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        let not_trading = |view: &MarketView| {
            view.stale
                .reasons
                .contains(&snapshot::StaleReasonView::PairNotTrading)
        };
        pass(&s.clock, Duration::from_secs(300)).await;
        assert!(!not_trading(&driver.view()));

        s.exchange.set_pair_trading(&pair(), false);
        pass(&s.clock, Duration::from_secs(300)).await;
        assert!(not_trading(&driver.view()));
        assert!(driver.view().entries_blocked);

        s.exchange.set_pair_trading(&pair(), true);
        pass(&s.clock, Duration::from_secs(300)).await;
        assert!(!not_trading(&driver.view()));
        driver.stop().await;
    }

    fn forming_at(interval: Interval, open_time: OffsetDateTime) -> Candle {
        let mut candle = candle_at(interval, open_time);
        candle.closed = false;
        candle
    }

    /// Everything on `ticks` right now.
    fn drain(ticks: &mut mpsc::Receiver<MarketTick>) -> Vec<MarketTick> {
        std::iter::from_fn(|| ticks.try_recv().ok()).collect()
    }

    fn with_history(s: &Setup) {
        s.exchange
            .set_history(&pair(), Interval::H1, closed_candles(Interval::H1, 250));
        s.exchange
            .set_history(&pair(), Interval::H4, closed_candles(Interval::H4, 205));
    }

    fn without_freshness(ticks: Vec<MarketTick>) -> Vec<MarketTick> {
        ticks
            .into_iter()
            .filter(|t| !matches!(t, MarketTick::Stale { .. } | MarketTick::Fresh))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn market_ticks_arrive_in_feed_order() {
        let mut s = setup();
        with_history(&s);
        let (tx, mut ticks) = mpsc::channel(64);
        s.config.ticks = Some(tx);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_millis(10)).await;
        drain(&mut ticks);

        let first = book(99, 101);
        let second = book(100, 102);
        let forming = forming_at(Interval::H1, T0);
        assert!(s.exchange.inject_event(MarketEvent::Book(first.clone())));
        assert!(
            s.exchange
                .inject_event(MarketEvent::Candle(forming.clone()))
        );
        assert!(s.exchange.inject_event(MarketEvent::Book(second.clone())));
        pass(&s.clock, Duration::from_millis(10)).await;
        assert_eq!(
            without_freshness(drain(&mut ticks)),
            [
                MarketTick::Book(first),
                MarketTick::Forming(forming),
                MarketTick::Book(second),
            ]
        );

        // The own interval's candle closes; a candle of the longer interval is not announced.
        let closed = candle_at(Interval::H1, T0);
        assert!(
            s.exchange
                .inject_event(MarketEvent::Candle(forming_at(Interval::H4, T0)))
        );
        assert!(s.exchange.inject_event(MarketEvent::Candle(closed.clone())));
        pass(&s.clock, Duration::from_secs(3600)).await;
        assert_eq!(
            without_freshness(drain(&mut ticks)),
            [MarketTick::Closed(closed)]
        );
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn stale_and_fresh_are_announced_once_per_change() {
        let mut s = setup();
        with_history(&s);
        let (tx, mut ticks) = mpsc::channel(64);
        s.config.ticks = Some(tx);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_millis(10)).await;
        // No quote yet: the data starts out stale.
        assert!(matches!(
            drain(&mut ticks).as_slice(),
            [MarketTick::Stale { .. }]
        ));

        assert!(s.exchange.inject_event(MarketEvent::Book(book(99, 101))));
        pass(&s.clock, Duration::from_millis(10)).await;
        assert_eq!(
            drain(&mut ticks),
            [MarketTick::Book(book(99, 101)), MarketTick::Fresh]
        );

        // A second quote changes nothing about freshness.
        assert!(s.exchange.inject_event(MarketEvent::Book(book(99, 102))));
        pass(&s.clock, Duration::from_millis(10)).await;
        assert_eq!(drain(&mut ticks), [MarketTick::Book(book(99, 102))]);

        // Without a quote the book goes stale after ten seconds.
        s.exchange.inject_error(
            Call::BookTop,
            ExchangeError::new(ErrorCategory::TemporarilyUnavailable, "down"),
            100,
        );
        pass(&s.clock, Duration::from_secs(12)).await;
        let seen = drain(&mut ticks);
        assert!(
            matches!(seen.as_slice(), [MarketTick::Stale { since }] if *since > T0),
            "{seen:?}"
        );
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_goes_to_the_close_channel_after_its_tick() {
        let mut s = setup();
        with_history(&s);
        let (tx, mut ticks) = mpsc::channel(64);
        let (closes_tx, mut closes) = mpsc::unbounded_channel();
        s.config.ticks = Some(tx);
        s.config.closes = Some(closes_tx);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_millis(10)).await;
        drain(&mut ticks);
        assert!(closes.try_recv().is_err());

        let closed = candle_at(Interval::H1, T0);
        assert!(s.exchange.inject_event(MarketEvent::Candle(closed.clone())));
        pass(&s.clock, Duration::from_secs(3600)).await;
        let close = closes.try_recv().expect("the close reached its channel");
        assert_eq!(close.close_time, closed.close_time);
        assert!(closes.try_recv().is_err(), "once");
        assert!(drain(&mut ticks).contains(&MarketTick::Closed(closed)));
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_tick_channel_closes_flow_as_before() {
        let mut s = setup();
        with_history(&s);
        let (closes_tx, mut closes) = mpsc::unbounded_channel();
        s.config.closes = Some(closes_tx);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        assert!(
            s.exchange
                .inject_event(MarketEvent::Candle(candle_at(Interval::H1, T0)))
        );
        pass(&s.clock, Duration::from_secs(3600)).await;
        assert!(closes.try_recv().is_ok());
        driver.stop().await;
    }

    /// When the 1h candle opened that closes at [`T0`], together with a 4h one.
    const LAST_HOUR: OffsetDateTime = datetime!(2026-12-20 11:00:00 UTC);

    /// Everything that had closed before 12:00, read a moment before then.
    async fn before_noon(s: &mut Setup) -> (MarketDriver, mpsc::UnboundedReceiver<CandleClose>) {
        for interval in [Interval::H1, Interval::H4] {
            let past = closed_candles(interval, 250).into_iter().skip(1).collect();
            s.exchange.set_history(&pair(), interval, past);
        }
        let (tx, closes) = mpsc::unbounded_channel();
        s.config.closes = Some(tx);
        let driver = MarketDriver::start(s.exchange.clone(), s.clock.clone(), s.config.clone())
            .await
            .unwrap();
        pass(&s.clock, Duration::from_millis(10)).await;
        (driver, closes)
    }

    fn last_4h_close(close: &CandleClose) -> Option<OffsetDateTime> {
        close.candles[&Interval::H4].last_close_time
    }

    #[tokio::test(start_paused = true)]
    async fn the_close_carries_the_longer_candle_that_closed_with_it() {
        let mut s = setup();
        let (driver, mut closes) = before_noon(&mut s).await;
        let own = candle_at(Interval::H1, LAST_HOUR);
        assert!(s.exchange.inject_event(MarketEvent::Candle(own)));
        pass(&s.clock, Duration::from_millis(10)).await;
        assert!(closes.try_recv().is_err(), "the 4h candle is on its way");
        let longer = candle_at(Interval::H4, T0 - time::Duration::hours(4));
        assert!(s.exchange.inject_event(MarketEvent::Candle(longer)));
        pass(&s.clock, Duration::from_millis(10)).await;
        let close = closes.try_recv().expect("the cycle may start");
        assert_eq!(close.close_time, T0);
        assert_eq!(last_4h_close(&close), Some(T0));
        assert!(closes.try_recv().is_err(), "once");
        driver.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_longer_candle_the_feed_does_not_send_is_asked_for() {
        let mut s = setup();
        let (driver, mut closes) = before_noon(&mut s).await;
        s.exchange
            .set_history(&pair(), Interval::H4, closed_candles(Interval::H4, 250));
        let own = candle_at(Interval::H1, LAST_HOUR);
        assert!(s.exchange.inject_event(MarketEvent::Candle(own)));
        for _ in 0..12 {
            pass(&s.clock, Duration::from_millis(250)).await;
        }
        let close = closes.try_recv().expect("the cycle may start");
        assert_eq!(last_4h_close(&close), Some(T0));
        driver.stop().await;
    }
}
