//! Foreground Instance run (research R13, data-model.md §5): check the exchange, pair, and
//! interval first (contracts/cli.md steps 1–4), then bind the listener, record the Instance as
//! Starting, serve the dashboard, load the trading rules, move to Running, and wait for a stop
//! request (the stop file, Ctrl-C, or SIGTERM; research R14).

use std::net::{SocketAddr, TcpListener as StdListener};
use std::sync::Arc;
use std::time::Duration;

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::clock::Clock;
use crate::config::ResolvedConfig;
use crate::dashboard;
use crate::domain::pair::Pair;
use crate::domain::state::InstanceState;
use crate::error::AppError;
use crate::exchange::ExchangeAdapter;
use crate::ids::IdGenerator;
use crate::market::driver::{DriverConfig, MarketDriver, SharedMarket, Stage, StartError};
use crate::market::matching::close_matches;
use crate::market::snapshot::MarketView;
use crate::paths::Paths;
use crate::store::{OwnedInstance, Record};

/// Everything the run loop needs from the outside world.
pub struct Deps {
    pub paths: Paths,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGenerator>,
    /// Hold the Instance in Starting for this long before it goes live (tests only).
    pub startup_pause: Option<Duration>,
    /// How long loading the market may take before the start fails ([`MARKET_LOAD_TIMEOUT`]).
    pub market_load_timeout: Duration,
}

/// Loading the trading rules and the warm-up history may take this long, rate-limit pauses
/// included, before the start is abandoned (FR-014).
pub const MARKET_LOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the run loop looks for the stop file (research R14).
const STOP_POLL: Duration = Duration::from_millis(100);

/// Why the Instance is being stopped; selects the reason texts of the two transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCause {
    Operator,
    Signal,
}

impl StopCause {
    fn stopping_reason(self) -> &'static str {
        match self {
            Self::Operator => "stop requested by operator",
            Self::Signal => "signal received",
        }
    }

    fn stopped_reason(self) -> &'static str {
        match self {
            Self::Operator => "stopped by operator",
            Self::Signal => "stopped by signal",
        }
    }
}

/// A Running Instance: owns the record, the lock, and the serving task.
pub struct Started {
    owned: OwnedInstance,
    address: SocketAddr,
    shutdown: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<()>>,
    market: MarketDriver,
    /// SIGINT and SIGTERM, registered before the Instance reports Running so no signal is missed.
    signals: Option<(Signal, Signal)>,
}

impl Started {
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn snapshot(&self) -> Record {
        self.owned.snapshot()
    }

    /// The market as the Operator sees it right now (rules, fees, and what is still missing).
    pub fn market_view(&self) -> MarketView {
        self.market.view()
    }

    /// Resolve when the Operator asks for a stop: the stop file (`Operator`) or Ctrl-C/SIGTERM
    /// (`Signal`).
    pub async fn wait_for_stop(&mut self) -> StopCause {
        let mut tick = tokio::time::interval(STOP_POLL);
        let (mut int, mut term) = match self.signals.take() {
            Some(pair) => pair,
            None => {
                tracing::warn!(
                    "cannot listen for signals; only `actrader stop` will stop this Instance"
                );
                return self.poll_stop_file(&mut tick).await;
            }
        };
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if self.owned.stop_requested() {
                        return StopCause::Operator;
                    }
                }
                _ = int.recv() => return StopCause::Signal,
                _ = term.recv() => return StopCause::Signal,
            }
        }
    }

    async fn poll_stop_file(&self, tick: &mut tokio::time::Interval) -> StopCause {
        loop {
            tick.tick().await;
            if self.owned.stop_requested() {
                return StopCause::Operator;
            }
        }
    }

    /// Stopping → release the port → Stopped → remove the stop marker; returns the final record.
    /// The lock is released only after the terminal state is on disk (the record is dropped last).
    pub async fn stop(self, cause: StopCause) -> Result<Record, AppError> {
        self.owned
            .persist_transition(InstanceState::Stopping, cause.stopping_reason())?;
        self.market.stop().await;
        let _ = self.shutdown.send(());
        let _ = self.server.await;
        self.owned
            .persist_transition(InstanceState::Stopped, cause.stopped_reason())?;
        self.owned.clear_stop_request();
        Ok(self.owned.snapshot())
    }
}

