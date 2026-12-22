#![forbid(unsafe_code)]

use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;

use actrader::cli::{self, Cli, Command};
use actrader::clock::{Clock, SystemClock};
use actrader::config::ResolvedConfig;
use actrader::domain::state::InstanceState;
use actrader::error::AppError;
use actrader::exchange::{self, ConnectError};
use actrader::ids::UuidV7Generator;
use actrader::instance::{self, Deps};
use actrader::output;
use actrader::paths::Paths;
use actrader::store::{STOP_TIMEOUT, StopOutcome, Store};
use clap::Parser;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_env("ACTRADER_LOG").unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) if !err.use_stderr() => err.exit(),
        Err(err) => {
            let err = cli::usage_error(&err);
            eprint!("{}", err.render());
            return ExitCode::from(err.exit_code());
        }
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprint!("{}", err.render());
            ExitCode::from(err.exit_code())
        }
    }
}

fn run(cli: Cli) -> Result<(), AppError> {
    match cli.command {
        // Contract order (contracts/cli.md): validate everything first, so invalid input is
        // refused with exit 2 before any location is resolved, port bound, or file created.
        Command::Start(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let config = args.resolve(&paths)?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    AppError::runtime(
                        format!("cannot start the async runtime: {e}"),
                        "no Instance was started",
                        "check system resource limits and try again",
                    )
                })?;
            runtime.block_on(start(paths, config))
        }
        Command::List(args) => list(&store()?, args.json),
        Command::Status(args) => status(&store()?, &args.id, args.json),
        Command::Stop(args) => stop(&store()?, &args.id),
    }
}

fn store() -> Result<Store, AppError> {
    let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
    Ok(Store::new(paths, Arc::new(SystemClock)))
}

fn print_stdout(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

fn list(store: &Store, json: bool) -> Result<(), AppError> {
    let listing = store.list()?;
    if json {
        print_stdout(&output::list_json(&listing.records, &listing.errors));
    } else {
        for e in &listing.errors {
            eprint!("{}", output::record_error_line(e));
        }
        print_stdout(&output::list_table(&listing.records));
    }
    Ok(())
}

fn status(store: &Store, id: &str, json: bool) -> Result<(), AppError> {
    let record = store.get(&cli::parse_id(id)?)?;
    let market = store.market(&record);
    print_stdout(&if json {
        output::status_json(&record, market.as_ref())
    } else {
        output::status_text(&record, market.as_ref())
    });
    Ok(())
}

fn stop(store: &Store, id: &str) -> Result<(), AppError> {
    let id = cli::parse_id(id)?;
    let line = match store.stop(&id, STOP_TIMEOUT)? {
        StopOutcome::Stopped(r) => output::stop_line(&r),
        StopOutcome::AlreadyStopped(r) => output::already_stopped_line(&r),
        StopOutcome::NotRunning(r) => output::not_running_line(&r),
    };
    print_stdout(&line);
    Ok(())
}

/// The bound on loading the market at start: 60 seconds unless a test shortens it.
fn market_load_timeout() -> std::time::Duration {
    std::env::var("ACTRADER_MARKET_LOAD_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(
            instance::MARKET_LOAD_TIMEOUT,
            std::time::Duration::from_secs,
        )
}

async fn start(paths: Paths, config: ResolvedConfig) -> Result<(), AppError> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let exchange = match exchange::connect(config.exchange.value, Arc::clone(&clock)).await {
        Ok(exchange) => exchange,
        Err(ConnectError::InvalidOverride { variable, reason }) => {
            return Err(AppError::invalid_endpoint_override(variable, &reason));
        }
        Err(ConnectError::Exchange(e)) => {
            return Err(AppError::exchange_unreachable(
                config.exchange.value,
                &e.message,
            ));
        }
    };
    let deps = Deps {
        paths,
        clock,
        ids: Arc::new(UuidV7Generator),
        startup_pause: None,
        market_load_timeout: market_load_timeout(),
    };
    let mut started = instance::start(&deps, Arc::new(exchange), &config, None).await?;
    let snapshot = started.snapshot();
    if snapshot.state == InstanceState::Running {
        print_stdout(&output::startup_summary(&snapshot));
        print_stdout(&output::market_summary(&started.market_view()));
    }
    let cause = started.wait_for_stop().await;
    let record = started.stop(cause).await?;
    print_stdout(&output::stop_line(&record));
    Ok(())
}
