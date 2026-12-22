//! Loopback stub of the exchange's public REST endpoints and combined WebSocket stream, serving
//! the recorded fixtures in `tests/fixtures/binance/` (research M8). Request counters, scriptable
//! failures/delays, scripted frames, forced disconnects and an open-connection counter let process
//! tests prove behaviour without any network. Loopback only.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

pub const EXCHANGE_INFO: &str = include_str!("../fixtures/binance/exchange_info.json");
pub const TIME: &str = include_str!("../fixtures/binance/time.json");
pub const ERROR_INVALID_SYMBOL: &str =
    include_str!("../fixtures/binance/error_invalid_symbol.json");
pub const ERROR_RATE_LIMIT: &str = include_str!("../fixtures/binance/error_rate_limit.json");
pub const ERROR_UNAVAILABLE: &str = include_str!("../fixtures/binance/error_unavailable.json");

pub const BOOK_TICKER: &str = include_str!("../fixtures/binance/book_ticker.json");
pub const TICKER_24HR: &str = include_str!("../fixtures/binance/ticker_24hr.json");
pub const KLINE_FRAME: &str = include_str!("../fixtures/binance/kline_frame.json");
pub const KLINE_CLOSED_FRAME: &str = include_str!("../fixtures/binance/kline_closed_frame.json");
pub const BOOK_TICKER_FRAME: &str = include_str!("../fixtures/binance/book_ticker_frame.json");
pub const TICKER_FRAME: &str = include_str!("../fixtures/binance/ticker_frame.json");

pub const BOOK_PATH: &str = "/api/v3/ticker/bookTicker";
pub const DAY_PATH: &str = "/api/v3/ticker/24hr";
pub const INFO_PATH: &str = "/api/v3/exchangeInfo";
pub const TIME_PATH: &str = "/api/v3/time";
pub const KLINES_PATH: &str = "/api/v3/klines";

/// Closed candles the stub holds per interval unless a test sets another length.
pub const DEFAULT_HISTORY: u32 = 300;

#[derive(Clone)]
struct Scripted {
    status: u16,
    body: String,
    /// `None`: until cleared.
    remaining: Option<u32>,
}

#[derive(Default)]
struct Shared {
    counters: Mutex<HashMap<String, u32>>,
    scripted: Mutex<HashMap<String, Scripted>>,
    delays: Mutex<HashMap<String, Duration>>,
    /// Closed candles served per interval text (`"1h"`).
    history: Mutex<HashMap<String, u32>>,
    /// Best bid and ask the REST `bookTicker` answers with.
    book: Mutex<Option<(String, String)>>,
    /// When set, the server time answers this many milliseconds ahead of the machine's clock
    /// instead of the fixed fixture time.
    clock_skew_ms: Mutex<Option<i64>>,
    /// The `retry-after` seconds a 429 carries: `None` keeps the default of 120, `Some(None)`
    /// sends no header.
    retry_after: Mutex<Option<Option<u32>>>,
    /// The consumed request weight every answer reports; `None` keeps the default of 4.
    used_weight: Mutex<Option<u32>>,
    /// Method, path, and query of every request no route answers (answered 404). Feature 006
    /// asserts the program never reaches an order or signed endpoint.
    unrouted: Mutex<Vec<String>>,
}

#[derive(Clone, Debug)]
enum Command {
    Frame(String),
    Disconnect,
}

struct Sockets {
    commands: broadcast::Sender<Command>,
    open: AtomicU32,
    accepted: AtomicU32,
    /// While set, new stream connections are dropped before the handshake.
    refusing: AtomicBool,
    /// The `streams=` query of the most recent connection.
    last_streams: Mutex<String>,
}

