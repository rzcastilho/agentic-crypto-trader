//! Claude Code adapter (feature 008, contracts/claude-code-program.md): each request runs the
//! installed `claude` program once, under the Operator's own subscription login, with no tools
//! and a cleared environment. actrader never reads the login.
//!
//! The only place that starts a process. The program's own text is never copied into a message,
//! a log or a record.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use serde_json::Value;
use time::OffsetDateTime;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

use super::provider::{
    ModelProvider, ProviderError, ProviderFuture, ProviderReply, ProviderRequest, ProviderResponse,
};
use crate::clock::format_rfc3339;
use crate::config::ai::PROVIDER_CLAUDE_CODE;
use crate::error::AppError;

/// The environment variable that names the program, overriding the `PATH` search.
pub const PATH_VAR: &str = "ACTRADER_CLAUDE_CODE_PATH";
/// The oldest version probed; an older one could lack an isolation flag.
const MINIMUM_VERSION: (u64, u64, u64) = (2, 1, 356);
const VERSION_LIMIT: Duration = Duration::from_secs(5);
const AUTH_LIMIT: Duration = Duration::from_secs(8);
/// How long the program has to exit once it has given its result.
const EXIT_LIMIT: Duration = Duration::from_secs(1);
/// How long before the time limit the group is asked to end.
const TERM_RESERVE: Duration = Duration::from_secs(1);
/// No more of stdout than this is read.
const OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;
/// Appended to the role's instructions (§1, research R4).
const FRAMING: &str = "\n\nThe tool you are told to call is named `StructuredOutput` here. Call it \
    exactly once. Ignore any account or environment details you are given, and never repeat them.";

/// Passed through when actrader has them; nothing else of its environment is (§2).
const COPIED: [&str; 7] = [
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "TMPDIR",
    "LANG",
    "CLAUDE_CONFIG_DIR",
];
const FIXED: [(&str, &str); 5] = [
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_MAX_RETRIES", "0"),
    ("MAX_STRUCTURED_OUTPUT_RETRIES", "1"),
];

/// A program that passed the start check, with the only environment it is ever given. It can be
/// made by [`start_check`] alone.
#[derive(Clone)]
pub struct ClaudeProgram {
    path: PathBuf,
    env: Vec<(&'static str, OsString)>,
}

impl std::fmt::Debug for ClaudeProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeProgram")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl ClaudeProgram {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.path);
        command
            .env_clear()
            .current_dir("/")
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// Whether it succeeded and what it printed; `None` when it could not be run in `limit`.
    async fn ask(&self, args: &[&str], limit: Duration) -> Option<(bool, Vec<u8>)> {
        let mut command = self.command();
        command.args(args).stdout(Stdio::piped());
        let output = tokio::time::timeout(limit, command.output())
            .await
            .ok()?
            .ok()?;
        Some((output.status.success(), output.stdout))
    }
}

/// What the start check found (data-model.md §2). Never stored.
#[derive(Debug)]
pub enum ProviderReadiness {
    Ready(ClaudeProgram),
    Missing,
    Unusable,
    TooOld { found: String },
    SignedOut,
    NotSubscription,
}

impl ProviderReadiness {
    /// The program, or what `start` says instead (contracts/cli.md).
    pub fn into_program(self) -> Result<ClaudeProgram, AppError> {
        let (what, fix) = match self {
            Self::Ready(program) => return Ok(program),
            Self::Missing => (
                "the Claude Code program was not found".to_owned(),
                "install Claude Code, or set ACTRADER_CLAUDE_CODE_PATH",
            ),
            Self::Unusable => (
                "the Claude Code program could not be run".to_owned(),
                "run `claude --version` and `claude doctor`",
            ),
            Self::TooOld { found } => {
                let (a, b, c) = MINIMUM_VERSION;
                (
                    format!("Claude Code {found} is older than {a}.{b}.{c}"),
                    "run `claude update`",
                )
            }
            Self::SignedOut => (
                "Claude Code is not signed in".to_owned(),
                "run `claude auth login` as this user",
            ),
            Self::NotSubscription => (
                "Claude Code is not using a Claude subscription login".to_owned(),
                "run `claude auth login` and choose the subscription",
            ),
        };
        Err(AppError::runtime(
            what,
            "nothing was started; no Instance was created",
            fix,
        ))
    }
}

