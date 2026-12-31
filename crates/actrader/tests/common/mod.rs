//! Shared helpers for process-level tests: temporary `ACTRADER_HOME`, spawning `actrader start`,
//! reading its startup summary, and a tiny raw-socket HTTP client (research R17). Loopback only.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tempfile::TempDir;

pub mod account;
pub mod approval;
pub mod control;
pub mod dashboard;
pub mod execution;
pub mod fake_announcements;
pub mod fake_anthropic;
pub mod fake_binance;
pub mod fake_claude;
pub mod gated;
pub mod policy;
pub mod recovery;
pub mod settings;
pub mod spend;
pub mod trail;

/// The dummy credential spawned Instances run with (research B19).
pub const DUMMY_AI_KEY: &str = "sk-ant-test-dummy-credential";

/// The default account configuration of a test home: both tiers priced.
pub const DEFAULT_PRICES: &str = "[ai.price.standard]\ninput_per_mtok = \"1\"\noutput_per_mtok = \"4\"\n\
     [ai.price.advanced]\ninput_per_mtok = \"5\"\noutput_per_mtok = \"25\"\n";

pub const BIN: &str = env!("CARGO_BIN_EXE_actrader");

/// A temporary `ACTRADER_HOME`.
pub struct Home {
    dir: TempDir,
    /// Where the spawned binary finds the exchange's public REST endpoints.
    rest_url: String,
    stream_url: String,
    /// Where the spawned binary finds the model provider (the loopback stub by default).
    ai_url: String,
    /// The credential in the spawned binary's environment; `None` leaves it unset.
    ai_key: Option<String>,
    /// Extra variables set in the spawned binary's environment.
    extra_env: Vec<(String, String)>,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp home");
        // Every tier is priced, as an Anthropic start requires (feature 012, FR-004); a test that
        // needs another configuration writes its own file over this one.
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        std::fs::write(config_dir.join("config.toml"), DEFAULT_PRICES).expect("default prices");
        Self {
            dir,
            rest_url: fake_binance::shared().url.clone(),
            stream_url: "ws://127.0.0.1:1".to_owned(),
            ai_url: fake_anthropic::shared().url.clone(),
            ai_key: Some(DUMMY_AI_KEY.to_owned()),
            extra_env: Vec::new(),
        }
    }

    /// Set one more environment variable for every spawned binary (e.g. `ACTRADER_SLIPPAGE`).
    pub fn with_env(mut self, name: &str, value: &str) -> Self {
        self.extra_env.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Point the spawned binary at another model provider address (a scripted stub).
    pub fn with_ai_url(mut self, url: impl Into<String>) -> Self {
        self.ai_url = url.into();
        self
    }

    /// Set (or, with `None`, leave unset) `ACTRADER_AI_API_KEY` for the spawned binary.
    pub fn with_ai_key(mut self, key: Option<&str>) -> Self {
        self.ai_key = key.map(str::to_owned);
        self
    }

    /// Point the spawned binary at another exchange address (a scripted stub or a dead port).
    pub fn with_rest_url(mut self, url: impl Into<String>) -> Self {
        self.rest_url = url.into();
        self
    }

    /// Point the spawned binary's live feed at another address (a scripted stub).
    pub fn with_stream_url(mut self, url: impl Into<String>) -> Self {
        self.stream_url = url.into();
        self
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env("ACTRADER_HOME", self.path())
            .env("ACTRADER_BINANCE_REST_URL", &self.rest_url)
            .env("ACTRADER_BINANCE_STREAM_URL", &self.stream_url)
            .env("ACTRADER_ANTHROPIC_URL", &self.ai_url)
            .env_remove("ACTRADER_LOG");
        match &self.ai_key {
            Some(key) => cmd.env("ACTRADER_AI_API_KEY", key),
            None => cmd.env_remove("ACTRADER_AI_API_KEY"),
        };
        cmd.env_remove("ACTRADER_SLIPPAGE")
            .env_remove("ACTRADER_EVENT_MOVE")
            .env_remove("ACTRADER_NOTIFICATION_DESTINATION");
        for (name, value) in &self.extra_env {
            cmd.env(name, value);
        }
        cmd
    }

    /// Spawn `actrader start <args...>` and wait for the startup summary.
    pub fn start(&self, args: &[&str]) -> Started {
        Started::wait(self.spawn(args))
    }

    /// Spawn without waiting, so several starts can race.
    pub fn spawn(&self, args: &[&str]) -> Spawned {
        let began = Instant::now();
        let mut cmd = self.command();
        cmd.arg("start")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Spawned {
            child: Guard(Some(cmd.spawn().expect("spawn actrader"))),
            began,
        }
    }
}