pub struct FakeBinance {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    /// `ws://127.0.0.1:<port>`
    pub ws_url: String,
    shared: Arc<Shared>,
    sockets: Arc<Sockets>,
    _runtime: tokio::runtime::Runtime,
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    path: &'static str,
    query: HashMap<String, String>,
) -> Response {
    *shared
        .counters
        .lock()
        .unwrap()
        .entry(path.to_owned())
        .or_default() += 1;
    let delay = shared.delays.lock().unwrap().get(path).copied();
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let scripted = {
        let mut map = shared.scripted.lock().unwrap();
        match map.get_mut(path) {
            Some(s) => {
                let out = s.clone();
                match &mut s.remaining {
                    Some(1) => {
                        map.remove(path);
                    }
                    Some(n) => *n -= 1,
                    None => {}
                }
                Some(out)
            }
            None => None,
        }
    };
    let (status, body) = match scripted {
        Some(s) => (s.status, s.body),
        None => (200, serve(&shared, path, &query)),
    };
    let status = StatusCode::from_u16(status).unwrap();
    let mut response = (status, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let used = shared.used_weight.lock().unwrap().unwrap_or(4);
    response.headers_mut().insert(
        "x-mbx-used-weight-1m",
        HeaderValue::from_str(&used.to_string()).unwrap(),
    );
    if status == StatusCode::TOO_MANY_REQUESTS {
        let seconds = (*shared.retry_after.lock().unwrap()).unwrap_or(Some(120));
        if let Some(seconds) = seconds {
            response.headers_mut().insert(
                "retry-after",
                HeaderValue::from_str(&seconds.to_string()).unwrap(),
            );
        }
    }
    response
}

/// The stub's server time: the machine's clock plus the skew once [`FakeBinance::set_clock_skew`]
/// was called, else the fixed fixture time.
fn server_time_ms(shared: &Shared) -> i64 {
    let skew = *shared.clock_skew_ms.lock().unwrap();
    match skew {
        Some(skew) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after the epoch")
                .as_millis() as i64;
            now + skew
        }
        None => serde_json::from_str::<serde_json::Value>(TIME).unwrap()["serverTime"]
            .as_i64()
            .unwrap(),
    }
}

