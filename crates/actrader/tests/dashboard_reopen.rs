//! `actrader dashboard <ID> [--port]` (contracts/cli.md): a stopped Instance reopened read-only
//! from its stored records. Spawned-binary tests: the stdout line, the exit codes and messages,
//! SIGINT, and the guarantees — nothing under the data directory changes (SC-008) and nothing
//! is sent to an exchange or provider.

mod common;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use actrader::ids::{IdGenerator, UuidV7Generator};
use common::BIN;
use common::dashboard::{Fixture, get, hash_dir, paper_file};

/// A loopback listener standing in for the exchange and the model provider: it only counts the
/// connections made to it.
struct Tripwire {
    listener: TcpListener,
}

impl Tripwire {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind tripwire");
        listener.set_nonblocking(true).expect("nonblocking");
        Self { listener }
    }

    fn url(&self) -> String {
        format!("http://{}", self.listener.local_addr().unwrap())
    }

    fn connections(&self) -> usize {
        std::iter::from_fn(|| self.listener.accept().ok()).count()
    }
}

fn command(home: &Path, tripwire: &Tripwire) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("ACTRADER_HOME", home)
        .env("ACTRADER_BINANCE_REST_URL", tripwire.url())
        .env(
            "ACTRADER_BINANCE_STREAM_URL",
            tripwire.url().replace("http", "ws"),
        )
        .env("ACTRADER_ANTHROPIC_URL", tripwire.url())
        .env("ACTRADER_AI_API_KEY", common::DUMMY_AI_KEY)
        .env_remove("ACTRADER_LOG")
        .stdin(Stdio::null());
    cmd
}

/// A serving `actrader dashboard`, killed when dropped.
struct Serving {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
    first_line: String,
    addr: SocketAddr,
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(home: &Path, tripwire: &Tripwire, args: &[&str]) -> Serving {
    let mut child = command(home, tripwire)
        .arg("dashboard")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn actrader dashboard");
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    stdout
        .read_line(&mut first_line)
        .expect("first stdout line");
    let url = first_line
        .trim_end()
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap_or_else(|| panic!("not an address line: {first_line:?}"));
    let addr: SocketAddr = format!("127.0.0.1:{url}").parse().expect("address");
    Serving {
        child,
        stdout,
        first_line,
        addr,
    }
}

/// Interrupt the process and wait for it; returns its exit status code and the rest of stdout
/// and stderr.
fn interrupt(mut serving: Serving) -> (Option<i32>, String, String) {
    let pid = serving.child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    let began = Instant::now();
    let status = loop {
        if let Some(status) = serving.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "the process did not exit on SIGINT"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut rest = String::new();
    let _ = std::io::Read::read_to_string(&mut serving.stdout, &mut rest);
    let mut stderr = String::new();
    if let Some(mut err) = serving.child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
    }
    (status.code(), rest, stderr)
}

fn run(home: &Path, tripwire: &Tripwire, args: &[&str]) -> Output {
    command(home, tripwire)
        .arg("dashboard")
        .args(args)
        .output()
        .expect("run actrader dashboard")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stopped_with_position() -> Fixture {
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    fixture.write_record("stopped", Some("2026-12-20T17:00:00Z"));
    fixture
}

/// Path, length, modified time and mode of everything under `dir`.
fn metadata_of(dir: &Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let mut found = Vec::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).unwrap().flatten() {
            let path = entry.path();
            let meta = std::fs::metadata(&path).unwrap();
            found.push(format!(
                "{} {} {:?} {:o}",
                path.display(),
                meta.len(),
                meta.modified().unwrap(),
                meta.permissions().mode()
            ));
            if meta.is_dir() {
                pending.push(path);
            }
        }
    }
    found.sort();
    found
}

fn session_of(body: &str) -> String {
    let marker = "name=\"actrader-session\" content=\"";
    let start = body.find(marker).expect("session meta") + marker.len();
    body[start..start + 64].to_owned()
}

