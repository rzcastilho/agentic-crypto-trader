//! Loopback stub of the Binance announcements list endpoint (contracts/model-provider.md §6).
//! Answers every request with the configured status and body, after the configured delay, and
//! counts requests. Loopback only; activated by `ACTRADER_ANNOUNCEMENTS_URL`.
#![allow(dead_code)]

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

struct Shared {
    status: u16,
    body: String,
    delay: Duration,
    requests: Vec<String>,
}

pub struct FakeAnnouncements {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
    runtime: Option<tokio::runtime::Runtime>,
}

/// The CMS list answer for `(title, release date in epoch milliseconds)` articles.
pub fn list(articles: &[(&str, i64)]) -> String {
    let articles: Vec<Value> = articles
        .iter()
        .enumerate()
        .map(|(i, (title, at))| json!({"id": i, "code": format!("c{i}"), "title": title, "releaseDate": at}))
        .collect();
    json!({"code": "000000", "success": true,
           "data": {"catalogs": [{"catalogId": 48, "articles": articles}]}})
    .to_string()
}

async fn answer(State(shared): State<Arc<Mutex<Shared>>>, uri: axum::http::Uri) -> Response {
    let (status, body, delay) = {
        let mut s = shared.lock().unwrap();
        s.requests.push(uri.to_string());
        (s.status, s.body.clone(), s.delay)
    };
    tokio::time::sleep(delay).await;
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

impl Drop for FakeAnnouncements {
    /// Tests are async: a runtime dropped normally would panic inside one.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl FakeAnnouncements {
    pub fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("stub runtime");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stub");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Mutex::new(Shared {
            status: 200,
            body: list(&[]),
            delay: Duration::ZERO,
            requests: Vec::new(),
        }));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&shared));
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            shared,
            runtime: Some(runtime),
        }
    }

    /// Answer with `status` and `body` from now on.
    pub fn reply(&self, status: u16, body: impl Into<String>) {
        let mut s = self.shared.lock().unwrap();
        s.status = status;
        s.body = body.into();
    }

    /// Wait this long before every answer.
    pub fn delay(&self, delay: Duration) {
        self.shared.lock().unwrap().delay = delay;
    }

    /// Request targets (path and query) seen so far.
    pub fn requests(&self) -> Vec<String> {
        self.shared.lock().unwrap().requests.clone()
    }
}