/// Kills the child when dropped so a failing test leaves nothing running.
pub struct Guard(Option<Child>);

impl Guard {
    pub fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("child present")
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.kill();
    }
}

pub struct Spawned {
    child: Guard,
    began: Instant,
}

/// A started Instance whose summary has been read.
pub struct Started {
    pub guard: Guard,
    pub summary: String,
    pub id: String,
    pub address: SocketAddr,
    pub url: String,
    /// Time from spawn until the summary was read.
    pub startup: Duration,
}

impl Started {
    pub fn wait(mut spawned: Spawned) -> Self {
        let stdout = spawned.child.child().stdout.take().expect("stdout piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            while let Some(Ok(line)) = lines.next() {
                let done = line.starts_with("Warm-up:");
                let _ = tx.send(line);
                if done {
                    break;
                }
            }
        });
        let mut summary = String::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    summary.push_str(&line);
                    summary.push('\n');
                    if line.starts_with("Warm-up:") {
                        break;
                    }
                }
                Err(_) => {
                    let mut stderr = String::new();
                    if let Some(mut e) = spawned.child.child().stderr.take() {
                        spawned.child.kill();
                        let _ = e.read_to_string(&mut stderr);
                    }
                    panic!("no startup summary; got {summary:?}; stderr {stderr:?}");
                }
            }
        }
        let startup = spawned.began.elapsed();
        // A resumed Instance prints its recovery summary first (feature 014).
        let first = summary
            .lines()
            .find(|l| l.starts_with("Instance "))
            .expect("summary line");
        let id = first
            .strip_prefix("Instance ")
            .and_then(|r| r.split(' ').next())
            .expect("id in first line")
            .to_owned();
        let url = summary
            .lines()
            .find_map(|l| l.strip_prefix("Dashboard: "))
            .expect("dashboard line")
            .trim()
            .to_owned();
        let address: SocketAddr = url
            .strip_prefix("http://")
            .and_then(|r| r.strip_suffix('/'))
            .expect("http url")
            .parse()
            .expect("socket address");
        Self {
            guard: spawned.child,
            summary,
            id,
            address,
            url,
            startup,
        }
    }

    pub fn get(&self, path: &str) -> Response {
        request(self.address, "GET", path)
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<String> {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        self.head.lines().skip(1).find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with(&prefix)
                .then(|| l[prefix.len()..].trim().to_owned())
        })
    }

    /// The text inside the element carrying `data-field="<name>"` in the Instance table (the
    /// part of the page after the market header).
    pub fn field(&self, name: &str) -> String {
        let from = self
            .body
            .find("</header>")
            .map_or(0, |at| at + "</header>".len());
        self.text_of(&self.body[from..], name)
    }

    /// The same for the `<header class="market">`.
    pub fn header_field(&self, name: &str) -> String {
        let to = self.body.find("</header>").expect("market header");
        self.text_of(&self.body[..to], name)
    }

    fn text_of(&self, part: &str, name: &str) -> String {
        let marker = format!("data-field=\"{name}\">");
        let start = part
            .find(&marker)
            .unwrap_or_else(|| panic!("no data-field {name} in {}", self.body))
            + marker.len();
        let end = part[start..].find("</td>").expect("closing tag") + start;
        part[start..end].to_owned()
    }
}

