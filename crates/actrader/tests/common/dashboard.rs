//! Test support for the Instance dashboard (feature 007): a raw-socket HTTP/1.1 client with
//! caller-chosen headers, a server-sent-events line reader with a timeout, a data-directory
//! hasher, and a fixture builder that lays an Instance's files out in a temporary `Paths`.
//! Hermetic: loopback only, no browser, no system clock.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use actrader::audit::market_store::CandleLine;
use actrader::audit::paper_account_file::{self, PaperAccountFile};
use actrader::audit::risk_state_file;
use actrader::paths::{self, Paths};
use actrader::policy::risk_state::InstanceRiskState;
use actrader::store::Record;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::Response;
use super::trail::{BuiltTrail, TrailBuilder, V2Kind};

/// One GET with only the `Host` header the address implies.
pub fn get(addr: SocketAddr, path: &str) -> Response {
    request(addr, "GET", path, &[])
}

/// One request with `headers` added to `Host: <addr>` (pass your own `Host` to replace it).
/// `Connection: close`, so the whole response is read until the server closes.
pub fn request(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    stream
        .write_all(request_text(addr, method, path, headers).as_bytes())
        .expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let raw = String::from_utf8_lossy(&raw).into_owned();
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

fn request_text(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> String {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
        write!(text, "Host: {addr}\r\n").unwrap();
    }
    for (name, value) in headers {
        write!(text, "{name}: {value}\r\n").unwrap();
    }
    text.push_str("Connection: close\r\nContent-Length: 0\r\n\r\n");
    text
}

/// One server-sent event: the `event:` name (empty when absent), the `data:` lines joined with
/// `\n`, and the `id:` when present.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: Option<String>,
}

/// An open `GET <path>` event stream, read line by line with a timeout.
pub struct SseReader {
    lines: BufReader<TcpStream>,
    /// The response status line and headers, as one string.
    pub head: String,
}

impl SseReader {
    /// Connect, send the request and read the response head.
    pub fn connect(addr: SocketAddr, path: &str, headers: &[(&str, &str)]) -> Self {
        let mut stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
        stream
            .write_all(
                request_text(addr, "GET", path, headers)
                    .replace("Connection: close", "Accept: text/event-stream")
                    .as_bytes(),
            )
            .expect("write request");
        let mut lines = BufReader::new(stream);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            lines
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let n = lines.read_line(&mut line).expect("read response head");
            assert!(n > 0, "stream closed before the response head ended");
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        Self { lines, head }
    }

    /// The next event, or `None` when `within` passes first or the stream ends. Comment lines
    /// (`: ...`) are skipped; a retry-only block is skipped too.
    pub fn next_event(&mut self, within: Duration) -> Option<SseEvent> {
        let deadline = Instant::now() + within;
        let mut event = SseEvent::default();
        let mut data: Vec<String> = Vec::new();
        let mut seen = false;
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            self.lines
                .get_ref()
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))
                .expect("timeout");
            let mut line = String::new();
            match self.lines.read_line(&mut line) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return None;
                }
                Err(e) => panic!("read event stream: {e}"),
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if seen && (!data.is_empty() || !event.event.is_empty()) {
                    event.data = data.join("\n");
                    return Some(event);
                }
                seen = false;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => event.event = value.to_owned(),
                "data" => data.push(value.to_owned()),
                "id" => event.id = Some(value.to_owned()),
                _ => {}
            }
            seen = true;
        }
    }
}

/// SHA-256 over every file under `dir` (relative path and bytes, in path order), as lower-case
/// hex: equal before and after proves the dashboard changed nothing in the data directory.
pub fn hash_dir(dir: &Path) -> String {
    let mut files = Vec::new();
    collect(dir, &mut files);
    files.sort();
    let mut hasher = Sha256::new();
    for file in files {
        let relative = file.strip_prefix(dir).unwrap_or(&file);
        hasher.update(relative.to_string_lossy().as_bytes());
        hasher.update([0]);
        hasher.update(std::fs::read(&file).unwrap_or_default());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
}

fn collect(dir: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, into);
        } else {
            into.push(path);
        }
    }
}

