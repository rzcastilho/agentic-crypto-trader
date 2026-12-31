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
use actrader::ids::{IdGenerator as _, UuidV7Generator};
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
            if args.fresh {
                actrader::recovery::choice::check_fresh_allowed(config.mode.value)?;
            }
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
            runtime.block_on(start(paths, config, &args))
        }
        Command::List(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            list(&paths, &store, args.json)
        }
        Command::Status(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            status(&paths, &store, &args.id, args.json)
        }
        Command::Stop(args) => stop(&store()?, &args.id),
        Command::Kill(args) => {
            let choice = args.choice()?;
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            kill(&paths, &store, &args, choice)
        }
        Command::Resume(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            resume(&paths, &store, &args)
        }
        Command::Reconcile(args) => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            let store = Store::new(paths.clone(), Arc::new(SystemClock));
            reconcile(&paths, &store, &args)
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
        Command::Profile { command } => {
            let paths = Paths::resolve(std::env::var_os("ACTRADER_HOME"))?;
            profile(&paths, command)
        }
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
    // Alert counts and the alert centre, read-only (no controls on a stopped Instance). Only an
    // account log that already exists is opened: this process creates nothing (FR-013).
    let alerts = paths
        .account_store_file()
        .is_file()
        .then(|| actrader::alerts::store::AccountStore::open(&paths, Arc::clone(&clock)).ok())
        .flatten()
        .map(|store| {
            actrader::dashboard::alerts_page::AlertsHandle::new(
                Arc::new(store),
                Arc::new(UuidV7Generator),
                id.to_string(),
            )
            .with_channel(
                Arc::new(actrader::notify::destination::SecretChannelSource::new(
                    paths.clone(),
                )),
                &paths,
            )
        });
    let app = actrader::dashboard::router_with_alerts(source, guard, None, alerts);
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

/// `profile list|show|delete` (contracts/cli.md).
fn profile(paths: &Paths, command: cli::ProfileCommand) -> Result<(), AppError> {
    use actrader::profile_cmd;
    match command {
        cli::ProfileCommand::List(args) => {
            print_stdout(&profile_cmd::list(paths, args.json));
            Ok(())
        }
        cli::ProfileCommand::Show(args) => {
            print_stdout(&profile_cmd::show(paths, &args.name, args.json)?);
            Ok(())
        }
        cli::ProfileCommand::Delete(args) => profile_delete(paths, &args),
    }
}