#[test]
fn a_stopped_instance_is_served_read_only_and_nothing_changes() {
    let fixture = stopped_with_position();
    let tripwire = Tripwire::new();
    let hash = hash_dir(fixture.home());
    let metadata = metadata_of(fixture.home());

    let serving = serve(fixture.home(), &tripwire, &[&fixture.id]);
    assert!(serving.first_line.ends_with("/\n"));
    assert_eq!(serving.first_line.matches('\n').count(), 1);

    let page = get(serving.addr, "/");
    assert_eq!(page.status, 200);
    assert!(page.body.contains("BTC/USDT"));
    assert!(
        page.body
            .contains("final stored state, as of 2026-12-20T17:00:00Z")
    );
    assert!(
        page.body
            .contains("simulated position remains open and is no longer monitored")
    );
    assert!(
        !page.body.contains("<button"),
        "a stored view has no control"
    );
    assert!(!page.body.contains("<form"));
    let secret = session_of(&page.body);

    for path in [
        "/records/latest",
        "/assets/missing.js",
        "/api/records/x/live",
    ] {
        let _ = get(serving.addr, path);
    }
    assert_eq!(get(serving.addr, "/events").status, 404);
    assert_eq!(get(serving.addr, "/api/state").status, 404);
    let again = get(serving.addr, "/?trades_page=2");
    assert_eq!(again.status, 200);

    let (code, rest, stderr) = interrupt(serving);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(rest, "", "nothing more on stdout");
    assert!(
        !stderr.contains(&secret),
        "the session secret reached stderr"
    );

    // SC-008: not one byte, path, mode or mtime changed; no lock file appeared.
    assert_eq!(hash_dir(fixture.home()), hash);
    assert_eq!(metadata_of(fixture.home()), metadata);
    assert!(
        !fixture
            .paths
            .lock_file(&fixture.id.parse().unwrap())
            .exists()
    );
    assert_eq!(tripwire.connections(), 0, "no exchange or provider request");
}

#[test]
fn a_live_state_with_a_dead_process_is_reopened_and_says_so() {
    let fixture = Fixture::new(); // Running on disk, no process holds its lock
    let tripwire = Tripwire::new();
    let hash = hash_dir(fixture.home());
    let serving = serve(fixture.home(), &tripwire, &[&fixture.id]);
    let page = get(serving.addr, "/");
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains("Running (last recorded) — process no longer alive"),
        "{}",
        page.body
    );
    assert_eq!(interrupt(serving).0, Some(0));
    assert_eq!(
        hash_dir(fixture.home()),
        hash,
        "the crash must not be recorded"
    );
    assert_eq!(tripwire.connections(), 0);
}

#[test]
fn an_explicit_port_is_used_and_a_busy_one_is_refused() {
    let fixture = stopped_with_position();
    let tripwire = Tripwire::new();
    let free = {
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let serving = serve(
        fixture.home(),
        &tripwire,
        &[&fixture.id, "--port", &free.to_string()],
    );
    assert_eq!(serving.addr.port(), free);

    let output = run(
        fixture.home(),
        &tripwire,
        &[&fixture.id, "--port", &free.to_string()],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_of(&output).contains(&format!("cannot listen on 127.0.0.1:{free}: ")));
    assert!(output.stdout.is_empty());
}

#[test]
fn refusals_carry_the_contract_exit_codes_and_messages() {
    let fixture = stopped_with_position();
    let tripwire = Tripwire::new();
    let id = fixture.id.as_str();
    let hash = hash_dir(fixture.home());

    let output = run(fixture.home(), &tripwire, &["not-an-id"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr_of(&output).contains("\"not-an-id\" is not an Instance identifier"));

    let unknown = UuidV7Generator.next_id().to_string();
    let output = run(fixture.home(), &tripwire, &[&unknown]);
    assert_eq!(output.status.code(), Some(3));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains(&format!("no Instance \"{unknown}\"")),
        "{stderr}"
    );
    assert!(stderr.contains("nothing read") && stderr.contains("actrader list"));

    for bad in ["80", "70000", "abc"] {
        let output = run(fixture.home(), &tripwire, &[id, "--port", bad]);
        assert_eq!(output.status.code(), Some(2), "{bad}");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(&format!("port \"{bad}\" is not valid")),
            "{stderr}"
        );
        assert!(output.stdout.is_empty());
    }
    assert_eq!(hash_dir(fixture.home()), hash);
    assert_eq!(tripwire.connections(), 0);
}

