#![forbid(unsafe_code)]

use std::io::{IsTerminal as _, Write as _};
use std::process::ExitCode;
use std::sync::Arc;

use actrader::audit::records::{RecordIndex, RecordsError};
use actrader::audit::verify::{Note, NoteKind};
use actrader::audit::{self, perms};
use actrader::cli::{self, Cli, Command};
use actrader::clock::{Clock, SystemClock};
use actrader::config::ResolvedConfig;
use actrader::config::ai::PROVIDER_CLAUDE_CODE;
use actrader::domain::state::InstanceState;
use actrader::error::AppError;
use actrader::exchange::{self, ConnectError};
use actrader::gateway::claude_code;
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
        Command::Resume(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            resume(&paths, &store, &args)
        }
        Command::Risk(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            risk(&paths, &store, &args.id, args.json)
        }
        Command::Verify(args) => verify(&args.id, args.json),
        Command::Dashboard(args) => {
            // Validate first (exit 2): nothing is resolved, read or bound for a bad argument.
            let (id, port) = args.validate()?;
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    AppError::runtime(
                        format!("cannot start the async runtime: {e}"),
                        "nothing is served",
                        "check system resource limits and try again",
                    )
                })?;
            runtime.block_on(reopen_dashboard(paths, id, port.map(u16::from)))
        }
        Command::Trades(args) => trades(&args.instance, args.json),
        Command::Record {
            command: cli::RecordCommand::Show(args),
        } => record_show(&args.instance, args.record_id.as_deref(), args.json),
    }
}

/// `dashboard`: serve a non-running Instance's stored records read-only until SIGINT/SIGTERM
/// (contracts/cli.md). No exchange adapter, gateway, news client or execution task exists in this
/// process, and nothing under the data directory is written, locked or created.
async fn reopen_dashboard(
    paths: Paths,
    id: actrader::ids::InstanceId,
    port: Option<u16>,
) -> Result<(), AppError> {
    use actrader::dashboard::guard::{Guard, OsSecretSource, SessionSecret};
    use actrader::dashboard::source::{self, Liveness};
    use tokio::signal::unix::{SignalKind, signal};

    if !paths.record_file(&id).is_file() {
        return Err(AppError::not_found(
            format!("no Instance \"{id}\""),
            "nothing read",
            "run `actrader list`",
        ));
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let (record, liveness) = Store::new(paths.clone(), Arc::clone(&clock)).peek(&id)?;
    if liveness == Liveness::Alive {
        let address = record
            .dashboard_address
            .as_deref()
            .unwrap_or("not published yet");
        return Err(AppError::runtime(
            format!("Instance {id} is running; its dashboard is {address}"),
            "nothing was started",
            format!("open {address}"),
        ));
    }
    let source = source::stored(record, liveness, paths.records_dir(&id), clock.now())?;
    let listen_failed = |port: u16, e: std::io::Error| {
        AppError::runtime(
            format!("cannot listen on 127.0.0.1:{port}: {e}"),
            "nothing is served",
            "choose another --port, or omit it to use a free port",
        )
    };
    let wanted = port.unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", wanted))
        .await
        .map_err(|e| listen_failed(wanted, e))?;
    let bound = listener
        .local_addr()
        .map_err(|e| listen_failed(wanted, e))?;
    let signals = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    );
    let (mut int, mut term) = match signals {
        (Ok(int), Ok(term)) => (int, term),
        (Err(e), _) | (_, Err(e)) => {
            return Err(AppError::runtime(
                format!("cannot listen for interrupt signals: {e}"),
                "nothing is served",
                "check system resource limits and try again",
            ));
        }
    };
    let guard = Guard::new(bound.port(), SessionSecret::generate(&OsSecretSource));
    let app = actrader::dashboard::router(source, guard);
    print_stdout(&format!("http://127.0.0.1:{}/\n", bound.port()));
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = int.recv() => {}
                _ = term.recv() => {}
            }
        })
        .await
        .map_err(|e| {
            AppError::runtime(
                format!("the dashboard stopped serving: {e}"),
                "nothing was changed",
                "run `actrader dashboard` again",
            )
        })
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
    let loaded = RecordIndex::build(&trail)
        .and_then(|index| index.load(wanted.as_ref()))
        .map_err(|e| match e {
            RecordsError::Unreadable { path, cause } => AppError::runtime(
                format!("cannot read {}: {cause}", path.display()),
                "nothing was changed",
                "check the file and that you own the state directory",
            ),
            _ => none_yet(),
        })?;
    let (seq, format, record, execution) =
        (loaded.seq, loaded.format, loaded.record, loaded.execution);
    // A request made in this cycle, and whether anyone can still decide it.
    let folded = actrader::approval::fold::fold_trail(&trail, actrader::domain::mode::Mode::Paper)
        .map_err(|e| {
            AppError::runtime(
                format!("cannot read {}: {e}", trail.display()),
                "nothing was changed",
                "check the file and that you own the state directory",
            )
        })?;
    let approval = folded
        .outcomes
        .iter()
        .find(|o| &o.request.decision_record_id == record.base.base.record_id.as_uuid());
    let running = matches!(
        store()?.peek(&id),
        Ok((_, actrader::dashboard::source::Liveness::Alive))
    );
    let text = if json {
        output::record_show_json_with(
            &id.to_string(),
            seq,
            format,
            &record.base,
            approval.map(|o| output::record_show_approval_json(o, running)),
        )
    } else {
        let mut text = output::record_show_text(&id.to_string(), seq, format, &record.base);
        if let Some(outcome) = approval {
            text.push_str(&output::record_show_approval_text(outcome, running));
        }
        text.push_str(&output::record_show_v4_text(&record, &execution));
        text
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
    // The provider is the one this Instance was started with, not the one configured now. Only
    // where a credential is, never the value; a store that cannot be used reads "not found".
    let claude_code = record
        .settings
        .iter()
        .any(|s| s.key == "ai.provider" && s.value == PROVIDER_CLAUDE_CODE);
    let credential = if claude_code {
        output::AiCredentialStatus::not_required()
    } else {
        output::AiCredentialStatus::of(
            secrets::resolve(paths, std::env::var_os(secrets::ENV_VAR))
                .ok()
                .map(|c| c.source),
        )
    };
    // Policy halts are read from the risk-state sidecar, never from the trail.
    let halts: Vec<output::HaltView> = audit::risk_state_file::read(&paths.records_dir(&record.id))
        .ok()
        .flatten()
        .map(|state| {
            state
                .active_halts
                .iter()
                .map(output::HaltView::of)
                .collect()
        })
        .unwrap_or_default();
    // The simulated account is read from its sidecar; the trail stays the source of truth.
    let bid = market
        .as_ref()
        .and_then(|view| view.book.as_ref())
        .map(|book| book.bid);
    let paper = output::PaperView::read(&paths.records_dir(&record.id), bid, record.state);
    let ai = audit::ai_availability_file::report(&paths.records_dir(&record.id), record.state);
    let text = if json {
        output::with_paper_json(
            &output::status_json_halts(
                &record,
                market.as_ref(),
                audit.as_ref(),
                Some(&credential),
                &halts,
            ),
            paper.as_ref(),
        )
    } else {
        output::status_text_paper(
            &record,
            market.as_ref(),
            audit.as_ref(),
            Some(&credential),
            &halts,
            paper.as_ref(),
        )
    };
    // The threshold in force is folded from the trail's `approval` entries (FR-003).
    let threshold =
        actrader::approval::fold::fold_trail(&paths.trail_file(&record.id), record.mode)
            .map(|fold| output::ThresholdLine::of(&fold.threshold, record.pair.quote()))
            .ok();
    print_stdout(&if json {
        let text = output::with_ai_json(&text, ai.as_ref());
        match &threshold {
            Some(line) => output::with_threshold_json(&text, line),
            None => text,
        }
    } else {
        let text = output::with_ai_text(&text, ai.as_ref());
        match &threshold {
            Some(line) => output::with_threshold_text(&text, line),
            None => text,
        }
    });
    Ok(())
}