/// `profile delete`: ask on a terminal (or `--yes`), then delete through a reachable Running
/// Instance's inbox, which records it; otherwise delete here and log it.
fn profile_delete(paths: &Paths, args: &cli::ProfileDeleteArgs) -> Result<(), AppError> {
    use actrader::control::inbox;
    use actrader::control::request::{
        CONTROL_REQUEST_FORMAT, ControlAction, ControlRequest, Origin, Outcome,
    };
    let name = &args.name;
    let path = actrader::profile_cmd::require_for_delete(paths, name)?;
    if !args.yes {
        if !std::io::stdin().is_terminal() {
            return Err(AppError::runtime(
                "Refused: no terminal to confirm on",
                "nothing was deleted",
                format!("pass --yes to delete profile {name}"),
            ));
        }
        print_stdout(&format!("Delete profile {name}? [y/N] "));
        let mut reply = String::new();
        let _ = std::io::stdin().read_line(&mut reply);
        if !matches!(reply.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err(AppError::runtime(
                "Nothing was deleted.",
                "the profile is still there",
                format!("run `actrader profile delete {name}` again and answer y"),
            ));
        }
    }
    let store = Store::new(paths.clone(), Arc::new(SystemClock));
    let running = store.list().ok().and_then(|l| {
        l.records
            .into_iter()
            .find(|r| r.state == InstanceState::Running)
    });
    if let Some(record) = running {
        let dir = paths.control_dir(&record.id);
        let request_id = *UuidV7Generator.next_id().as_uuid();
        let request = ControlRequest {
            format: CONTROL_REQUEST_FORMAT,
            request_id,
            origin: Origin::CommandLine,
            requested_at: SystemClock.now(),
            action: ControlAction::ConfigProfileDelete { name: name.clone() },
            confirmation_text: format!("Delete profile {name}."),
            confirmed: true,
        };
        if inbox::write_request(&dir, &request).is_ok() {
            let deadline = std::time::Instant::now() + control_wait();
            while std::time::Instant::now() < deadline {
                if let Ok(Some(answer)) = inbox::read_answer(&dir, request_id) {
                    let _ = inbox::remove_answer(&dir, request_id);
                    return match (answer.outcome, answer.reason) {
                        (Outcome::Refused, Some(reason)) => Err(output::control_refusal(&reason)),
                        _ => {
                            print_stdout(&format!("Deleted profile {name}.\n"));
                            Ok(())
                        }
                    };
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // Nobody answered: take the request back and delete here.
            let _ = inbox::remove_request(&dir, request_id);
        }
    }
    actrader::profile_cmd::delete_local(&path, name)?;
    print_stdout(&format!("Deleted profile {name}.\n"));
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

/// What `list` and `status` say of an Instance's recovery state: derived Failed with its offline
/// time, the Instance that superseded it (feature 014).
fn recovery_view(
    paths: &Paths,
    store: &Store,
    record: &actrader::store::Record,
) -> output::RecoveryView {
    let liveness = store
        .peek(&record.id)
        .map_or(actrader::dashboard::source::Liveness::NotAlive, |(_, l)| l);
    output::RecoveryView::read(paths, record, liveness)
}

fn list(paths: &Paths, store: &Store, json: bool) -> Result<(), AppError> {
    let listing = store.list()?;
    let views: Vec<output::RecoveryView> = listing
        .records
        .iter()
        .map(|record| recovery_view(paths, store, record))
        .collect();
    if json {
        print_stdout(&output::list_json_recovery(
            &listing.records,
            &listing.errors,
            &views,
        ));
    } else {
        for e in &listing.errors {
            eprint!("{}", output::record_error_line(e));
        }
        print_stdout(&output::list_table_recovery(&listing.records, &views));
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
    let kill = kill_view(paths, &record);
    // The AI spend, warning and halts come from the trail and the record (feature 012, FR-027).
    let trail = paths.trail_file(&record.id);
    let replay = actrader::spend::ThirtyDayReplay::from_trail(&trail);
    let spend_settings = actrader::spend::report::SpendSettings::read(&record, &trail);
    let mut halt_rules: Vec<String> = halts
        .iter()
        .map(|h| h.rule.as_str().to_owned())
        .filter(|rule| rule.starts_with("ai-spend"))
        .collect();
    let thirty_day = actrader::policy::risk_state::HaltRule::AiSpend30Day.as_str();
    if replay.halt.is_some() && !halt_rules.iter().any(|rule| rule == thirty_day) {
        halt_rules.push(thirty_day.to_owned());
    }
    let mut spend_report =
        actrader::spend::report::CostsReport::build(&actrader::spend::report::ReportInputs {
            trail: &trail,
            now: time::OffsetDateTime::now_utc(),
            mode: record.mode.to_string(),
            quote: record.pair.quote().to_owned(),
            allocation: record.allocation.get(),
            settings: &spend_settings,
            halts: halt_rules,
            warning: replay.warning,
        });
    spend_report.estimate =
        actrader::spend::report::estimate_view(&spend_settings, &record, &trail);
    // The account's alerts: a read-only fold of the account log (feature 013, FR-032).
    let alerts = output::AlertsView::read(&paths.account_store_file())
        .inspect_err(|e| eprintln!("alerts unavailable: {e}"))
        .ok();
    let notifications = output::NotificationsView::read(
        paths,
        std::env::var_os(actrader::secrets::NOTIFICATION_DESTINATION_ENV_VAR),
    )
    .inspect_err(|e| eprintln!("notifications unavailable: {e}"))
    .ok();
    let health = output::HealthView::read(
        paths,
        record.id,
        record.mode == actrader::domain::mode::Mode::Paper,
        actrader::notify::destination::resolve(
            paths,
            std::env::var_os(actrader::secrets::NOTIFICATION_DESTINATION_ENV_VAR),
        )
        .status()
        .is_configured(),
    )
    .inspect_err(|e| eprintln!("health unavailable: {e}"))
    .ok();
    let recovery = recovery_view(paths, store, &record).with_history(paths, &record);
    print_stdout(&if json {
        let text = output::with_recovery_json(&text, &recovery);
        let text = output::with_ai_spend_json(&text, &spend_report);
        let text = output::with_ai_json(&text, ai.as_ref());
        let text = match &alerts {
            Some(alerts) => output::with_alerts_json(&text, alerts),
            None => text,
        };
        let text = match &notifications {
            Some(n) => output::with_notifications_json(&text, n),
            None => text,
        };
        let text = match &health {
            Some(h) => output::with_health_json(&text, h),
            None => text,
        };
        let text = match &threshold {
            Some(line) => output::with_threshold_json(&text, line),
            None => text,
        };
        output::with_kill_and_halts_json(&text, kill.as_ref(), &halts, true)
    } else {
        let text = output::with_recovery_text(&text, &recovery);
        let text = output::with_ai_spend_text(&text, &spend_report);
        let text = output::with_ai_text(&text, ai.as_ref());
        let text = match &alerts {
            Some(alerts) => output::with_alerts_text(&text, alerts),
            None => text,
        };
        let text = match &notifications {
            Some(n) => output::with_notifications_text(&text, n),
            None => text,
        };
        let text = match &health {
            Some(h) => output::with_health_text(&text, h),
            None => text,
        };
        let text = match &threshold {
            Some(line) => output::with_threshold_text(&text, line),
            None => text,
        };
        output::with_kill_text(&text, kill.as_ref())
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

    // The account alert log (feature 013) has its own chain; a break in it fails the command too.
    let account_failure = account_log_failure(&paths);

    if json {
        print_stdout(&output::verify_json(&report));
    }
    if let Some(err) = account_failure
        && report.passed()
    {
        return Err(err);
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

/// Check the account alert log chain; `None` when it is intact or does not exist yet.
fn account_log_failure(paths: &Paths) -> Option<AppError> {
    let log = paths.account_store_file();
    match audit::verify::verify_account_log(&log) {
        Ok(report) => report.failure.map(|(line, failure)| {
            AppError::runtime(
                format!(
                    "the account alert log {} fails verification at line {line}: {}",
                    log.display(),
                    failure.phrase()
                ),
                "nothing was changed",
                "keep the file as it is and restore it from a backup if you have one",
            )
        }),
        Err(e) => Some(AppError::runtime(
            format!("cannot read the account alert log {}: {e}", log.display()),
            "nothing was changed",
            "check that you own the file and can read it",
        )),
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
    let kill = kill_view(paths, &record);
    let halts: Vec<output::HaltView> = state
        .as_ref()
        .map(|s| s.active_halts.iter().map(output::HaltView::of).collect())
        .unwrap_or_default();
    print_stdout(&if json {
        output::with_kill_and_halts_json(
            &output::render_risk_json(&report),
            kill.as_ref(),
            &halts,
            false,
        )
    } else {
        output::with_kill_risk_text(&output::render_risk_human(&report), kill.as_ref())
    });
    Ok(())
}

/// The kill in force, folded from the Instance's trail; `None` when it is not killed (feature 010).
fn kill_view(paths: &Paths, record: &actrader::store::Record) -> Option<output::KillView> {
    if record.state != actrader::domain::state::InstanceState::Killed {
        return None;
    }
    actrader::control::fold::fold_trail(&paths.trail_file(&record.id))
        .ok()?
        .kill
        .as_ref()
        .map(output::KillView::of)
}

/// `kill`: restate the effect, ask (or take `--yes`), write the request into the Instance's inbox
/// and wait for its answer (contracts/cli.md). The choice is already validated (exit 2).
fn kill(
    paths: &Paths,
    store: &Store,
    args: &cli::KillArgs,
    choice: actrader::control::request::KillChoice,
) -> Result<(), AppError> {
    use actrader::control::confirm;
    use actrader::control::request::{ControlAction, KillChoice};
    let id = cli::parse_id(&args.id)?;
    let record = store.get(&id)?;
    if record.state.is_terminal() {
        return Err(output::control_not_running(&record));
    }
    let figures = confirm_figures(paths, store, &record);
    let restated = confirm::kill_text(&figures, choice == KillChoice::Flatten);
    send_control(
        paths,
        &record,
        ControlAction::Kill { choice },
        restated,
        args.yes,
        args.json,
    )
}

/// The figures a command-line confirmation restates, read from the Instance's sidecars: the
/// simulated position and orders, and the last published book. Nothing here asks an agent.
fn confirm_figures(
    paths: &Paths,
    store: &Store,
    record: &actrader::store::Record,
) -> actrader::control::confirm::ConfirmFigures {
    use actrader::control::confirm::{ConfirmFigures, LimitFigures, OpenOrderFigure, OrderRole};
    use actrader::execution::OrderPurpose;
    use rust_decimal::Decimal;
    let market = store.market(record);
    let bid = market
        .as_ref()
        .and_then(|view| view.book.as_ref())
        .map(|book| book.bid);
    let paper = output::PaperView::read(&paths.records_dir(&record.id), bid, record.state);
    let held = paper.as_ref().and_then(|p| p.position.as_ref());
    let open_orders = paper
        .iter()
        .flat_map(|p| p.open_orders.iter())
        .filter(|o| o.status.is_live())
        .filter_map(|o| {
            let role = match o.purpose {
                OrderPurpose::Entry => OrderRole::Entry,
                OrderPurpose::ProtectiveStop => OrderRole::Stop,
                OrderPurpose::ProfitTarget => OrderRole::Target,
                _ => return None,
            };
            Some(OpenOrderFigure {
                id: o.order_id,
                role,
                quantity: o.quantity,
                filled: o.filled_quantity,
                price: o.limit_price.or(o.stop_price),
            })
        })
        .collect();
    ConfirmFigures {
        position_qty: held.map_or(Decimal::ZERO, |p| p.quantity),
        base_asset: record.pair.base().to_owned(),
        quote_asset: record.pair.quote().to_owned(),
        avg_entry: held.map(|p| p.average_entry),
        stop: held.map(|p| p.stop_price),
        target: held.and_then(|p| p.target_price),
        best_bid: bid,
        taker_fee_rate: market
            .as_ref()
            .map_or(Decimal::ZERO, |view| view.rules.fees.taker),
        open_orders,
        pending_approval: None,
        limits: LimitFigures {
            per_trade_risk: Decimal::ZERO,
            daily_loss: Decimal::ZERO,
            drawdown: Decimal::ZERO,
            entries_per_day: 0,
        },
        autonomy_threshold: None,
        daily_loss_measured: Decimal::ZERO,
        drawdown_measured: Decimal::ZERO,
        peak: Decimal::ZERO,
        equity: Decimal::ZERO,
        page_stale: !market.as_ref().is_some_and(|view| view.current),
    }
}

/// How long the command waits for the Instance's answer: 10 s unless a test shortens it.
fn control_wait() -> std::time::Duration {
    std::env::var("ACTRADER_CONTROL_WAIT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(
            std::time::Duration::from_secs(10),
            std::time::Duration::from_millis,
        )
}

/// Whether a typed reply is the word `yes` (any case, surrounding space ignored).
fn is_yes(reply: &str) -> bool {
    reply.trim().eq_ignore_ascii_case("yes")
}

/// Ask on a terminal: restate the effect, then read one line. Without a terminal and without
/// `--yes` nothing is asked and nothing is changed.
fn confirm_on_terminal(restated: &str, yes: bool) -> Result<(), AppError> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err(AppError::runtime(
            "confirmation required",
            "nothing was changed",
            "re-run with --yes or from a terminal",
        ));
    }
    print_stdout(&format!("{restated}\nType yes to confirm: "));
    let mut reply = String::new();
    let _ = std::io::stdin().read_line(&mut reply);
    if is_yes(&reply) {
        Ok(())
    } else {
        Err(AppError::runtime(
            "not confirmed",
            "nothing was changed",
            "run the command again and type yes to confirm",
        ))
    }
}

/// Write one control request into the Instance's inbox and wait for its answer: `done` and
/// `no_change` exit 0, `refused` exits 1 with what / did / next, no answer in time exits 3.
fn send_control(
    paths: &Paths,
    record: &actrader::store::Record,
    action: actrader::control::request::ControlAction,
    restated: String,
    yes: bool,
    json: bool,
) -> Result<(), AppError> {
    use actrader::control::inbox;
    use actrader::control::request::{CONTROL_REQUEST_FORMAT, ControlRequest, Origin, Outcome};
    confirm_on_terminal(&restated, yes)?;
    let request_id = *UuidV7Generator.next_id().as_uuid();
    let request = ControlRequest {
        format: CONTROL_REQUEST_FORMAT,
        request_id,
        origin: Origin::CommandLine,
        requested_at: SystemClock.now(),
        action,
        confirmation_text: restated.clone(),
        confirmed: true,
    };
    let io_error = |what: &str, e: std::io::Error| {
        AppError::runtime(
            format!(
                "cannot {what} the control inbox of Instance {}: {e}",
                record.id
            ),
            "nothing was changed",
            "check that you own the state directory",
        )
    };
    let dir = paths.control_dir(&record.id);
    inbox::write_request(&dir, &request).map_err(|e| io_error("write to", e))?;
    let deadline = std::time::Instant::now() + control_wait();
    let answer = loop {
        match inbox::read_answer(&dir, request_id) {
            Ok(Some(answer)) => break answer,
            Ok(None) => {}
            Err(e) => return Err(io_error("read from", e)),
        }
        if std::time::Instant::now() >= deadline {
            if json {
                print_stdout(&output::control_pending_json(request_id, record.state));
            }
            return Err(output::control_no_answer(&record.id));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let _ = inbox::remove_answer(&dir, request_id);
    let paper = output::PaperView::read(&paths.records_dir(&record.id), None, answer.status.state);
    let position = output::ControlPosition::of(paper.as_ref().and_then(|p| p.position.as_ref()));
    print_stdout(&if json {
        output::control_answer_json(&answer, &position)
    } else if answer.outcome == Outcome::Refused {
        String::new()
    } else {
        output::control_answer_text(&answer, &restated, &position)
    });
    match (answer.outcome, &answer.reason) {
        (Outcome::Refused, Some(reason)) => Err(output::control_refusal(reason)),
        _ => Ok(()),
    }
}

/// `resume`: validate the flags (exit 2), the Instance (3), then either resume a Killed Instance
/// through its inbox, or, for a drawdown halt, write the request the running Instance applies.
fn resume(paths: &Paths, store: &Store, args: &cli::ResumeArgs) -> Result<(), AppError> {
    use actrader::policy::risk_state::{HaltRule, PeakChoice};
    let usage = |problem: &str, fix: &str| AppError::invalid(problem, "nothing was changed", fix);
    if !args.acknowledge {
        return Err(usage(
            "--acknowledge is required to resume after a drawdown halt or a kill",
            "add --acknowledge to confirm you have read the halt or the kill",
        ));
    }
    if args.reset_peak && args.keep_peak {
        return Err(usage(
            "--reset-peak and --keep-peak cannot be used together",
            "choose one of --reset-peak or --keep-peak",
        ));
    }
    let id = cli::parse_id(&args.id)?;
    let known = store.get(&id);
    let killed = known
        .as_ref()
        .is_ok_and(|r| r.state == InstanceState::Killed);
    if killed {
        let record = known?;
        if args.reset_peak || args.keep_peak {
            return Err(usage(
                "the Instance is Killed: resume from Killed first, then resume the drawdown halt with a peak choice",
                "run `actrader resume <id> --acknowledge` without a peak flag",
            ));
        }
        let restated =
            actrader::control::confirm::resume_killed_text(&confirm_figures(paths, store, &record));
        return send_control(
            paths,
            &record,
            actrader::control::request::ControlAction::ResumeKilled { acknowledged: true },
            restated,
            args.yes,
            args.json,
        );
    }
    let peak = match (args.reset_peak, args.keep_peak) {
        (false, false) => {
            return Err(usage(
                "one of --reset-peak or --keep-peak is required",
                "add --reset-peak or --keep-peak",
            ));
        }
        (true, _) => PeakChoice::Reset,
        (false, true) => PeakChoice::Keep,
    };
    let record = known?;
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
    let unsure = actrader::audit::risk_state_file::read(&paths.records_dir(&id))
        .ok()
        .flatten()
        .is_some_and(|state| state.unreconciled_cause().is_some());
    if !halted_by_drawdown && unsure {
        return Err(AppError::runtime(
            "This halt is an unreconciled-state halt; resume does not clear it".to_owned(),
            "nothing was changed",
            format!(
                "run `actrader reconcile {id}` after fixing the cause, or stop and `start --fresh`"
            ),
        ));
    }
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

/// `reconcile`: re-run reconciliation on a running Instance through its inbox (contracts/cli.md).
/// Exit 0 for a consistent or corrected result, 1 for a result still unexplained or an Instance
/// that is not running, 3 for an unknown id.
fn reconcile(paths: &Paths, store: &Store, args: &cli::ReconcileArgs) -> Result<(), AppError> {
    let id = cli::parse_id(&args.id)?;
    let record = store.get(&id)?;
    if record.state.is_terminal()
        || !matches!(
            record.state,
            InstanceState::Running | InstanceState::Halted | InstanceState::Killed
        )
    {
        return Err(AppError::runtime(
            format!("Instance {id} is not running"),
            "nothing was changed",
            "start it: recovery reconciles on start",
        ));
    }
    send_control(
        paths,
        &record,
        actrader::control::request::ControlAction::Reconcile,
        "Re-run reconciliation: settle open order intents, compare the records with the venue \
         and check the stored state. A consistent result clears an unsure halt."
            .to_owned(),
        true,
        args.json,
    )?;
    if !args.json {
        print_stdout("Reconciliation consistent; unsure halt cleared; state Running\n");
    }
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

async fn start(
    paths: Paths,
    config: ResolvedConfig,
    args: &cli::StartArgs,
) -> Result<(), AppError> {
    // Access to the model provider comes first: nothing is created or contacted without it
    // (004 FR-029, FR-030; 008 FR-005). With Claude Code no API key is looked up (FR-003).
    let access = if config.ai.provider.value == PROVIDER_CLAUDE_CODE {
        let readiness = claude_code::start_check(|name| std::env::var_os(name)).await?;
        instance::AiAccess::ClaudeCode(readiness.into_program()?)
    } else {
        let key = secrets::resolve(&paths, std::env::var_os(secrets::ENV_VAR))?;
        instance::AiAccess::ApiKey(key)
    };
    // An Anthropic start whose tiers are not all priced is refused before anything is created: its
    // spend could not be capped (012 FR-004). A new Instance has no earlier cycles to measure.
    let spend_plan = actrader::spend::StartPlan::resolve(&config, &[])?;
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
    let mut decide = actrader::recovery::choice::decider(
        &deps.paths,
        &config,
        args,
        actrader::recovery::choice::Terminal::process(),
    );
    let options = instance::StartOptions {
        fresh: args.fresh,
        decide: Some(&mut decide),
    };
    let mut started =
        instance::start_with_options(&deps, Arc::new(exchange), &config, None, None, options)
            .await?;
    let snapshot = started.snapshot();
    // A fresh start says what it left behind (contracts/cli.md "Fresh start").
    if let Some(left) = started.left_behind() {
        print_stdout(&format!("{}\n", left.line()));
    }
    // A resumed Instance says what recovery did before the usual startup summary (FR-019).
    if let Some(recovered) = started.recovery() {
        print_stdout(&output::recovery_summary(
            &recovered.summary,
            Some(&recovered.offline),
        ));
    }
    if snapshot.state == InstanceState::Running {
        print_stdout(&output::startup_summary(
            &snapshot,
            &started.records_dir(&deps.paths),
        ));
        print_stdout(&notifications_line(&deps.paths));
        print_stdout(&output::spend_summary(&spend_plan));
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

/// The startup `Notifications:` line: the channel as the secret store and environment describe
/// it, and the account's minimum severity (feature 013).
fn notifications_line(paths: &Paths) -> String {
    let min = actrader::alerts::store::AccountStore::read_state(&paths.account_store_file())
        .map(|state| state.settings.min_severity)
        .unwrap_or(actrader::alerts::Severity::Warning);
    actrader::notify::destination::startup_line(
        paths,
        std::env::var_os(actrader::secrets::NOTIFICATION_DESTINATION_ENV_VAR),
        min,
    )
}

#[cfg(test)]
mod tests {
    use super::is_yes;

    #[test]
    fn only_the_word_yes_confirms() {
        for reply in ["yes", "YES\n", "  Yes  \n"] {
            assert!(is_yes(reply), "{reply:?}");
        }
        for reply in ["", "y", "no", "yes please", "yess", "\n"] {
            assert!(!is_yes(reply), "{reply:?}");
        }
    }
}