pub fn request(addr: SocketAddr, method: &str, path: &str) -> Response {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .expect("write request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status code");
    Response {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

/// A port nothing is listening on right now (a small race is acceptable in tests).
pub fn free_port() -> u16 {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    l.local_addr().expect("addr").port()
}

pub fn can_connect(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

/// A small JSON Schema checker for the subset the 003 contracts use (`type`, `const`, `enum`,
/// `required`, `properties`, `additionalProperties: false`, `items`, `minimum`, `minLength`,
/// `oneOf`, `allOf`, `if`/`then`, local `$ref` into `$defs`, and the three `pattern`s they carry).
/// Returns the first violation with its JSON path. No new dependency (research A20).
pub mod schema {
    use serde_json::Value;

    pub const TRAIL_ENTRY: &str =
        include_str!("../../../../specs/003-audit-trail/contracts/trail-entry.schema.json");
    pub const CHECKPOINT: &str =
        include_str!("../../../../specs/003-audit-trail/contracts/checkpoint.schema.json");
    pub const VERIFY_REPORT: &str =
        include_str!("../../../../specs/003-audit-trail/contracts/verify-report.schema.json");

    /// Validate `value` against the schema document `schema_text`.
    pub fn check(schema_text: &str, value: &Value) -> Result<(), String> {
        let root: Value = serde_json::from_str(schema_text).expect("the schema is JSON");
        validate(&root, &root, value, "$")
    }

    fn resolve<'a>(root: &'a Value, reference: &str) -> &'a Value {
        let mut at = root;
        for part in reference.trim_start_matches("#/").split('/') {
            at = &at[part];
        }
        at
    }

    fn type_ok(name: &str, value: &Value) -> bool {
        match name {
            "null" => value.is_null(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            other => panic!("schema type {other} is not supported by the test checker"),
        }
    }

    fn pattern_ok(pattern: &str, text: &str) -> bool {
        match pattern {
            "Z$" => text.ends_with('Z'),
            "^[0-9a-f]{64}$" => {
                text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }
            "^-?[0-9]+(\\.[0-9]+)?$" => {
                let t = text.strip_prefix('-').unwrap_or(text);
                let (int, frac) = t.split_once('.').map_or((t, None), |(i, f)| (i, Some(f)));
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                digits(int) && frac.is_none_or(digits)
            }
            other => panic!("schema pattern {other} is not supported by the test checker"),
        }
    }

    fn validate(root: &Value, schema: &Value, value: &Value, path: &str) -> Result<(), String> {
        if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
            return validate(root, resolve(root, reference), value, path);
        }
        if let Some(kind) = schema.get("type") {
            let names: Vec<&str> = match kind {
                Value::String(s) => vec![s.as_str()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => vec![],
            };
            if !names.iter().any(|n| type_ok(n, value)) {
                return Err(format!("{path}: expected type {kind}, found {value}"));
            }
        }
        if let Some(expected) = schema.get("const")
            && expected != value
        {
            return Err(format!("{path}: expected {expected}, found {value}"));
        }
        if let Some(Value::Array(allowed)) = schema.get("enum")
            && !allowed.contains(value)
        {
            return Err(format!("{path}: {value} is not one of {allowed:?}"));
        }
        if let (Some(min), Some(n)) = (
            schema.get("minimum").and_then(Value::as_i64),
            value.as_i64(),
        ) && n < min
        {
            return Err(format!("{path}: {n} is below {min}"));
        }
        if let Some(text) = value.as_str() {
            if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
                && !pattern_ok(pattern, text)
            {
                return Err(format!("{path}: {text:?} does not match {pattern}"));
            }
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && (text.chars().count() as u64) < min
            {
                return Err(format!("{path}: shorter than {min}"));
            }
        }
        if let Some(object) = value.as_object() {
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(Value::Array(required)) = schema.get("required") {
                for key in required.iter().filter_map(Value::as_str) {
                    if !object.contains_key(key) {
                        return Err(format!("{path}: missing required `{key}`"));
                    }
                }
            }
            for (key, member) in object {
                match properties.and_then(|p| p.get(key)) {
                    Some(sub) => validate(root, sub, member, &format!("{path}.{key}"))?,
                    None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                        return Err(format!("{path}: unexpected `{key}`"));
                    }
                    None => {}
                }
            }
        }
        if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
            for (i, item) in array.iter().enumerate() {
                validate(root, items, item, &format!("{path}[{i}]"))?;
            }
        }
        if let Some(Value::Array(options)) = schema.get("oneOf") {
            let matching = options
                .iter()
                .filter(|o| validate(root, o, value, path).is_ok())
                .count();
            if matching != 1 {
                return Err(format!("{path}: matches {matching} of the oneOf options"));
            }
        }
        if let Some(Value::Array(all)) = schema.get("allOf") {
            for sub in all {
                if let Some(condition) = sub.get("if")
                    && validate(root, condition, value, path).is_ok()
                    && let Some(then) = sub.get("then")
                {
                    validate(root, then, value, path)?;
                }
            }
        }
        Ok(())
    }
}
