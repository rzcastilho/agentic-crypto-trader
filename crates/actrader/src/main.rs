#![forbid(unsafe_code)]

use std::io::{IsTerminal as _, Write as _};
use std::process::ExitCode;
use std::sync::Arc;

use actrader::audit::verify::{Note, NoteKind};
use actrader::audit::{self, perms};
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
use actrader::secrets;
use actrader::store::{STOP_TIMEOUT, StopOutcome, Store};
use clap::Parser;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(audit::oplog::stderr_filter())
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
        Command::Status(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            status(&paths, &store, &args.id, args.json)
        }
        Command::Stop(args) => stop(&store()?, &args.id),
        Command::Verify(args) => verify(&args.id, args.json),
        Command::Record {
            command: cli::RecordCommand::Show(args),
        } => record_show(&args.instance, args.record_id.as_deref(), args.json),
    }
}

/// `record show`: read-only, no writer lock, any lifecycle state (contracts/cli.md).
fn record_show(instance: &str, record_id: Option<&str>, json: bool) -> Result<(), AppError> {
    let id = cli::parse_id(instance)?;
    let wanted = record_id
        .map(|text| {
            text.parse::<actrader::ids::InstanceId>().map_err(|_| {
                AppError::invalid(
                    format!("\"{text}\" is not a record identifier"),
                    "nothing was changed",
                    "use an identifier shown by `actrader record show`",
                )
            })
        })
        .transpose()?;
    let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
    Store::new(paths.clone(), Arc::new(SystemClock)).require_known(&id)?;
    let trail = paths.trail_file(&id);
    let none_yet = || {
        AppError::runtime(
            match wanted {
                Some(record) => format!("Instance {id} has no decision record {record}"),
                None => format!("Instance {id} has no decision records yet"),
            },
            "nothing was changed",
            "wait for a candle to close, or check the id with `actrader record show` on the latest",
        )
    };
    let bytes = match std::fs::read(&trail) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(none_yet()),
        Err(e) => {
            return Err(AppError::runtime(
                format!("cannot read {}: {e}", trail.display()),
                "nothing was changed",
                "check the file and that you own the state directory",
            ));
        }
    };
    let mut found = None;
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(envelope) = audit::formats::decode_envelope(line) else {
            continue;
        };
        if envelope.kind != audit::envelope::EntryKind::Decision {
            continue;
        }
        let Ok(record) = audit::formats::decode_decision(&envelope) else {
            continue;
        };
        if wanted.is_none_or(|w| w == record.record_id) {
            found = Some((envelope.seq, envelope.v, record));
        }
        if wanted.is_some() && found.is_some() {
            break;
        }
    }
    let (seq, format, record) = found.ok_or_else(none_yet)?;
    let text = if json {
        output::record_show_json(&id.to_string(), seq, format, &record)
    } else {
        output::record_show_text(&id.to_string(), seq, format, &record)
    };
    print_stdout(&text);
    Ok(())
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

fn status(paths: &Paths, store: &Store, id: &str, json: bool) -> Result<(), AppError> {
    let record = store.get(&cli::parse_id(id)?)?;
    let market = store.market(&record);
    let audit = audit::summary::summarise(paths, &record.id);
    // Only where the credential is, never the value; a store that cannot be used reads "not found".
    let credential = output::AiCredentialStatus::of(
        secrets::resolve(paths, std::env::var_os(secrets::ENV_VAR))
            .ok()
            .map(|c| c.source),
    );
    print_stdout(&if json {
        output::status_json_full(&record, market.as_ref(), audit.as_ref(), Some(&credential))
    } else {
        output::status_text_full(&record, market.as_ref(), audit.as_ref(), Some(&credential))
    });
    Ok(())
}

/// How often `verify` reports progress on a terminal; the contract promises at most 10 seconds.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

fn verify(id: &str, json: bool) -> Result<(), AppError> {
    let id = cli::parse_id(id)?;
    let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
    Store::new(paths.clone(), Arc::new(SystemClock)).require_known(&id)?;

    // Permissions first: warn and tighten, then read (FR-036). Tightening changes modes only.
    let mut notes = Vec::new();
    let mut warnings = perms::inspect(&paths.records_dir(&id));
    warnings.extend(perms::inspect_path(&paths.checkpoint_file(&id)));
    for w in warnings {
        notes.push(Note {
            kind: if w.tightened {
                NoteKind::PermissionTightened
            } else {
                NoteKind::PermissionWarning
            },
            entries: None,
            path: Some(w.path.display().to_string()),
            message: w.message,
        });
    }

    let show_progress = !json && std::io::stderr().is_terminal();
    let mut last_shown = std::time::Instant::now();
    let mut progress = |checked: u64| {
        if last_shown.elapsed() >= PROGRESS_EVERY {
            last_shown = std::time::Instant::now();
            eprintln!("checked {checked} entries…");
        }
    };
    let mut report = audit::verify::verify(
        &id,
        &paths.trail_file(&id),
        &paths.checkpoint_file(&id),
        show_progress.then_some(&mut progress as &mut dyn FnMut(u64)),
    );
    report.notes.extend(notes);

    if json {
        print_stdout(&output::verify_json(&report));
    }
    match output::verify_failure(&report) {
        None => {
            if !json {
                print_stdout(&output::verify_pass_text(&report));
            }
            Ok(())
        }
        Some(err) => {
            if !json {
                eprint!("{}", output::verify_warnings(&report));
            }
            Err(err)
        }
    }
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
    // The credential comes first: nothing is created or contacted without it (FR-029, FR-030).
    let credential = secrets::resolve(&paths, std::env::var_os(secrets::ENV_VAR))?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let agents = instance::production_agents(
        credential,
        &config.ai,
        std::env::var(actrader::gateway::anthropic::URL_VAR).ok(),
        Arc::clone(&clock),
    )?;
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
        agents: Some(agents),
    };
    let mut started = instance::start(&deps, Arc::new(exchange), &config, None).await?;
    let snapshot = started.snapshot();
    if snapshot.state == InstanceState::Running {
        print_stdout(&output::startup_summary(
            &snapshot,
            &started.records_dir(&deps.paths),
        ));
        print_stdout(&output::market_summary(&started.market_view()));
    }
    let cause = started.wait_for_stop().await;
    let record = started.stop(cause).await?;
    print_stdout(&output::stop_line(&record));
    Ok(())
}
