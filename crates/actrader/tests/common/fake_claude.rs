//! A `/bin/sh` stand-in for the Claude Code program (feature 008, research R12). It answers
//! `--version` and `auth status --json` from configurable values; for `-p` it records argv,
//! environment, working directory and stdin, then replays the scenario scripted for the role.
//! Hermetic: no network, never the real `claude`.
#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;

use actrader::agents::roles::AgentRole;

/// What one `-p` run does.
pub enum Scenario {
    /// A usable structured answer with fixed units (see [`UNITS`]).
    Success(Value),
    /// `subtype = success` without `structured_output`.
    NoStructured,
    /// `structured_output` that is not an object.
    NotAnObject,
    /// `error_max_structured_output_retries`.
    MaxRetries,
    /// `subtype = success, is_error = true`.
    Error {
        status: u16,
        category: &'static str,
        text: &'static str,
    },
    Hang,
    HangWithGrandchild,
    Crash,
    Garbage,
    /// Exactly these events on stdout, then exit 0.
    Events(Vec<Value>),
    /// Any shell text; `$run` is the run's record directory.
    Shell(&'static str),
}

/// `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`.
pub const UNITS: (u64, u64, u64, u64) = (2, 500, 9_000, 120);
/// Input units as recorded: the three input counts together.
pub const INPUT_UNITS: u64 = UNITS.0 + UNITS.1 + UNITS.2;

pub const SIGNED_IN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"operator-marker@example.invalid"}"#;

/// The `init` event of an isolated run.
pub fn init_event() -> Value {
    json!({"type":"system","subtype":"init","tools":["StructuredOutput"],
           "mcp_servers":[],"apiKeySource":"none"})
}

/// The `result` event of a successful structured answer.
pub fn result_event(output: Value) -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"structured_output":output,
           "usage":{"input_tokens":1,"output_tokens":1}})
}

/// One recorded `-p` run.
#[derive(Debug)]
pub struct Run {
    pub role: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: String,
    pub stdin: String,
}

impl Run {
    /// The value following `flag`.
    pub fn arg(&self, flag: &str) -> &str {
        let at = self
            .args
            .iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("no {flag} in {:?}", self.args));
        &self.args[at + 1]
    }
}

pub struct FakeClaude {
    dir: TempDir,
}

const PROGRAM: &str = r#"#!/bin/sh
dir=$(dirname "$0")
if [ "$1" = "--version" ]; then
    . "$dir/version.sh"
    exit $?
fi
if [ "$1" = "auth" ]; then
    . "$dir/auth.sh"
    exit $?
fi
role=strategist
previous=
for a in "$@"; do
    if [ "$previous" = "--json-schema" ]; then
        case "$a" in
            *volatility_regime*) role=market_analyst ;;
            *source_reliability*) role=news_analyst ;;
            *'"verdict"'*) role=risk_manager ;;
        esac
    fi
    previous=$a
done
n=1
while [ -d "$dir/runs/$role.$n" ]; do n=$((n + 1)); done
run="$dir/runs/$role.$n"
mkdir "$run"
env > "$run/env"
pwd > "$run/cwd"
i=0
for a in "$@"; do
    printf '%s' "$a" > "$run/arg.$i"
    i=$((i + 1))
done
cat > "$run/stdin"
scenario="$dir/queue/$role.$n.sh"
[ -f "$scenario" ] || scenario="$dir/queue/default.sh"
. "$scenario"
"#;

impl FakeClaude {
    /// Signed in with a subscription, at the minimum version.
    pub fn new() -> Self {
        let fake = Self {
            dir: tempfile::tempdir().expect("fake claude dir"),
        };
        std::fs::create_dir(fake.dir.path().join("runs")).unwrap();
        std::fs::create_dir(fake.dir.path().join("queue")).unwrap();
        fake.version("2.1.356 (Claude Code)");
        fake.auth(SIGNED_IN, 0);
        fake.write("queue/default.sh", "echo 'not scripted'\nexit 1\n");
        std::os::unix::fs::symlink(shared_program(), fake.path()).expect("link the stand-in");
        fake
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn path(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).expect("write the stand-in");
    }

    pub fn version(&self, text: &str) {
        self.write("version.sh", &format!("echo '{text}'\n"));
    }

    pub fn version_hangs(&self) {
        self.write("version.sh", "exec sleep 30\n");
    }

    pub fn version_fails(&self) {
        self.write("version.sh", "echo boom >&2\nexit 1\n");
    }

    pub fn auth(&self, json: &str, exit: i32) {
        self.write("auth.sh", &format!("echo '{json}'\nexit {exit}\n"));
    }

    pub fn auth_hangs(&self) {
        self.write("auth.sh", "exec sleep 30\n");
    }

    /// Script the `n`-th (from 1) `-p` run of `role`.
    pub fn script(&self, role: AgentRole, n: u32, scenario: Scenario) -> &Self {
        self.put(format!("queue/{role}.{n}"), scenario)
    }

    /// What every run without a script of its own does.
    pub fn otherwise(&self, scenario: Scenario) -> &Self {
        self.put("queue/default".to_owned(), scenario)
    }