/// An Instance's files laid out in a temporary data directory: the lifecycle record, the paper
/// account, the risk state, closed candles and an audit trail. Each part is optional.
pub struct Fixture {
    home: tempfile::TempDir,
    pub paths: Paths,
    pub id: String,
    trail: Option<BuiltTrail>,
}

impl Fixture {
    /// A data directory with a Running paper Instance record on `BTC/USDT` 5m and nothing else.
    pub fn new() -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let paths = Paths::from_home(home.path());
        let trail = TrailBuilder::new(home.path()).build();
        let id = trail.instance_id.to_string();
        let fixture = Self {
            home,
            paths,
            id,
            trail: None,
        };
        fixture.write_record("running", None);
        fixture
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The Instance's record store, `state/records/<id>`.
    pub fn records_dir(&self) -> PathBuf {
        self.paths
            .records_dir(&self.id.parse().expect("instance id"))
    }

    /// Replace the Instance record: `state` is the lifecycle state name (`running`, `halted`,
    /// `stopped`, ...), `stopped_at` an RFC 3339 time for a stopped Instance.
    pub fn write_record(&self, state: &str, stopped_at: Option<&str>) {
        let value = json!({
            "schema_version": 1,
            "id": self.id,
            "exchange": "binance",
            "pair": "BTC/USDT",
            "interval": "5m",
            "mode": "paper",
            "allocation": "1000",
            "settings": [],
            "state": state_variant(state),
            "state_reason": state,
            "state_changed_at": "2026-12-20T16:00:00Z",
            "transitions": [],
            "dashboard_address": null,
            "pid": 1,
            "started_at": "2026-12-20T16:00:00Z",
            "stopped_at": stopped_at,
        });
        let record: Record = serde_json::from_value(value).expect("a valid Instance record");
        let id = record.id;
        paths::create_private_dir_all(&self.paths.instances_dir()).expect("instances dir");
        let mut bytes = serde_json::to_vec_pretty(&record_json(&record)).expect("encode record");
        bytes.push(b'\n');
        paths::write_private_file_atomic(&self.paths.record_file(&id), &bytes)
            .expect("write the Instance record");
    }

    /// Write `paper_account.json` from `content`.
    pub fn with_paper_account(self, content: &PaperAccountFile) -> Self {
        self.make_records_dir();
        paper_account_file::write(&self.records_dir(), content).expect("paper account");
        self
    }

    /// Write `risk_state.json` from `state`.
    pub fn with_risk_state(self, state: &InstanceRiskState) -> Self {
        self.make_records_dir();
        risk_state_file::write(&self.records_dir(), state).expect("risk state");
        self
    }

    /// Write closed candles of the Instance interval to `market/candles-5m.jsonl`, one per
    /// `(open_time, [open, high, low, close])`, each spanning five minutes.
    pub fn with_candles(self, rows: &[(OffsetDateTime, [&str; 4])]) -> Self {
        let dir = self.records_dir().join("market");
        paths::create_private_dir_all(&dir).expect("market dir");
        let mut text = String::new();
        for (open_time, ohlc) in rows {
            let line = CandleLine {
                interval: "5m".to_owned(),
                open_time: actrader::clock::format_rfc3339(*open_time),
                close_time: actrader::clock::format_rfc3339(
                    *open_time + time::Duration::minutes(5),
                ),
                open: ohlc[0].to_owned(),
                high: ohlc[1].to_owned(),
                low: ohlc[2].to_owned(),
                close: ohlc[3].to_owned(),
                volume: "10".to_owned(),
            };
            text.push_str(&serde_json::to_string(&line).expect("encode candle"));
            text.push('\n');
        }
        std::fs::write(dir.join("candles-5m.jsonl"), text).expect("write candles");
        self
    }