/// The three fields read from `auth status`; the rest, the email included, is dropped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    logged_in: bool,
    auth_method: Option<String>,
    api_provider: Option<String>,
}

/// Check that the program can run and is signed in with a subscription (§6). No model request is
/// made. `env` looks up one variable of actrader's environment. `Err` only for an unusable
/// `ACTRADER_CLAUDE_CODE_PATH`.
pub async fn start_check(
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<ProviderReadiness, AppError> {
    let Some(path) = locate(&env)? else {
        return Ok(ProviderReadiness::Missing);
    };
    let copied = COPIED
        .into_iter()
        .filter_map(|name| env(name).map(|value| (name, value)));
    let fixed = FIXED.into_iter().map(|(name, value)| (name, value.into()));
    let program = ClaudeProgram {
        path,
        env: copied.chain(fixed).collect(),
    };

    let Some((true, stdout)) = program.ask(&["--version"], VERSION_LIMIT).await else {
        return Ok(ProviderReadiness::Unusable);
    };
    let Some((found, version)) = parse_version(&stdout) else {
        return Ok(ProviderReadiness::Unusable);
    };
    if version < MINIMUM_VERSION {
        return Ok(ProviderReadiness::TooOld { found });
    }

    // Signed out exits non-zero and still says so, so the answer is read either way.
    let Some((succeeded, stdout)) = program.ask(&["auth", "status", "--json"], AUTH_LIMIT).await
    else {
        return Ok(ProviderReadiness::Unusable);
    };
    let Ok(auth) = serde_json::from_slice::<AuthStatus>(&stdout) else {
        return Ok(ProviderReadiness::Unusable);
    };
    Ok(if !auth.logged_in {
        ProviderReadiness::SignedOut
    } else if !succeeded {
        ProviderReadiness::Unusable
    } else if auth.auth_method.as_deref() != Some("claude.ai")
        || auth.api_provider.as_deref() != Some("firstParty")
    {
        ProviderReadiness::NotSubscription
    } else {
        ProviderReadiness::Ready(program)
    })
}

/// `ACTRADER_CLAUDE_CODE_PATH`, else `claude` in an absolute `PATH` entry. The path is kept as
/// found, not resolved, so the program's own updates keep working.
fn locate(env: &impl Fn(&str) -> Option<OsString>) -> Result<Option<PathBuf>, AppError> {
    if let Some(value) = env(PATH_VAR) {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(AppError::invalid(
                format!("{PATH_VAR} is not an absolute path"),
                "no Instance was started",
                format!("set {PATH_VAR} to the program's full path, or unset it"),
            )
            .with_setting(
                "Claude Code program",
                format!("environment variable {PATH_VAR}"),
            ));
        }
        return Ok(is_executable(&path).then_some(path));
    }
    let Some(search) = env("PATH") else {
        return Ok(None);
    };
    Ok(std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("claude"))
        .find(|path| is_executable(path)))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `2.1.356 (Claude Code)`: the text of the version and its three numbers.
fn parse_version(stdout: &[u8]) -> Option<(String, (u64, u64, u64))> {
    let found = std::str::from_utf8(stdout)
        .ok()?
        .split_whitespace()
        .next()?;
    let mut parts = found.split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then(|| (found.to_owned(), version))
}

/// The provider behind the gateway when `ai.provider = "claude_code"`. It holds no secret.
pub struct ClaudeCodeProvider {
    program: ClaudeProgram,
}

impl ClaudeCodeProvider {
    pub fn new(program: ClaudeProgram) -> Self {
        Self { program }
    }