/// Contracts/cli.md steps 2–4: the exchange answers, offers the interval, and lists the pair as
/// tradable. Nothing is created yet, so every rejection leaves no trace.
async fn validate_market<E: ExchangeAdapter>(
    exchange: &E,
    pair: &Pair,
    interval: crate::domain::interval::Interval,
) -> Result<(), AppError> {
    let capabilities = exchange.capabilities();
    let listings = exchange
        .list_pairs()
        .await
        .map_err(|e| AppError::exchange_unreachable(capabilities.exchange, &e.message))?;
    if !capabilities.intervals.contains(&interval) {
        let offered: Vec<_> = capabilities.intervals.iter().copied().collect();
        return Err(AppError::interval_not_offered(interval, &offered));
    }
    let tradable: Vec<Pair> = listings
        .iter()
        .filter(|l| l.tradable_spot)
        .map(|l| l.pair.clone())
        .collect();
    match listings.iter().find(|l| &l.pair == pair) {
        None => Err(AppError::pair_not_listed(
            pair,
            &close_matches(pair, &tradable),
        )),
        Some(l) if !l.tradable_spot => Err(AppError::pair_not_tradable(
            pair,
            &close_matches(pair, &tradable),
        )),
        Some(_) => Ok(()),
    }
}

/// Start an Instance on `exchange`. `fault` injects a failure after the record exists (tests only).
pub async fn start<E: ExchangeAdapter>(
    deps: &Deps,
    exchange: Arc<E>,
    config: &ResolvedConfig,
    fault: Option<&str>,
) -> Result<Started, AppError> {
    validate_market(exchange.as_ref(), &config.pair.value, config.interval.value).await?;

    let port = config.port.as_ref().map_or(0, |p| p.value.get());
    let (listener, address) = bind(port)?;
    let url = format!("http://{address}/");
    let owned = OwnedInstance::create(
        &deps.paths,
        Arc::clone(&deps.clock),
        deps.ids.as_ref(),
        config,
        Some(url),
    )?;

    let sink = SharedMarket::default();
    match serve(&owned, listener, fault, Arc::clone(&sink)) {
        Ok((shutdown, server)) => {
            let mut driver_config = DriverConfig::new(
                config.exchange.value,
                config.pair.value.clone(),
                config.interval.value,
                deps.paths.market_file(&owned.snapshot().id),
            );
            driver_config.load_timeout = deps.market_load_timeout;
            driver_config.sink = Some(sink);
            let market =
                match MarketDriver::start(exchange, Arc::clone(&deps.clock), driver_config).await {
                    Ok(market) => market,
                    Err(failure) => {
                        let reason = load_failure_reason(&failure);
                        let _ = shutdown.send(());
                        let _ = server.await;
                        owned.persist_transition(InstanceState::Failed, &reason)?;
                        return Err(AppError::runtime(
                            reason,
                            "the Instance was recorded as Failed; nothing is running",
                            "wait a minute and start again",
                        ));
                    }
                };
            let signals = register_signals();
            if let Some(pause) = deps.startup_pause {
                tokio::time::sleep(pause).await;
            }
            // A stop requested while Starting skips Running: the run loop stops it right away.
            if !owned.stop_requested() {
                owned.persist_transition(InstanceState::Running, "startup complete")?;
            }
            Ok(Started {
                owned,
                address,
                shutdown,
                server,
                market,
                signals,
            })
        }
        Err(cause) => {
            let reason = format!("cannot start: {cause}");
            owned.persist_transition(InstanceState::Failed, &reason)?;
            Err(AppError::runtime(
                reason,
                "the Instance was recorded as Failed; nothing is running",
                "fix the cause above and start again",
            ))
        }
    }
}