/// `trades`: read-only, any lifecycle state; rebuilt from the audit trail (contracts/cli.md). A
/// trail that does not verify is still shown, with a warning on stderr.
fn trades(instance: &str, json: bool) -> Result<(), AppError> {
    let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
    let unknown = || {
        AppError::runtime(
            format!("no Instance \"{instance}\""),
            "nothing read",
            "run actrader list",
        )
    };
    let id = instance
        .parse::<actrader::ids::InstanceId>()
        .map_err(|_| unknown())?;
    if !paths.record_file(&id).is_file() {
        return Err(unknown());
    }
    let trail = paths.trail_file(&id);
    let folded = audit::trades::fold_trail(&trail).map_err(|e| {
        AppError::runtime(
            format!("cannot read {}: {e}", trail.display()),
            "nothing was changed",
            "check the file and that you own the state directory",
        )
    })?;
    if trail.is_file() {
        let report = audit::verify::verify(&id, &trail, &paths.checkpoint_file(&id), None);
        if !report.passed() {
            let at = report
                .failure
                .as_ref()
                .and_then(|f| f.position)
                .map_or_else(String::new, |p| format!(" at entry {p}"));
            eprintln!(
                "warning: the audit trail of {id} does not verify{at}; run `actrader verify {id}`"
            );
        }
    }
    print_stdout(&if json {
        output::trades_json(&id.to_string(), &folded)
    } else {
        output::trades_text(&folded)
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

/// `risk`: read-only; the sidecar, the lifecycle file and the tail of the trail, in any state.
fn risk(paths: &Paths, store: &Store, id: &str, json: bool) -> Result<(), AppError> {
    use actrader::config::limits::{LimitKey, Syntax, parse_limit};
    use actrader::policy::input::PolicyLimits;
    let record = store.get(&cli::parse_id(id)?)?;
    let unreadable = |what: &str, e: std::io::Error| {
        AppError::runtime(
            format!("cannot read the {what} of Instance {}: {e}", record.id),
            "nothing was changed",
            "check the files under the Instance's records directory and that you own them",
        )
    };
    // The limits in force are the Instance's own settings, as `start` stored them.
    let limits = PolicyLimits::from_values(|key: LimitKey| {
        record
            .settings
            .iter()
            .find(|s| s.key == key.key())
            .and_then(|s| parse_limit(key, &s.value, Syntax::CommandLine).ok())
            .unwrap_or(key.spec().default)
    });
    let state = audit::risk_state_file::read(&paths.records_dir(&record.id))
        .map_err(|e| unreadable("risk state", e))?;
    let latest = audit::latest::latest_evaluation(&paths.trail_file(&record.id))
        .map_err(|e| unreadable("audit trail", e))?;
    let report = output::RiskReport {
        instance_id: record.id.to_string(),
        state: record.state,
        limits: &limits,
        risk_state: state.as_ref(),
        latest_evaluation: latest.as_ref(),
    };
    print_stdout(&if json {
        output::render_risk_json(&report)
    } else {
        output::render_risk_human(&report)
    });
    Ok(())
}

/// `resume`: validate the flags (exit 2), the Instance (3), that it is running with a drawdown
/// halt (1), then write the request the running Instance applies at its next risk evaluation.
fn resume(paths: &Paths, store: &Store, args: &cli::ResumeArgs) -> Result<(), AppError> {
    use actrader::policy::risk_state::{HaltRule, PeakChoice};
    let usage = |problem: &str, fix: &str| AppError::invalid(problem, "nothing was changed", fix);
    if !args.acknowledge {
        return Err(usage(
            "--acknowledge is required to resume after a drawdown halt",
            "add --acknowledge to confirm you have read the halt",
        ));
    }
    let peak = match (args.reset_peak, args.keep_peak) {
        (true, true) => {
            return Err(usage(
                "--reset-peak and --keep-peak cannot be used together",
                "choose one of --reset-peak or --keep-peak",
            ));
        }
        (false, false) => {
            return Err(usage(
                "one of --reset-peak or --keep-peak is required",
                "add --reset-peak or --keep-peak",
            ));
        }
        (true, false) => PeakChoice::Reset,
        (false, true) => PeakChoice::Keep,
    };
    let id = cli::parse_id(&args.id)?;
    let record = store.get(&id)?;
    let not_running = || {
        AppError::runtime(
            format!("Instance {id} is not running"),
            "nothing was changed",
            "start the Instance again; a halt does not survive its end",
        )
    };
    if record.state.is_terminal() {
        return Err(not_running());
    }
    let halted_by_drawdown = actrader::audit::risk_state_file::read(&paths.records_dir(&id))
        .ok()
        .flatten()
        .is_some_and(|state| {
            state
                .active_halts
                .iter()
                .any(|h| h.rule == HaltRule::InstanceDrawdown)
        });
    if !halted_by_drawdown {
        return Err(AppError::runtime(
            format!("Instance {id} has no drawdown halt to resume"),
            "nothing was changed",
            "a daily-loss halt ends by itself at 00:00 universal time, and the audit-write halt is not cleared by resume; see `actrader status`",
        ));
    }
    if !store.request_resume(&record, peak)? {
        return Err(not_running());
    }
    print_stdout(&format!(
        "resume requested for {id}; applied at the next risk evaluation\n"
    ));
    Ok(())
}

fn stop(store: &Store, id: &str) -> Result<(), AppError> {
    let id = cli::parse_id(id)?;
    let line = match store.stop(&id, STOP_TIMEOUT)? {
        StopOutcome::Stopped(r) => stop_line_of(&r),
        StopOutcome::AlreadyStopped(r) => output::already_stopped_line(&r),
        StopOutcome::NotRunning(r) => output::not_running_line(&r),
    };
    print_stdout(&line);
    Ok(())
}

/// The line for an Instance that just stopped: it names a simulated position left open.
fn stop_line_of(record: &actrader::store::Record) -> String {
    let paper = Paths::resolve(std::env::var_os("ACTRADER_HOME"))
        .ok()
        .and_then(|paths| {
            output::PaperView::read(&paths.records_dir(&record.id), None, record.state)
        });
    match paper {
        Some(paper) => output::stop_line_with_position(record, &paper),
        None => output::stop_line(record),
    }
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
    // Access to the model provider comes first: nothing is created or contacted without it
    // (004 FR-029, FR-030; 008 FR-005). With Claude Code no API key is looked up (FR-003).
    let access = if config.ai.provider.value == PROVIDER_CLAUDE_CODE {
        let readiness = claude_code::start_check(|name| std::env::var_os(name)).await?;
        instance::AiAccess::ClaudeCode(readiness.into_program()?)
    } else {
        let key = secrets::resolve(&paths, std::env::var_os(secrets::ENV_VAR))?;
        instance::AiAccess::ApiKey(key)
    };
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let agents = instance::production_agents(
        access,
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
        if config.ai.provider.value == PROVIDER_CLAUDE_CODE {
            print_stdout(output::CLAUDE_CODE_NOTICE);
        }
    }
    let cause = started.wait_for_stop().await;
    let record = started.stop(cause).await?;
    print_stdout(&stop_line_of(&record));
    Ok(())
}
