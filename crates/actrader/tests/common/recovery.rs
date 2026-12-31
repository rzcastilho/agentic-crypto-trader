//! Shared helpers for restart-and-recovery tests (feature 014): one temporary data directory
//! with a `FakeExchange`, a scripted model provider, a `ManualClock` whose wall and monotonic
//! readings are set independently, and sequence ids; a `kill` that ends an owned Instance the way
//! a crash does; a `restart` that starts again over the same directory; an injectable
//! interactive-terminal flag; and readers for the trail, the venue log, the liveness segments and
//! the account alert store. Hermetic: manual clock, no network, no system clock.
//!
//! Helpers that need recovery types are added with the tasks that introduce them.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration as StdDuration;

use actrader::audit;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::pair::Pair;
use actrader::error::AppError;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::{FeeSchedule, FeeSource, TradingRules};
use actrader::gateway::fake::ScriptedProvider;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::instance::{Deps, MARKET_LOAD_TIMEOUT, Started};
use actrader::paths::Paths;
use actrader::store::OwnedInstance;
use rust_decimal::Decimal;
use serde_json::Value;
use tempfile::TempDir;
use time::OffsetDateTime;
use time::macros::datetime;

/// The wall time every harness starts at.
pub const START: OffsetDateTime = datetime!(2026-12-30 08:00:00 UTC);

/// The pair and interval every harness Instance trades.
pub const PAIR: &str = "BTC/USDT";
pub const INTERVAL: Interval = Interval::M5;

/// One data directory shared by every run of an Instance in a test.
pub struct RecoveryHarness {
    dir: TempDir,
    pub paths: Paths,
    /// Wall and monotonic readings move separately: `set_wall`, `set_monotonic`, `advance`.
    pub clock: Arc<ManualClock>,
    pub ids: Arc<SequenceIdGenerator>,
    pub exchange: Arc<FakeExchange>,
    /// The fake model provider, for tests that prove recovery never calls it.
    pub provider: Arc<ScriptedProvider>,
    interactive: Arc<AtomicBool>,
}