/// Why the market could not be loaded, in the words recorded as the Failed reason.
fn load_failure_reason(failure: &StartError) -> String {
    match failure.stage {
        Stage::Rules => format!("cannot load trading rules: {}", failure.error.message),
        Stage::History if failure.error.message.starts_with("market history") => {
            failure.error.message.clone()
        }
        Stage::History => format!(
            "market history could not be loaded: {}",
            failure.error.message
        ),
    }
}

fn bind(port: u16) -> Result<(StdListener, SocketAddr), AppError> {
    let failed = |e: std::io::Error| {
        AppError::runtime(
            format!("cannot listen on 127.0.0.1:{port}: {e}"),
            "no Instance was started",
            "choose another --port, or omit it to use a free port",
        )
    };
    let listener = StdListener::bind(("127.0.0.1", port)).map_err(failed)?;
    listener.set_nonblocking(true).map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;
    Ok((listener, address))
}

type Serving = (oneshot::Sender<()>, JoinHandle<std::io::Result<()>>);

fn serve(
    owned: &OwnedInstance,
    listener: StdListener,
    fault: Option<&str>,
    market: SharedMarket,
) -> Result<Serving, String> {
    if let Some(cause) = fault {
        return Err(cause.to_owned());
    }
    let listener = tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let app = dashboard::router(owned.shared(), market);
    let (tx, rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
    });
    Ok((tx, server))
}