    /// Build the audit trail with `v3` entries of the given kinds and copy it, with its
    /// checkpoint, into the Instance's record store and instances directory.
    pub fn with_trail(mut self, kinds: &[V2Kind]) -> Self {
        let scratch = tempfile::tempdir().expect("scratch dir");
        let built = TrailBuilder::new(scratch.path()).v3_entries(kinds).build();
        self.make_records_dir();
        let id = self.id.parse().expect("instance id");
        std::fs::copy(&built.trail, self.paths.trail_file(&id)).expect("copy trail");
        std::fs::copy(&built.checkpoint, self.paths.checkpoint_file(&id)).expect("copy checkpoint");
        self.trail = Some(built);
        self
    }

    /// The trail built by [`Fixture::with_trail`].
    pub fn trail(&self) -> &BuiltTrail {
        self.trail.as_ref().expect("a fixture with a trail")
    }

    /// Hash of the whole data directory; see [`hash_dir`].
    pub fn hash(&self) -> String {
        hash_dir(self.home())
    }

    fn make_records_dir(&self) {
        paths::create_private_dir_all(&self.records_dir()).expect("records dir");
    }
}

fn state_variant(state: &str) -> &'static str {
    match state {
        "starting" => "Starting",
        "running" => "Running",
        "halted" => "Halted",
        "killed" => "Killed",
        "stopping" => "Stopping",
        "stopped" => "Stopped",
        "failed" => "Failed",
        other => panic!("unknown lifecycle state {other:?}"),
    }
}

fn record_json(record: &Record) -> Value {
    serde_json::to_value(record).expect("record as JSON")
}

// ---- a live dashboard over a fixture (feature 007, US1) ---------------------------------------

use std::sync::{Arc, RwLock};

use actrader::clock::FixedClock;
use actrader::dashboard::guard::{Guard, SecretSource, SessionSecret};
use actrader::market::driver::SharedMarket;
use actrader::market::snapshot::MarketView;

pub struct FixedSecret;

impl SecretSource for FixedSecret {
    fn bytes(&self) -> [u8; 32] {
        [0x5a; 32]
    }
}

/// A market snapshot for the fixture pair, with the given best bid and staleness.
pub fn market_view(bid: Option<&str>, stale: bool) -> MarketView {
    let book = bid.map(|b| json!({ "bid": b, "ask": b, "spread": "0" }));
    let reasons = if stale {
        json!(["bid/ask older than 10 seconds"])
    } else {
        json!([])
    };
    serde_json::from_value(json!({
        "schema_version": actrader::market::snapshot::SCHEMA_VERSION,
        "written_at": "2026-12-21T10:00:00Z",
        "current": true,
        "exchange": "binance",
        "pair": "BTC/USDT",
        "interval": "5m",
        "rules": {
            "price_increment": "0.01", "quantity_increment": "0.00001", "min_order_size": "0.00001",
            "max_order_size": "9000", "min_order_value": "5",
            "fees": { "maker": "0.001", "taker": "0.001", "source": "exchange default tier" },
            "fetched_at": "2026-12-21T09:00:00Z", "age_seconds": 3600, "stale": false
        },
        "warm_up": { "complete": true, "series": [], "estimate_seconds": null },
        "feed": { "state": "live", "attempt": 0, "next_retry_at": null },
        "last_received": {
            "bid_ask": "2026-12-21T09:59:58Z", "candles": "2026-12-21T09:55:00Z", "volume": null
        },
        "book": book,
        "volume": { "current_candle": null, "last_24h": null },
        "indicators": {},
        "stale": { "stale": stale, "reasons": reasons },
        "clock": { "offset_ms": 0, "checked_at": "2026-12-21T09:59:00Z", "blocking": false },
        "entries_blocked": false,
        "blocking_reasons": []
    }))
    .expect("market view json")
}