    /// The process ids the runs noted as `$run/grandchild` or `$run/pid`.
    pub fn pids(&self) -> Vec<i32> {
        let mut pids = Vec::new();
        for run in std::fs::read_dir(self.dir.path().join("runs")).unwrap() {
            let run = run.unwrap().path();
            for name in ["grandchild", "pid"] {
                if let Ok(text) = std::fs::read_to_string(run.join(name)) {
                    pids.extend(text.trim().parse::<i32>().ok());
                }
            }
        }
        pids
    }

    fn put(&self, name: String, scenario: Scenario) -> &Self {
        let init = init_event();
        let limit = json!({"type":"rate_limit_event",
            "rate_limit_info":{"status":"allowed","resetsAt":1_800_000_000}});
        let (input, created, read, output) = UNITS;
        let usage = json!({"input_tokens":input,"cache_creation_input_tokens":created,
            "cache_read_input_tokens":read,"output_tokens":output});
        let result = |subtype: &str, is_error: bool| json!({"type":"result","subtype":subtype,"is_error":is_error,"usage":usage});
        let answered = |value: Value| {
            let mut r = result("success", false);
            r["structured_output"] = value;
            r
        };
        let (last, then): (Option<Value>, &str) = match scenario {
            Scenario::Events(events) => {
                let lines: String = events.iter().map(|e| format!("{e}\n")).collect();
                self.write(&format!("{name}.out"), &lines);
                self.write(&format!("{name}.sh"), &format!("cat \"$dir/{name}.out\"\n"));
                return self;
            }
            Scenario::Shell(text) => {
                self.write(&format!("{name}.sh"), text);
                return self;
            }
            Scenario::Success(value) => (Some(answered(value)), ""),
            Scenario::NoStructured => (Some(result("success", false)), ""),
            Scenario::NotAnObject => (Some(answered(json!("text"))), ""),
            Scenario::MaxRetries => (
                Some(result("error_max_structured_output_retries", true)),
                "exit 1\n",
            ),
            Scenario::Error {
                status,
                category,
                text,
            } => {
                let mut r = result("success", true);
                r["api_error_status"] = status.into();
                r["error"] = category.into();
                r["result"] = text.into();
                (Some(r), "exit 1\n")
            }
            Scenario::Hang => (None, "exec sleep 300\n"),
            Scenario::HangWithGrandchild => (
                None,
                "echo $$ > \"$run/pid\"\nsleep 300 &\necho $! > \"$run/grandchild\"\nwait\n",
            ),
            Scenario::Crash => (None, "exit 139\n"),
            Scenario::Garbage => {
                self.write(&format!("{name}.sh"), "echo '<html>not json</html>'\n");
                return self;
            }
        };
        let mut lines = format!("{init}\n{limit}\n");
        if let Some(last) = last {
            lines.push_str(&format!("{last}\n"));
        }
        self.write(&format!("{name}.out"), &lines);
        self.write(
            &format!("{name}.sh"),
            &format!("cat \"$dir/{name}.out\"\n{then}"),
        );
        self
    }

    /// The environment of the actrader process as the start check reads it.
    pub fn env(&self) -> HashMap<String, OsString> {
        HashMap::from([
            (
                "ACTRADER_CLAUDE_CODE_PATH".to_owned(),
                self.path().into_os_string(),
            ),
            ("HOME".to_owned(), self.dir.path().as_os_str().to_owned()),
            ("PATH".to_owned(), "/usr/bin:/bin".into()),
            ("USER".to_owned(), "operator".into()),
        ])
    }

    /// The `-p` runs so far, ordered by role then by run number.
    pub fn runs(&self) -> Vec<Run> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(self.dir.path().join("runs"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        dirs.sort();
        dirs.iter().map(|d| read_run(d)).collect()
    }
}

/// The one stand-in script every test links to. macOS checks each newly written executable the
/// first time it runs, one at a time: a fresh script per test would queue past the start check's
/// limits when the suite runs in parallel.
fn shared_program() -> PathBuf {
    let mut hasher = DefaultHasher::new();
    PROGRAM.hash(&mut hasher);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let program = dir.join(format!("fake-claude-{:x}.sh", hasher.finish()));
    if !program.exists() {
        // Written aside, then linked into place: another test process may be doing the same.
        let mut draft = tempfile::NamedTempFile::new_in(dir).expect("draft the stand-in");
        draft.write_all(PROGRAM.as_bytes()).unwrap();
        draft
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let _ = draft.persist_noclobber(&program);
    }
    program
}

fn read_run(dir: &Path) -> Run {
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let mut args = Vec::new();
    while dir.join(format!("arg.{}", args.len())).exists() {
        args.push(read(&format!("arg.{}", args.len())));
    }
    Run {
        role: name.rsplit_once('.').unwrap().0.to_owned(),
        args,
        env: read("env")
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        cwd: read("cwd").trim().to_owned(),
        stdin: read("stdin"),
    }
}

/// Whether every one of `pids` is gone, and reaped, within a second. Waits without blocking the
/// runtime, which is what reaps them.
pub async fn all_gone(pids: &[i32]) -> bool {
    let alive = |pid: &i32| {
        rustix::process::Pid::from_raw(*pid)
            .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while pids.iter().any(alive) {
        if std::time::Instant::now() > until {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    true
}