/// Kline rows ending with the candle that is still forming at the stub's server time.
fn klines(shared: &Shared, query: &HashMap<String, String>) -> String {
    let interval = query.get("interval").map_or("1h", String::as_str);
    let span_ms: i64 = match interval {
        "5m" => 300_000,
        "15m" => 900_000,
        "30m" => 1_800_000,
        "4h" => 14_400_000,
        "1d" => 86_400_000,
        _ => 3_600_000,
    };
    let now_ms = server_time_ms(shared);
    let forming = now_ms - now_ms.rem_euclid(span_ms);
    let closed = i64::from(
        shared
            .history
            .lock()
            .unwrap()
            .get(interval)
            .copied()
            .unwrap_or(DEFAULT_HISTORY),
    );
    let limit: i64 = query
        .get("limit")
        .and_then(|l| l.parse().ok())
        .unwrap_or(500);
    let mut first = (closed + 1 - limit).max(0);
    let mut last = closed;
    if let Some(start) = query.get("startTime").and_then(|s| s.parse::<i64>().ok()) {
        // Paging forwards from `start`: the first candle opening at or after it.
        let opens_at = |n: i64| forming - (closed - n) * span_ms;
        first = (0..=closed)
            .find(|n| opens_at(*n) >= start)
            .unwrap_or(closed + 1);
        last = (first + limit - 1).min(closed);
    }
    let rows: Vec<serde_json::Value> = (first..=last)
        .map(|n| {
            let open = forming - (closed - n) * span_ms;
            let price = 100 + n % 17;
            serde_json::json!([
                open,
                format!("{price}.00000000"),
                format!("{}.50000000", price + 1),
                format!("{}.50000000", price - 1),
                format!("{price}.25000000"),
                format!("{}.00000000", 1 + n % 5),
                open + span_ms - 1,
                "0.00000000",
                1,
                "0.00000000",
                "0.00000000",
                "0"
            ])
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

fn serve(shared: &Shared, path: &str, query: &HashMap<String, String>) -> String {
    match path {
        TIME_PATH => {
            let skewed = shared.clock_skew_ms.lock().unwrap().is_some();
            if skewed {
                serde_json::json!({ "serverTime": server_time_ms(shared) }).to_string()
            } else {
                TIME.to_owned()
            }
        }
        BOOK_PATH => match &*shared.book.lock().unwrap() {
            Some((bid, ask)) => serde_json::json!({
                "symbol": "BTCUSDT", "bidPrice": bid, "bidQty": "1", "askPrice": ask, "askQty": "1"
            })
            .to_string(),
            None => BOOK_TICKER.to_owned(),
        },
        DAY_PATH => TICKER_24HR.to_owned(),
        KLINES_PATH => klines(shared, query),
        _ => {
            let mut info: serde_json::Value = serde_json::from_str(EXCHANGE_INFO).unwrap();
            if let Some(symbol) = query.get("symbol") {
                let symbols = info["symbols"].as_array_mut().unwrap();
                symbols.retain(|s| s["symbol"] == symbol.as_str());
                if symbols.is_empty() {
                    return ERROR_INVALID_SYMBOL.to_owned();
                }
            }
            info.to_string()
        }
    }
}

async fn serve_socket(tcp: tokio::net::TcpStream, sockets: Arc<Sockets>) {
    let mut commands = sockets.commands.subscribe();
    let streams = std::sync::Mutex::new(String::new());
    let callback = |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                    response| {
        *streams.lock().unwrap() = request.uri().query().unwrap_or_default().to_owned();
        Ok(response)
    };
    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else {
        return;
    };
    *sockets.last_streams.lock().unwrap() = streams.lock().unwrap().clone();
    sockets.accepted.fetch_add(1, Ordering::SeqCst);
    sockets.open.fetch_add(1, Ordering::SeqCst);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Ok(Command::Frame(text)) => {
                    if socket.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                Ok(Command::Disconnect) | Err(broadcast::error::RecvError::Closed) => break,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
            },
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.close(None).await;
    sockets.open.fetch_sub(1, Ordering::SeqCst);
}

impl FakeBinance {
    pub fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("stub runtime");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stub");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Shared::default());
        let app = Router::new()
            .route(
                INFO_PATH,
                get(
                    |s: State<Arc<Shared>>, q: Query<HashMap<String, String>>| async move {
                        handle(s, INFO_PATH, q.0).await
                    },
                ),
            )
            .route(
                KLINES_PATH,
                get(
                    |s: State<Arc<Shared>>, q: Query<HashMap<String, String>>| async move {
                        handle(s, KLINES_PATH, q.0).await
                    },
                ),
            )
            .route(
                BOOK_PATH,
                get(
                    |s: State<Arc<Shared>>, q: Query<HashMap<String, String>>| async move {
                        handle(s, BOOK_PATH, q.0).await
                    },
                ),
            )
            .route(
                DAY_PATH,
                get(
                    |s: State<Arc<Shared>>, q: Query<HashMap<String, String>>| async move {
                        handle(s, DAY_PATH, q.0).await
                    },
                ),
            )
            .route(
                TIME_PATH,
                get(
                    |s: State<Arc<Shared>>, q: Query<HashMap<String, String>>| async move {
                        handle(s, TIME_PATH, q.0).await
                    },
                ),
            )
            .fallback(
                |State(shared): State<Arc<Shared>>, request: axum::extract::Request| async move {
                    let line = format!(
                        "{} {}",
                        request.method(),
                        request.uri().path_and_query().map_or("", |p| p.as_str())
                    );
                    shared.unrouted.lock().unwrap().push(line);
                    StatusCode::NOT_FOUND
                },
            )
            .with_state(Arc::clone(&shared));
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        let ws_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stream stub");
        ws_listener.set_nonblocking(true).unwrap();
        let ws_port = ws_listener.local_addr().unwrap().port();
        let (commands, _) = broadcast::channel(256);
        let sockets = Arc::new(Sockets {
            commands,
            open: AtomicU32::new(0),
            accepted: AtomicU32::new(0),
            refusing: AtomicBool::new(false),
            last_streams: Mutex::new(String::new()),
        });
        let serving = Arc::clone(&sockets);
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(ws_listener).unwrap();
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                if serving.refusing.load(Ordering::SeqCst) {
                    drop(tcp);
                    continue;
                }
                tokio::spawn(serve_socket(tcp, Arc::clone(&serving)));
            }
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            ws_url: format!("ws://127.0.0.1:{ws_port}"),
            shared,
            sockets,
            _runtime: runtime,
        }
    }

    /// Send one text frame to every open stream connection.
    pub fn send_frame(&self, frame: &str) {
        let _ = self.sockets.commands.send(Command::Frame(frame.to_owned()));
    }

    /// Close every open stream connection from the server side.
    pub fn disconnect(&self) {
        let _ = self.sockets.commands.send(Command::Disconnect);
    }

    /// Refuse (or accept again) new stream connections; open ones are not touched.
    pub fn refuse_streams(&self, refuse: bool) {
        self.sockets.refusing.store(refuse, Ordering::SeqCst);
    }

    /// Stream connections currently open.
    pub fn open_connections(&self) -> u32 {
        self.sockets.open.load(Ordering::SeqCst)
    }

    /// Stream connections ever accepted.
    pub fn accepted_connections(&self) -> u32 {
        self.sockets.accepted.load(Ordering::SeqCst)
    }

    /// The `streams=` list the latest connection asked for.
    pub fn last_streams(&self) -> String {
        self.sockets.last_streams.lock().unwrap().clone()
    }

    /// The best bid and ask the REST `bookTicker` answers with from now on.
    pub fn set_book(&self, bid: &str, ask: &str) {
        *self.shared.book.lock().unwrap() = Some((bid.to_owned(), ask.to_owned()));
    }

    /// Poll until `done` holds or `within` passes.
    pub fn wait_until(&self, within: Duration, done: impl Fn(&Self) -> bool) -> bool {
        let end = std::time::Instant::now() + within;
        while std::time::Instant::now() < end {
            if done(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        done(self)
    }

    /// Number of requests served (or failed on purpose) for `path`.
    pub fn requests(&self, path: &str) -> u32 {
        self.shared
            .counters
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    /// Every request no route answers, as `METHOD /path?query`, in arrival order.
    pub fn unrouted_requests(&self) -> Vec<String> {
        self.shared.unrouted.lock().unwrap().clone()
    }

    /// Answer `path` with `status` and `body` for the next `times` requests (`None`: forever).
    pub fn fail(&self, path: &str, status: u16, body: &str, times: Option<u32>) {
        self.shared.scripted.lock().unwrap().insert(
            path.to_owned(),
            Scripted {
                status,
                body: body.to_owned(),
                remaining: times,
            },
        );
    }

    pub fn clear_failures(&self) {
        self.shared.scripted.lock().unwrap().clear();
    }

    /// Serve `closed` finished candles (plus the forming one) for `interval` such as `"1h"`.
    pub fn set_history(&self, interval: &str, closed: u32) {
        self.shared
            .history
            .lock()
            .unwrap()
            .insert(interval.to_owned(), closed);
    }

    /// Answer the server-time request `skew_ms` milliseconds ahead of (negative: behind) the
    /// machine's own clock. Kline history then ends at that time too, instead of the fixed
    /// fixture time, so every series is fresh.
    pub fn set_clock_skew(&self, skew_ms: i64) {
        *self.shared.clock_skew_ms.lock().unwrap() = Some(skew_ms);
    }

    /// The `retry-after` seconds answers with status 429 carry (`None`: no header). Without a call
    /// the stub sends 120.
    pub fn retry_after(&self, seconds: Option<u32>) {
        *self.shared.retry_after.lock().unwrap() = Some(seconds);
    }

    /// The consumed request weight every answer reports from now on.
    pub fn report_weight(&self, used: u32) {
        *self.shared.used_weight.lock().unwrap() = Some(used);
    }

    /// Hold every answer for `path` back by `delay`.
    pub fn delay(&self, path: &str, delay: Duration) {
        self.shared
            .delays
            .lock()
            .unwrap()
            .insert(path.to_owned(), delay);
    }
}

/// One stub shared by every test in the binary; tests that need to script failures start their
/// own with [`FakeBinance::start`].
pub fn shared() -> &'static FakeBinance {
    static STUB: OnceLock<FakeBinance> = OnceLock::new();
    STUB.get_or_init(FakeBinance::start)
}