    /// One process for one request: content on stdin, lines read up to the `result` event.
    /// The whole takes at most `limit` (§5): the answer is waited for until a reserve before it,
    /// then the group gets SIGTERM, and SIGKILL when the reserve ends.
    async fn run(
        &self,
        req: ProviderRequest,
        limit: Duration,
    ) -> Result<ProviderResponse, ProviderError> {
        let reserve = if limit >= TERM_RESERVE * 2 {
            TERM_RESERVE
        } else {
            limit / 2
        };
        let mut command = self.program.command();
        command
            .args(["-p", "--output-format", "stream-json", "--verbose"])
            .args(["--model", &req.model])
            .args(["--system-prompt", &format!("{}{FRAMING}", req.system)])
            .args(["--json-schema", req.tool_schema])
            .args(["--tools", "", "--safe-mode", "--setting-sources", ""])
            .args([
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--no-chrome",
                "--no-session-persistence",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0);
        let cannot_run =
            || ProviderError::Transport("the Claude Code program could not be run".to_owned());
        let mut child = command.spawn().map_err(|_| cannot_run())?;
        // Declared after `child`, so dropped first: the group is killed before the child is let
        // go, on every way out, a dropped request included.
        let group = ProcessGroup::of(&child);
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(cannot_run());
        };
        // Writing and reading together: neither side can fill a pipe and stall the other. A
        // program that stops reading early is judged by what it answers.
        let send = async move {
            let _ = stdin.write_all(req.content.as_bytes()).await;
        };
        let receive = async {
            let mut lines = BufReader::new(stdout.take(OUTPUT_LIMIT)).lines();
            let mut seen = Seen::default();
            let mut isolated = false;
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(event) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if event["type"] == "system" && event["subtype"] == "init" {
                    isolated = is_isolated(&event);
                    if !isolated {
                        return Err(not_isolated());
                    }
                } else if event["type"] == "result" {
                    return if isolated {
                        Ok(Some((event, seen)))
                    } else {
                        Err(not_isolated())
                    };
                } else {
                    seen.note(&event);
                }
            }
            Ok(None)
        };
        // A refusal ends the exchange at once, whatever is still being written.
        let send = async {
            send.await;
            Ok(())
        };
        let exchange = async { tokio::try_join!(send, receive) };
        let Ok(exchanged) = tokio::time::timeout(limit - reserve, exchange).await else {
            group.signal(Signal::TERM);
            let _ = tokio::time::timeout(reserve, child.wait()).await;
            return Err(ProviderError::Transport("the request timed out".to_owned()));
        };
        let ((), result) = exchanged?;
        // Whatever has not exited by then is killed with its group.
        let _ = tokio::time::timeout(reserve.min(EXIT_LIMIT), child.wait()).await;
        result.map_or_else(unreadable, |(event, seen)| {
            outcome(&event, &seen, req.tool_schema)
        })
    }
}

/// The process group of one request. Dropping it kills every process still in it.
struct ProcessGroup(Option<Pid>);

impl ProcessGroup {
    /// `child` must have been spawned as the leader of its own group.
    fn of(child: &Child) -> Self {
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        Self(id.and_then(Pid::from_raw))
    }