impl RecoveryHarness {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp data directory");
        let clock = Arc::new(ManualClock::new(START));
        let exchange = FakeExchange::new(Arc::clone(&clock) as Arc<dyn Clock>);
        let pair: Pair = PAIR.parse().expect("a pair");
        exchange.add_pair(&pair, true);
        exchange.set_rules(TradingRules {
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
            fetched_at: START,
        });
        Self {
            paths: Paths::from_home(dir.path()),
            dir,
            clock,
            ids: Arc::new(SequenceIdGenerator::new()),
            exchange: Arc::new(exchange),
            provider: Arc::new(ScriptedProvider::new()),
            interactive: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn home(&self) -> &Path {
        self.dir.path()
    }

    /// Time passes: wall and monotonic readings both move forward.
    pub fn advance(&self, by: StdDuration) {
        self.clock.advance(by);
    }

    /// The machine sleeps for `by`: the wall clock moves, the monotonic reading does not.
    pub fn sleep_through(&self, by: StdDuration) {
        self.clock.set_wall(self.clock.now() + by);
    }

    pub fn deps(&self) -> Deps {
        Deps {
            paths: self.paths.clone(),
            clock: Arc::clone(&self.clock) as Arc<dyn Clock>,
            ids: Arc::clone(&self.ids) as Arc<dyn IdGenerator>,
            startup_pause: None,
            market_load_timeout: MARKET_LOAD_TIMEOUT,
            agents: None,
        }
    }

    /// [`Self::deps`] with the agent team behind the scripted provider and no news: the cycles a
    /// production Instance runs. Nothing is scripted, so a model call is refused and recorded.
    pub fn deps_with_team(&self) -> Deps {
        use actrader::audit::cycle::AgentTeam;
        use actrader::gateway::{Gateway, GatewayConfig};
        let gateway = Gateway::new(
            Arc::clone(&self.provider) as Arc<dyn actrader::gateway::provider::ModelProvider>,
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            GatewayConfig::default(),
        );
        Deps {
            agents: Some(AgentTeam {
                gateway: Arc::new(gateway),
                news: Arc::new(actrader::news::NoNews),
            }),
            ..self.deps()
        }
    }

    /// The configuration every harness Instance starts with.
    pub fn config(&self) -> ResolvedConfig {
        ResolvedConfig::with_defaults(PAIR.parse().expect("a pair"), INTERVAL)
    }

    /// Own a new Instance record and its record store, holding its lifecycle lock.
    pub fn create_instance(&self) -> OwnedInstance {
        OwnedInstance::create_with(
            &self.paths,
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            self.ids.as_ref(),
            &self.config(),
            None,
            |id| {
                audit::create_record_store(
                    &self.paths,
                    id,
                    Arc::clone(&self.clock) as Arc<dyn Clock>,
                )
                .map(drop)
            },
        )
        .expect("create an owned Instance")
    }

    /// End an owned Instance without an orderly stop: no `Stopping`/`Stopped` transition, the
    /// record stays as it was last written, and the lifecycle lock is released as the operating
    /// system does when a process dies. Returns its id.
    pub fn kill(&self, owned: OwnedInstance) -> InstanceId {
        let id = owned.snapshot().id;
        drop(owned);
        let probe = std::fs::File::open(self.paths.lock_file(&id)).expect("the lock file");
        assert!(
            probe.try_lock().is_ok(),
            "a killed Instance releases its lock"
        );
        id
    }

    /// End a running Instance the way a crash does: dropped with no `Stopping`/`Stopped`
    /// transition, its tasks aborted and its lifecycle lock released. Returns its id.
    pub async fn kill_started(&self, started: Started) -> InstanceId {
        let id = started.snapshot().id;
        drop(started);
        let probe = std::fs::File::open(self.paths.lock_file(&id)).expect("the lock file");
        for _ in 0..200 {
            if probe.try_lock().is_ok() {
                return id;
            }
            tokio::time::sleep(StdDuration::from_millis(5)).await;
        }
        panic!("a killed Instance releases its lifecycle lock");
    }

    /// The closed candles of the harness history, `from..=to` steps of the interval after
    /// `START`, as the venue would serve them once those closes have passed.
    pub fn candles_after_start(
        &self,
        steps: std::ops::RangeInclusive<i64>,
    ) -> Vec<actrader::exchange::Candle> {
        use actrader::exchange::types::RawCandle;
        steps
            .map(|n| {
                let open_time = START + time::Duration::minutes(5 * (n - 1));
                let price = Decimal::from(1000 + n);
                actrader::exchange::Candle::new(RawCandle {
                    interval: INTERVAL,
                    open_time,
                    close_time: open_time + time::Duration::minutes(5),
                    open: price,
                    high: price + Decimal::ONE,
                    low: price - Decimal::ONE,
                    close: price,
                    volume: Decimal::from(10),
                    closed: true,
                })
                .expect("a candle")
            })
            .collect()
    }

    /// The venue history the harness serves: 101 closed candles up to `START`, then `through`
    /// more closes.
    pub fn serve_history(&self, through: i64) {
        self.exchange.set_history(
            &PAIR.parse().expect("a pair"),
            INTERVAL,
            self.candles_after_start(-100..=through),
        );
    }

    /// Start again over the same data directory, as the Operator running `actrader start`.
    pub async fn restart(&self) -> Result<Started, AppError> {
        self.restart_with(&self.config()).await
    }

    /// [`Self::restart`] with the agent team.
    pub async fn restart_with_team(&self) -> Result<Started, AppError> {
        actrader::instance::start(
            &self.deps_with_team(),
            Arc::clone(&self.exchange),
            &self.config(),
            None,
        )
        .await
    }

    pub async fn restart_with(&self, config: &ResolvedConfig) -> Result<Started, AppError> {
        actrader::instance::start(&self.deps(), Arc::clone(&self.exchange), config, None).await
    }

    /// `actrader start <argv>` over this data directory: options parsed as the command line
    /// parses them, differences settled through the injected terminal (`interactive` flag, the
    /// lines of `input` as stdin). Returns the start and what it wrote to stderr.
    pub async fn start_with(
        &self,
        argv: &[&str],
        input: &str,
    ) -> (Result<Started, AppError>, String) {
        use clap::Parser;
        let mut full = vec!["actrader", "start", PAIR, "5m"];
        full.extend_from_slice(argv);
        let cli = actrader::cli::Cli::try_parse_from(full).expect("the arguments parse");
        let actrader::cli::Command::Start(args) = cli.command else {
            panic!("a start command");
        };
        let config = args.resolve_command_line().expect("the settings resolve");
        let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
        struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let terminal = actrader::recovery::choice::Terminal {
            interactive: self.is_interactive(),
            input: Box::new(std::io::Cursor::new(input.as_bytes().to_vec())),
            err: Box::new(Sink(Arc::clone(&errors))),
        };
        let deps = self.deps();
        let mut decide = actrader::recovery::choice::decider(&self.paths, &config, &args, terminal);
        let options = actrader::instance::StartOptions {
            fresh: args.fresh,
            decide: Some(&mut decide),
        };
        let started = actrader::instance::start_with_options(
            &deps,
            Arc::clone(&self.exchange),
            &config,
            None,
            None,
            options,
        )
        .await;
        let written = String::from_utf8(errors.lock().unwrap().clone()).expect("utf-8");
        (started, written)
    }

    /// Every Instance id with a record in the data directory.
    pub fn instance_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.paths.instances_dir())
            .map(|dir| {
                dir.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.ends_with(".json") && n.matches('.').count() == 1)
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// Whether the harness presents an interactive terminal to the start command.
    pub fn set_interactive(&self, interactive: bool) {
        self.interactive.store(interactive, Ordering::SeqCst);
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive.load(Ordering::SeqCst)
    }

    /// A shared handle on the flag, for code that takes the terminal check as an input.
    pub fn interactive_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.interactive)
    }

    /// Every trail line of an Instance, parsed; empty when there is none.
    pub fn read_trail(&self, id: &InstanceId) -> Vec<Value> {
        read_jsonl(&self.paths.trail_file(id))
    }

    /// The trail entries of one envelope `kind`.
    pub fn trail_entries(&self, id: &InstanceId, kind: &str) -> Vec<Value> {
        self.read_trail(id)
            .into_iter()
            .filter(|entry| entry["kind"] == kind)
            .collect()
    }

    /// Every `venue.jsonl` line of an Instance; empty when there is none.
    pub fn read_venue_log(&self, id: &InstanceId) -> Vec<Value> {
        read_jsonl(&self.paths.venue_log_file(id))
    }

    /// The liveness segment files of an Instance, oldest day first.
    pub fn liveness_segments(&self, id: &InstanceId) -> Vec<PathBuf> {
        let mut segments: Vec<PathBuf> = match std::fs::read_dir(self.paths.liveness_dir(id)) {
            Ok(entries) => entries
                .map(|e| e.expect("a directory entry").path())
                .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => panic!("read the liveness directory: {e}"),
        };
        segments.sort();
        segments
    }

    /// Every liveness line of an Instance across its segments, oldest first.
    pub fn read_liveness(&self, id: &InstanceId) -> Vec<Value> {
        self.liveness_segments(id)
            .iter()
            .flat_map(|segment| read_jsonl(segment))
            .collect()
    }

    /// Every entry of the account alert store, in order.
    pub fn read_account_log(&self) -> Vec<Value> {
        read_jsonl(&self.paths.account_store_file())
    }

    /// The account alert-store entries of one `kind`.
    pub fn account_entries(&self, kind: &str) -> Vec<Value> {
        self.read_account_log()
            .into_iter()
            .filter(|entry| entry["kind"] == kind)
            .collect()
    }
}

/// Every non-empty line of the file at `path` parsed as JSON; empty when the file is absent.
pub fn read_jsonl(path: &Path) -> Vec<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .unwrap_or_else(|e| panic!("{}: not JSON ({e}): {line}", path.display()))
            })
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("read {}: {e}", path.display()),
    }
}

/// The first four printed lines of a recovery summary, in order (SC-012): the offline period, the
/// position change, the state reached with its reason, and "action needed". Panics when the
/// summary has fewer than four lines.
pub fn first_four_lines(summary: &str) -> [String; 4] {
    let mut lines = summary.lines();
    std::array::from_fn(|n| {
        lines
            .next()
            .unwrap_or_else(|| panic!("the summary has no line {}: {summary:?}", n + 1))
            .to_owned()
    })
}