fn register_signals() -> Option<(Signal, Signal)> {
    let int = signal(SignalKind::interrupt()).ok()?;
    let term = signal(SignalKind::terminate()).ok()?;
    Some((int, term))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use crate::domain::interval::Interval;
    use crate::exchange::fake::{Call, FakeExchange};
    use crate::exchange::{ExchangeError, FeeSchedule, FeeSource, TradingRules};
    use crate::ids::SequenceIdGenerator;
    use crate::store::read_record;
    use rust_decimal::Decimal;
    use time::macros::datetime;

    fn deps(home: &std::path::Path) -> Deps {
        Deps {
            paths: Paths::from_home(home),
            clock: Arc::new(FixedClock::new(datetime!(2026-12-20 12:00:00 UTC))),
            ids: Arc::new(SequenceIdGenerator::new()),
            startup_pause: None,
            market_load_timeout: MARKET_LOAD_TIMEOUT,
        }
    }

    fn config() -> ResolvedConfig {
        ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1)
    }

    fn exchange(deps: &Deps) -> Arc<FakeExchange> {
        let pair: Pair = "BTC/USDT".parse().unwrap();
        let fake = FakeExchange::new(Arc::clone(&deps.clock));
        fake.add_pair(&pair, true);
        fake.add_pair(&"BTC/USDC".parse().unwrap(), true);
        fake.add_pair(&"XYZ/USDT".parse().unwrap(), false);
        fake.set_rules(TradingRules {
            pair,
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
            fetched_at: deps.clock.now(),
        });
        Arc::new(fake)
    }

    fn only_record(deps: &Deps) -> (std::path::PathBuf, Record) {
        let mut files: Vec<_> = std::fs::read_dir(deps.paths.instances_dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter(|p| !p.to_string_lossy().ends_with(".market.json"))
            .collect();
        assert_eq!(files.len(), 1);
        let path = files.remove(0);
        let record = read_record(&path).unwrap();
        (path, record)
    }

    #[tokio::test]
    async fn fault_after_record_exists_ends_failed_and_releases_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let err = start(
            &deps,
            exchange(&deps),
            &config(),
            Some("serve setup failed"),
        )
        .await
        .err()
        .expect("start must fail");
        assert_eq!(err.exit_code(), 1);
        assert!(err.render().contains("cannot start: serve setup failed"));

        let (_, record) = only_record(&deps);
        assert_eq!(record.state, InstanceState::Failed);
        assert_eq!(record.state_reason, "cannot start: serve setup failed");
        let states: Vec<_> = record.transitions.iter().map(|t| (t.from, t.to)).collect();
        assert_eq!(
            states,
            vec![
                (None, InstanceState::Starting),
                (Some(InstanceState::Starting), InstanceState::Failed),
            ]
        );
        assert!(record.stopped_at.is_some());
        assert!(record.dashboard_address.is_none());

        let lock = std::fs::File::open(deps.paths.lock_file(&record.id)).unwrap();
        assert!(lock.try_lock().is_ok(), "lock must be released");
    }

    #[tokio::test]
    async fn bind_failure_creates_no_record() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let taken = StdListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let mut config = config();
        config.port = Some(crate::config::Sourced::new(
            crate::config::DashboardPort::from_integer(i64::from(port.max(1024))).unwrap(),
            crate::config::Source::CommandLine,
        ));
        if port >= 1024 {
            let err = start(&deps, exchange(&deps), &config, None)
                .await
                .err()
                .expect("must fail");
            assert_eq!(err.exit_code(), 1);
            assert!(!deps.paths.instances_dir().exists());
        }
    }

    #[tokio::test]
    async fn start_runs_then_stop_releases_port_and_records_stopped() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let addr = started.address();
        assert!(addr.ip().is_loopback());
        assert_eq!(started.snapshot().state, InstanceState::Running);
        let (_, on_disk) = only_record(&deps);
        assert_eq!(on_disk.state, InstanceState::Running);
        assert_eq!(on_disk.state_reason, "startup complete");

        let final_record = started.stop(StopCause::Signal).await.unwrap();
        assert_eq!(final_record.state, InstanceState::Stopped);
        assert_eq!(final_record.state_reason, "stopped by signal");
        assert!(std::net::TcpStream::connect(addr).is_err(), "port released");
    }

    fn no_record(deps: &Deps) -> bool {
        !deps.paths.instances_dir().exists()
            || std::fs::read_dir(deps.paths.instances_dir())
                .unwrap()
                .next()
                .is_none()
    }

    #[test]
    fn the_market_snapshot_is_not_listed_as_a_record() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        crate::paths::create_private_dir_all(&deps.paths.instances_dir()).unwrap();
        std::fs::write(
            deps.paths
                .instances_dir()
                .join("0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.market.json"),
            "{}",
        )
        .unwrap();
        let store = crate::store::Store::new(deps.paths.clone(), Arc::clone(&deps.clock));
        let listing = store.list().unwrap();
        assert!(listing.records.is_empty() && listing.errors.is_empty());
    }

    #[tokio::test]
    async fn rejections_before_the_record_leave_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());

        let mut unlisted = config();
        unlisted.pair.value = "BTC/USDX".parse().unwrap();
        let err = start(&deps, exchange(&deps), &unlisted, None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.render()
                .contains("pair BTC/USDX is not listed on the exchange")
        );
        assert!(
            err.render()
                .contains("did you mean one of: BTC/USDC, BTC/USDT")
        );

        let mut halted = config();
        halted.pair.value = "XYZ/USDT".parse().unwrap();
        let err = start(&deps, exchange(&deps), &halted, None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.render()
                .contains("pair XYZ/USDT is listed but not tradable on spot")
        );

        let fake = FakeExchange::new(Arc::clone(&deps.clock)).with_intervals([Interval::M5]);
        let err = start(&deps, Arc::new(fake), &config(), None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(err.render().contains("fix: use one of 5m"));

        let down = exchange(&deps);
        down.inject_error(
            Call::ListPairs,
            ExchangeError::unreachable("connection timed out"),
            1,
        );
        let err = start(&deps, down, &config(), None).await.err().unwrap();
        assert_eq!(err.exit_code(), 1);
        assert!(
            err.render()
                .contains("cannot reach the exchange (binance): connection timed out")
        );

        assert!(no_record(&deps));
    }

    #[tokio::test]
    async fn rules_that_cannot_be_loaded_end_the_record_failed() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let fake = exchange(&deps);
        fake.inject_error(
            Call::TradingRules,
            ExchangeError::unreachable("timed out"),
            1,
        );
        let err = start(&deps, fake, &config(), None).await.err().unwrap();
        assert_eq!(err.exit_code(), 1);
        let (_, record) = only_record(&deps);
        assert_eq!(record.state, InstanceState::Failed);
        assert_eq!(record.state_reason, "cannot load trading rules: timed out");
        assert!(record.dashboard_address.is_none());
    }

    #[tokio::test]
    async fn a_started_instance_writes_its_market_snapshot_and_stop_ends_the_driver() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let id = started.snapshot().id;
        let view = crate::market::snapshot::read(&deps.paths.market_file(&id))
            .unwrap()
            .expect("snapshot written before Running");
        assert_eq!(view.pair.to_string(), "BTC/USDT");
        assert_eq!(
            started.market_view().rules.min_order_value,
            Decimal::from(5)
        );
        started.stop(StopCause::Signal).await.unwrap();
    }

    fn deps_with_pause(home: &std::path::Path, pause: std::time::Duration) -> Deps {
        Deps {
            startup_pause: Some(pause),
            ..deps(home)
        }
    }

    #[tokio::test]
    async fn stop_requested_while_starting_ends_stopped_and_cleans_up() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps_with_pause(home.path(), std::time::Duration::from_millis(600));
        let paths = deps.paths.clone();
        let (config, deps) = (config(), Arc::new(deps));
        let run = {
            let deps = Arc::clone(&deps);
            tokio::spawn(async move { start(&deps, exchange(&deps), &config, None).await })
        };
        // The record appears as soon as the Instance is Starting; ask it to stop right then.
        let id = loop {
            if let Ok(dir) = std::fs::read_dir(paths.instances_dir()) {
                let found = dir.filter_map(Result::ok).find_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(".json").and_then(|s| s.parse().ok())
                });
                if let Some(id) = found {
                    break id;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        crate::paths::create_new_private_file(&paths.stop_file(&id)).unwrap();

        let mut started = run.await.unwrap().unwrap();
        assert_eq!(started.snapshot().state, InstanceState::Starting);
        let addr = started.address();
        assert_eq!(started.wait_for_stop().await, StopCause::Operator);
        let record = started.stop(StopCause::Operator).await.unwrap();
        assert_eq!(record.state, InstanceState::Stopped);
        assert_eq!(record.state_reason, "stopped by operator");
        assert!(record.stopped_at.is_some());
        let path: Vec<_> = record.transitions.iter().map(|t| t.to).collect();
        assert_eq!(
            path,
            [
                InstanceState::Starting,
                InstanceState::Stopping,
                InstanceState::Stopped
            ]
        );
        assert!(std::net::TcpStream::connect(addr).is_err(), "port released");
        assert!(!paths.stop_file(&id).exists(), "stop marker removed");
        let lock = std::fs::File::open(paths.lock_file(&id)).unwrap();
        assert!(lock.try_lock().is_ok(), "lock released");
        let on_disk = only_record(&deps).1;
        assert_eq!(on_disk.state, InstanceState::Stopped);
    }

    #[tokio::test]
    async fn stop_marker_while_running_is_noticed_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let mut started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let id = started.snapshot().id;
        crate::paths::create_new_private_file(&deps.paths.stop_file(&id)).unwrap();
        let cause =
            tokio::time::timeout(std::time::Duration::from_secs(3), started.wait_for_stop())
                .await
                .expect("marker noticed within a few polls");
        assert_eq!(cause, StopCause::Operator);
        let record = started.stop(cause).await.unwrap();
        assert_eq!(record.state_reason, "stopped by operator");
        let path: Vec<_> = record.transitions.iter().map(|t| t.to).collect();
        assert_eq!(
            path,
            [
                InstanceState::Starting,
                InstanceState::Running,
                InstanceState::Stopping,
                InstanceState::Stopped
            ]
        );
        assert!(!deps.paths.stop_file(&id).exists());
    }
}
