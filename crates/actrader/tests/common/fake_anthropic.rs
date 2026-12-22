//! Loopback stub of the Anthropic Messages API for spawned-binary and adapter tests
//! (contracts/model-provider.md §5): replies keyed by `tools[0].name`, every request's headers
//! and body recorded. Loopback only; activated by `ACTRADER_ANTHROPIC_URL`.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};

/// One request as the stub saw it.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// Lower-case header name and value.
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// `tools[0].name`, or empty when the body had none.
    pub tool: String,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct Shared {
    replies: Mutex<HashMap<String, VecDeque<(u16, String)>>>,
    requests: Mutex<Vec<Recorded>>,
}

pub struct FakeAnthropic {
    pub url: String,
    shared: Arc<Shared>,
    _runtime: tokio::runtime::Runtime,
}

/// A 200 answer calling `tool` with `input`.
pub fn tool_use(tool: &str, input: &Value, input_tokens: u64, output_tokens: u64) -> String {
    json!({
        "content": [{"type": "tool_use", "id": "toolu_1", "name": tool, "input": input}],
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
    })
    .to_string()
}

/// The answer when nothing is scripted: no tool call.
pub const DEFAULT_REPLY: &str =
    r#"{"content":[{"type":"text","text":"no"}],"usage":{"input_tokens":1,"output_tokens":1}}"#;

async fn messages(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    let body = String::from_utf8_lossy(&body).into_owned();
    let tool = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v["tools"][0]["name"].as_str().map(str::to_owned))
        .unwrap_or_default();
    shared.requests.lock().unwrap().push(Recorded {
        headers: headers
            .iter()
            .map(|(n, v)| (n.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
            .collect(),
        body,
        tool: tool.clone(),
    });
    let (status, text) = shared
        .replies
        .lock()
        .unwrap()
        .get_mut(&tool)
        .and_then(VecDeque::pop_front)
        .unwrap_or((200, DEFAULT_REPLY.to_owned()));
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        text,
    )
        .into_response()
}

impl FakeAnthropic {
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
            .route("/v1/messages", post(messages))
            .with_state(Arc::clone(&shared));
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            shared,
            _runtime: runtime,
        }
    }

    /// Queue an answer for requests whose `tools[0].name` is `tool`.
    pub fn reply(&self, tool: &str, status: u16, body: impl Into<String>) {
        self.shared
            .replies
            .lock()
            .unwrap()
            .entry(tool.to_owned())
            .or_default()
            .push_back((status, body.into()));
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.requests.lock().unwrap().clone()
    }
}

/// One stub for every test in the binary that does not script its own.
pub fn shared() -> &'static FakeAnthropic {
    static STUB: OnceLock<FakeAnthropic> = OnceLock::new();
    STUB.get_or_init(FakeAnthropic::start)
}