/// A `paper_account.json` with `cash_free` and, when `position` is set, an open position of
/// 0.01 BTC at 64000 with stop 63000 and target 66000.
pub fn paper_file(cash_free: &str, position: bool) -> PaperAccountFile {
    let position = position.then(|| {
        json!({
            "position_id": "00000000-0000-4000-8000-000000000001", "status": "open",
            "quantity": "0.01", "average_entry": "64000", "cost_basis": "640",
            "stop_price": "63000", "target_price": "66000", "stop_order_id": null,
            "target_order_id": null, "protection_generation": 0, "time_exit_at": null,
            "entry_order_id": "00000000-0000-4000-8000-000000000002",
            "opened_at": "2026-12-21T09:00:00Z", "closed_at": null, "exit_type": null,
            "gross_result": "0", "fees_quote": "0", "net_result": "0", "gap_risk_quote": "0",
            "decision_refs": [], "dust_quantity": "0", "bought_value": "640",
            "bought_quantity": "0.01", "sold_value": "0", "sold_quantity": "0"
        })
    });
    PaperAccountFile {
        format: paper_account_file::FORMAT,
        account: json!({
            "quote_asset": "USDT", "base_asset": "BTC", "allocation": "1000",
            "cash_free": cash_free, "cash_reserved": "0", "base_held": "0.01",
            "base_committed": "0", "dust": "0", "fees_paid_quote": "0",
            "total_bought_quantity": "0", "total_sold_quantity": "0",
            "total_buy_cost": "0", "total_sale_proceeds": "0"
        }),
        position,
        open_orders: Vec::new(),
        last_event_cycle_at: None,
        monitored: true,
        unprotected_reason: None,
        trail_seq: 0,
    }
}

/// A live dashboard on a loopback port over `fixture`, refreshed every 250 ms.
pub struct LiveDashboard {
    pub addr: SocketAddr,
    pub fixture: Fixture,
    pub market: SharedMarket,
    pub record: actrader::store::SharedRecord,
    pub secret: String,
    /// What the (fake) Instance announces; tests emit through `activity.sink(..)`.
    pub activity: actrader::dashboard::activity::ActivityLog,
}

pub async fn start_live(fixture: Fixture, market: Option<MarketView>) -> LiveDashboard {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let record = actrader::store::read_record(
        &fixture
            .paths
            .record_file(&fixture.id.parse().expect("instance id")),
    )
    .expect("record");
    let record = Arc::new(RwLock::new(record));
    let market: SharedMarket = Arc::new(RwLock::new(market));
    let activity = actrader::dashboard::activity::ActivityLog::new();
    let (source, _task) = actrader::dashboard::source::live(
        Arc::clone(&record),
        Arc::clone(&market),
        Arc::default(),
        fixture.records_dir(),
        Arc::new(FixedClock::new(
            time::macros::datetime!(2026-12-21 10:00:00 UTC),
        )),
        activity.clone(),
    );
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router(source, Guard::new(addr.port(), secret));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    LiveDashboard {
        addr,
        fixture,
        market,
        record,
        secret: hex,
        activity,
    }
}

pub async fn start_live_with_desk(
    fixture: Fixture,
    market: Option<MarketView>,
    desk: Option<actrader::approval::desk::DeskHandle>,
) -> LiveDashboard {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let record = actrader::store::read_record(
        &fixture
            .paths
            .record_file(&fixture.id.parse().expect("instance id")),
    )
    .expect("record");
    let record = Arc::new(RwLock::new(record));
    let market: SharedMarket = Arc::new(RwLock::new(market));
    let activity = actrader::dashboard::activity::ActivityLog::new();
    let (source, _task) = actrader::dashboard::source::live_with_desk(
        Arc::clone(&record),
        Arc::clone(&market),
        Arc::default(),
        fixture.records_dir(),
        Arc::new(FixedClock::new(
            time::macros::datetime!(2026-12-21 10:00:00 UTC),
        )),
        activity.clone(),
        desk,
    );
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router(source, Guard::new(addr.port(), secret));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    LiveDashboard {
        addr,
        fixture,
        market,
        record,
        secret: hex,
        activity,
    }
}

/// `GET path` without blocking the runtime.
pub async fn aget(addr: SocketAddr, path: &str) -> Response {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || get(addr, &path))
        .await
        .expect("join")
}

/// The text of the element with `data-field="name"` (up to the next tag).
pub fn field_text(body: &str, name: &str) -> String {
    let marker = format!("data-field=\"{name}\">");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("no data-field {name} in page"))
        + marker.len();
    let end = body[start..].find('<').expect("closing tag") + start;
    body[start..end].to_owned()
}