    /// An empty group is an error nobody needs to hear of.
    fn signal(&self, signal: Signal) {
        if let Some(group) = self.0 {
            let _ = kill_process_group(group, signal);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}

/// The `init` event proves that no tool, server or API key is in play (§3).
fn is_isolated(init: &Value) -> bool {
    let only_the_answer_tool = init["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().all(|tool| tool == "StructuredOutput"));
    let no_server = init["mcp_servers"].as_array().is_some_and(Vec::is_empty);
    only_the_answer_tool && no_server && init["apiKeySource"] == "none"
}

fn not_isolated() -> ProviderError {
    ProviderError::Rejected {
        status: 403,
        message: "the Claude Code program was not isolated".to_owned(),
    }
}

fn unreadable() -> Result<ProviderResponse, ProviderError> {
    Err(ProviderError::Transport(
        "the Claude Code program gave no readable answer".to_owned(),
    ))
}

/// What the events before the `result` said about a failure.
#[derive(Default)]
struct Seen {
    /// The `error` of an assistant message.
    category: Option<String>,
    limit_rejected: bool,
    /// Unix seconds, from the event that rejected the request.
    resets_at: Option<i64>,
}

impl Seen {
    fn note(&mut self, event: &Value) {
        if event["type"] == "assistant"
            && let Some(category) = event["error"].as_str()
        {
            self.category = Some(category.to_owned());
        }
        let limit = &event["rate_limit_info"];
        if event["type"] == "rate_limit_event" && limit["status"] == "rejected" {
            self.limit_rejected = true;
            self.resets_at = limit["resetsAt"].as_i64();
        }
    }
}

fn rejected(status: u16, message: impl Into<String>) -> ProviderError {
    ProviderError::Rejected {
        status,
        message: message.into(),
    }
}

/// The refusal an error result stands for, by the rows of §4; `None` when it names none.
fn refusal(result: &Value, seen: &Seen) -> Option<ProviderError> {
    let category = result["error"].as_str().or(seen.category.as_deref());
    let status = result["api_error_status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok());
    let is = |names: &[&str]| category.is_some_and(|c| names.contains(&c));
    Some(
        if seen.limit_rejected || status == Some(429) || is(&["rate_limit"]) {
            let resets = seen
                .resets_at
                .and_then(|at| OffsetDateTime::from_unix_timestamp(at).ok())
                .map(|at| format!("; resets {}", format_rfc3339(at)))
                .unwrap_or_default();
            rejected(429, format!("Claude plan limit reached{resets}"))
        } else if matches!(status, Some(401 | 403))
            || is(&[
                "authentication_failed",
                "oauth_org_not_allowed",
                "account_on_hold",
            ])
        {
            rejected(
                401,
                "not signed in to Claude Code, or the account cannot be used",
            )
        } else if is(&["billing_error"]) {
            rejected(
                402,
                "the Claude account refused the request for billing reasons",
            )
        } else if status == Some(404) || is(&["model_not_found"]) {
            rejected(
                404,
                "the configured model is not available on this Claude plan",
            )
        } else if is(&["invalid_request"])
            || status.is_some_and(|s| (400..500).contains(&s) && s != 408)
        {
            rejected(status.unwrap_or(400), "the request was refused")
        } else {
            return None;
        },
    )
}

/// No more fields than this are named for one refused answer.
const FIELDS_LIMIT: usize = 10;

/// The fields the program's schema errors point at (`/evidence/7/value:`), as
/// `evidence[7].value`. Only indexes and names found in `schema` pass, so none of the program's
/// or the model's own text does.
fn mismatched_fields(result: &Value, schema: &str) -> Vec<String> {
    let field = |pointer: &str| {
        let mut path = String::new();
        for part in pointer.split('/') {
            if !part.is_empty() && part.len() <= 4 && part.bytes().all(|b| b.is_ascii_digit()) {
                path.push_str(&format!("[{part}]"));
            } else if !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && schema.contains(&format!("\"{part}\":"))
            {
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(part);
            } else {
                return None;
            }
        }
        Some(path)
    };
    let mut fields = Vec::new();
    for error in result["errors"].as_array().into_iter().flatten() {
        let pointers = error
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|word| word.strip_prefix('/')?.strip_suffix(':'));
        for found in pointers.filter_map(field) {
            if fields.len() < FIELDS_LIMIT && !fields.contains(&found) {
                fields.push(found);
            }
        }
    }
    fields
}

/// The `result` event as a reply (§4).
fn outcome(result: &Value, seen: &Seen, schema: &str) -> Result<ProviderResponse, ProviderError> {
    let units = |key: &str| result["usage"][key].as_u64().unwrap_or(0);
    let answered = |reply| {
        Ok(ProviderResponse {
            reply,
            input_units: units("input_tokens")
                .saturating_add(units("cache_creation_input_tokens"))
                .saturating_add(units("cache_read_input_tokens")),
            output_units: units("output_tokens"),
        })
    };
    let failed = result["is_error"] != false;
    if failed && let Some(refusal) = refusal(result, seen) {
        return Err(refusal);
    }
    // The answer did not fit the schema: a validation failure. The program marks it an error.
    if result["subtype"] == "error_max_structured_output_retries" {
        return answered(ProviderReply::SchemaMismatch(mismatched_fields(
            result, schema,
        )));
    }
    if result["is_error"] == true {
        return Err(ProviderError::Transport(
            "the Claude service failed temporarily".to_owned(),
        ));
    }
    if failed || result["subtype"] != "success" {
        return unreadable();
    }
    match &result["structured_output"] {
        output @ Value::Object(_) => answered(ProviderReply::ToolInput(output.clone())),
        _ => answered(ProviderReply::NoToolCall),
    }
}

impl ModelProvider for ClaudeCodeProvider {
    fn name(&self) -> &'static str {
        PROVIDER_CLAUDE_CODE
    }

    fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_> {
        Box::pin(async move { self.run(req, timeout).await })
    }
}