#[test]
fn a_running_instance_is_refused_with_its_address() {
    for state in ["starting", "running", "halted", "stopping"] {
        let fixture = Fixture::new();
        fixture.write_record(state, None);
        let lock_path = fixture.paths.lock_file(&fixture.id.parse().unwrap());
        let owner = File::create(&lock_path).unwrap();
        owner.lock().unwrap();
        let tripwire = Tripwire::new();
        let output = run(fixture.home(), &tripwire, &[&fixture.id]);
        assert_eq!(output.status.code(), Some(1), "{state}");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(&format!(
                "Instance {} is running; its dashboard is ",
                fixture.id
            )),
            "{state}: {stderr}"
        );
        assert!(output.stdout.is_empty());
        drop(owner);
    }
}

#[test]
fn an_unreadable_record_or_trail_is_refused_naming_the_file() {
    // A trail that is not a readable file.
    let fixture = stopped_with_position();
    let trail = fixture.paths.trail_file(&fixture.id.parse().unwrap());
    std::fs::create_dir_all(&trail).unwrap();
    let tripwire = Tripwire::new();
    let output = run(fixture.home(), &tripwire, &[&fixture.id]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains(&format!("cannot read {}: ", trail.display())),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());

    // An Instance record that is not valid.
    let fixture = stopped_with_position();
    let record = fixture.paths.record_file(&fixture.id.parse().unwrap());
    std::fs::write(&record, "{ not json").unwrap();
    let output = run(fixture.home(), &tripwire, &[&fixture.id]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains(&format!("cannot read {}: ", record.display())),
        "{stderr}"
    );
    assert_eq!(tripwire.connections(), 0);
}

/// A stopped Instance whose trail holds four requests: one approved at a smaller size, one
/// rejected with a note, one that expired, and one nobody decided before the Instance stopped.
/// Returns the fixture and the four request ids in that order.
fn stopped_with_requests() -> (Fixture, [String; 4]) {
    use actrader::approval::request::Status;
    use actrader::audit::record::{
        ApprovalEvent, OperatorActionEvent, OperatorActionKind, StatusEvent,
    };
    use actrader::audit::trail::TrailWriter;
    use actrader::clock::ManualClock;
    use common::approval::{all_six_events, approval_entry, sample_request};
    use common::trail::V2Kind;
    use time::macros::datetime;

    let fixture = Fixture::new()
        .with_paper_account(&paper_file("360", true))
        .with_trail(&[V2Kind::Declined]);
    let instance = fixture.id.parse().expect("instance id");
    let ids = actrader::ids::SequenceIdGenerator::new();
    let at = |minute: u8| {
        datetime!(2026-12-20 16:00:00 UTC)
            .replace_minute(minute)
            .unwrap()
    };
    let request = |n: u128, minute: u8| {
        sample_request(
            &ids,
            instance,
            uuid::Uuid::from_u128(n),
            uuid::Uuid::from_u128(n + 100),
            at(minute),
        )
    };
    let reduced = request(1, 5);
    let rejected = request(2, 20);
    let expired = request(3, 35);
    let undecided = request(4, 50);

    let clock = std::sync::Arc::new(ManualClock::new(at(0)));
    let mut writer = TrailWriter::open(
        &fixture.paths.trail_file(&instance),
        &fixture.paths.checkpoint_file(&instance),
        clock,
    )
    .expect("the fixture trail opens");
    let mut append = |minute: u8, event: ApprovalEvent| {
        writer
            .append_approval(&approval_entry(&ids, instance, at(minute), event))
            .expect("append");
    };
    for event in all_six_events(&reduced).into_iter().skip(1) {
        // `all_six_events` starts with a threshold change; the rest are this request's events.
        if !matches!(event, ApprovalEvent::ControlAttempt(_)) {
            append(6, event);
        }
    }
    append(20, ApprovalEvent::Created(Box::new(rejected.clone())));
    append(
        21,
        ApprovalEvent::OperatorAction(OperatorActionEvent {
            request_id: rejected.request_id,
            action: OperatorActionKind::Reject,
            quantity: None,
            note: Some("too large for a Friday".to_owned()),
            session: "1f2e3d4c5b6a7988".to_owned(),
        }),
    );
    for (minute, request, status) in [
        (21, &rejected, Status::Rejected),
        (46, &expired, Status::Expired),
    ] {
        if status == Status::Expired {
            append(35, ApprovalEvent::Created(Box::new(request.clone())));
        }
        append(
            minute,
            ApprovalEvent::Status(StatusEvent {
                request_id: request.request_id,
                status,
                reason: None,
                failed_rules: vec![],
                approved_quantity: None,
            }),
        );
    }
    append(50, ApprovalEvent::Created(Box::new(undecided.clone())));
    drop(append);
    drop(writer);

    fixture.write_record("stopped", Some("2026-12-20T17:00:00Z"));
    let id = |r: &actrader::approval::request::ApprovalRequest| r.request_id.to_string();
    let ids = [id(&reduced), id(&rejected), id(&expired), id(&undecided)];
    (fixture, ids)
}

/// US6.4, FR-028, SC-009: reopened read-only, every request is listed with its outcome, there is
/// no control, and the figures are the stored ones.
#[test]
fn a_stopped_instance_shows_every_request_with_its_outcome_and_no_controls() {
    let (fixture, [reduced, rejected, expired, undecided]) = stopped_with_requests();
    let tripwire = Tripwire::new();
    let hash = hash_dir(fixture.home());

    let serving = serve(fixture.home(), &tripwire, &[&fixture.id]);
    let page = get(serving.addr, "/");
    assert_eq!(page.status, 200);
    let body = &page.body;

    let row = |id: &str| {
        let start = body
            .find(&format!("<li data-request=\"{id}\""))
            .unwrap_or_else(|| panic!("request {id} is not listed:\n{body}"));
        let end = body[start..].find("</li>").unwrap() + start;
        body[start..end].to_owned()
    };
    let reduced_row = row(&reduced);
    assert!(
        reduced_row.contains("data-status=\"approved_reduced\""),
        "{reduced_row}"
    );
    // The stored figure, to the last decimal: approved at 2.
    assert!(reduced_row.contains('2'), "{reduced_row}");
    let rejected_row = row(&rejected);
    assert!(
        rejected_row.contains("data-status=\"rejected\""),
        "{rejected_row}"
    );
    assert!(
        rejected_row.contains("too large for a Friday"),
        "{rejected_row}"
    );
    assert!(row(&expired).contains("data-status=\"expired\""));
    let undecided_row = row(&undecided);
    assert!(
        undecided_row.contains("ended without a decision"),
        "{undecided_row}"
    );

    // Nothing to press: no control, no form, nothing that posts.
    for control in ["<button", "<form", "id=\"approve\"", "id=\"reject\""] {
        assert!(!body.contains(control), "{control} on a stored page");
    }
    assert_eq!(get(serving.addr, "/api/state").status, 404);

    let (code, _, stderr) = interrupt(serving);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(hash_dir(fixture.home()), hash, "nothing changed on disk");
    assert_eq!(tripwire.connections(), 0);
}
