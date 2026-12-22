//! The request guard (contracts/dashboard-http.md §1, FR-028, FR-029): Host check on every
//! request, then Origin/Referer and the per-process session token on anything that is not
//! `GET`/`HEAD`. The session secret appears only in the page meta tag, never in logs or errors.

use std::fmt::{self, Write as _};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

/// Where the 32 secret bytes come from; a fake in tests.
pub trait SecretSource: Send + Sync {
    fn bytes(&self) -> [u8; 32];
}

/// Operating-system randomness, taken from two random (v4) UUIDs.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsSecretSource;

impl SecretSource for OsSecretSource {
    fn bytes(&self) -> [u8; 32] {
        let mut out = [0_u8; 32];
        out[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        out[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        out
    }
}

/// 256 random bits, per dashboard process.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionSecret([u8; 32]);

impl SessionSecret {
    pub fn generate(source: &dyn SecretSource) -> Self {
        Self(source.bytes())
    }

    /// The 64 lower-case hex characters, for the page meta tag only.
    pub fn expose_hex(&self) -> String {
        self.0.iter().fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    /// Constant-time comparison with a presented token.
    pub fn matches(&self, presented: &str) -> bool {
        let expected = self.expose_hex();
        constant_time_eq(expected.as_bytes(), presented.as_bytes())
    }
}

impl fmt::Debug for SessionSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl fmt::Display for SessionSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Equal-length inputs are compared without an early exit; the length itself is not secret.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone)]
pub struct Guard {
    port: u16,
    secret: SessionSecret,
}

pub const SESSION_HEADER: &str = "x-actrader-session";

impl Guard {
    pub fn new(port: u16, secret: SessionSecret) -> Self {
        Self { port, secret }
    }

    pub fn secret(&self) -> &SessionSecret {
        &self.secret
    }

    fn host_ok(&self, headers: &HeaderMap) -> bool {
        let port = self.port;
        headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|host| {
                host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
            })
    }

    fn origin_ok(&self, origin: &str) -> bool {
        let port = self.port;
        origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}")
    }

    /// `Origin`, or the origin of `Referer` when `Origin` is absent; absent both → not ok.
    fn same_origin(&self, headers: &HeaderMap) -> bool {
        if let Some(origin) = headers.get(header::ORIGIN) {
            return origin.to_str().is_ok_and(|o| self.origin_ok(o));
        }
        headers
            .get(header::REFERER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|referer| {
                let origin = referer
                    .strip_prefix("http://")
                    .map(|rest| {
                        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                        &referer[..7 + end]
                    })
                    .unwrap_or(referer);
                self.origin_ok(origin)
            })
    }

    fn token_ok(&self, headers: &HeaderMap) -> bool {
        headers
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|token| self.secret.matches(token))
    }

    /// `Err` carries the refusal; `Ok` lets the request through to the router.
    fn check(&self, method: &Method, headers: &HeaderMap) -> Result<(), Refusal> {
        if !self.host_ok(headers) {
            return Err(Refusal::UnknownHost);
        }
        if method == Method::GET || method == Method::HEAD {
            return Ok(());
        }
        if !self.same_origin(headers) {
            return Err(Refusal::CrossOrigin);
        }
        if !self.token_ok(headers) {
            return Err(Refusal::BadToken);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    UnknownHost,
    CrossOrigin,
    BadToken,
}

impl Refusal {
    fn response(self) -> Response {
        let (status, body) = match self {
            Self::UnknownHost => (StatusCode::MISDIRECTED_REQUEST, "refused: unknown host\n"),
            Self::CrossOrigin => (StatusCode::FORBIDDEN, "refused: cross-origin request\n"),
            Self::BadToken => (
                StatusCode::FORBIDDEN,
                "refused: missing or wrong session token\n",
            ),
        };
        let mut response = Response::new(axum::body::Body::from(body));
        *response.status_mut() = status;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        response
    }
}

/// `middleware::from_fn_with_state` layer: runs the checks before routing.
pub async fn enforce(State(guard): State<Arc<Guard>>, request: Request, next: Next) -> Response {
    match guard.check(request.method(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(refusal) => refusal.response(),
    }
}

/// A router with a state-changing `POST /probe` behind the guard, for tests only: the handler
/// counts its invocations so a test can prove it never ran on a refusal.
#[cfg(test)]
pub fn probe_router(guard: Arc<Guard>, calls: Arc<std::sync::atomic::AtomicUsize>) -> axum::Router {
    use std::sync::atomic::Ordering;

    axum::Router::new()
        .route(
            "/probe",
            axum::routing::post(move || {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    "probed"
                }
            }),
        )
        .route("/", axum::routing::get(|| async { "root" }))
        .layer(axum::middleware::from_fn_with_state(guard, enforce))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct FixedSource;

    impl SecretSource for FixedSource {
        fn bytes(&self) -> [u8; 32] {
            let mut out = [0_u8; 32];
            for (i, b) in out.iter_mut().enumerate() {
                *b = u8::try_from(i).unwrap() * 8 + 1;
            }
            out
        }
    }

    fn secret() -> SessionSecret {
        SessionSecret::generate(&FixedSource)
    }

    #[test]
    fn the_secret_is_64_hex_characters_and_never_printed() {
        let s = secret();
        let hex = s.expose_hex();
        assert_eq!(hex.len(), 64);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(hex.starts_with("01091119"));
        assert_eq!(format!("{s:?}"), "[redacted]");
        assert_eq!(format!("{s}"), "[redacted]");
        let guard = Guard::new(1, s);
        assert!(!format!("{guard:?}").contains("0109"));
    }

    #[test]
    fn os_secrets_differ_between_calls() {
        let a = SessionSecret::generate(&OsSecretSource);
        let b = SessionSecret::generate(&OsSecretSource);
        assert_ne!(a.expose_hex(), b.expose_hex());
    }

    #[test]
    fn comparison_accepts_equal_and_rejects_unequal_short_and_long() {
        let s = secret();
        let hex = s.expose_hex();
        assert!(s.matches(&hex));
        let mut flipped = hex.clone();
        flipped.replace_range(63.., if hex.ends_with('0') { "1" } else { "0" });
        assert!(!s.matches(&flipped));
        assert!(!s.matches(&hex[..63]));
        assert!(!s.matches(&format!("{hex}0")));
        assert!(!s.matches(""));
    }

    fn http(addr: SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    async fn call(addr: SocketAddr, method: &str, path: &str, headers: Vec<String>) -> String {
        let mut req = format!("{method} {path} HTTP/1.1\r\n");
        for h in headers {
            req.push_str(&h);
            req.push_str("\r\n");
        }
        req.push_str("Connection: close\r\nContent-Length: 0\r\n\r\n");
        tokio::task::spawn_blocking(move || http(addr, &req))
            .await
            .unwrap()
    }

    async fn serve() -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let guard = Arc::new(Guard::new(addr.port(), secret()));
        let app = probe_router(guard, Arc::clone(&calls));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (addr, calls)
    }

    fn status(resp: &str) -> &str {
        resp.lines().next().unwrap_or("")
    }

    #[tokio::test]
    async fn the_host_must_be_the_loopback_name_and_own_port() {
        let (addr, _) = serve().await;
        let port = addr.port();
        for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
            let resp = call(addr, "GET", "/", vec![format!("Host: {host}")]).await;
            assert!(status(&resp).contains(" 200"), "{host}: {resp}");
        }
        for host in [
            "evil.com".to_owned(),
            format!("127.0.0.1:{}", port.wrapping_add(1)),
            format!("LOCALHOST:{port}"),
            format!("Localhost:{port}"),
            format!("127.0.0.1.evil.com:{port}"),
            "127.0.0.1".to_owned(),
        ] {
            let resp = call(addr, "GET", "/", vec![format!("Host: {host}")]).await;
            assert!(status(&resp).contains(" 421"), "{host}: {resp}");
            assert!(resp.ends_with("refused: unknown host\n"), "{resp}");
        }
        let resp = call(addr, "GET", "/", vec![]).await;
        assert!(status(&resp).contains(" 421"), "missing host: {resp}");
    }

    #[tokio::test]
    async fn get_and_head_pass_after_the_host_check_without_origin_or_token() {
        let (addr, _) = serve().await;
        let host = format!("Host: 127.0.0.1:{}", addr.port());
        for method in ["GET", "HEAD"] {
            let resp = call(addr, method, "/", vec![host.clone()]).await;
            assert!(status(&resp).contains(" 200"), "{method}: {resp}");
        }
    }

    #[tokio::test]
    async fn a_state_changing_request_needs_origin_then_token_and_the_handler_never_runs_on_failure()
     {
        let (addr, calls) = serve().await;
        let port = addr.port();
        let host = format!("Host: 127.0.0.1:{port}");
        let origin = format!("Origin: http://127.0.0.1:{port}");
        let token = format!("X-Actrader-Session: {}", secret().expose_hex());

        let refused = |resp: &str, status_code: &str, body: &str| {
            assert!(status(resp).contains(status_code), "{resp}");
            assert!(resp.ends_with(body), "{resp}");
        };
        let none = call(addr, "POST", "/probe", vec![host.clone(), token.clone()]).await;
        refused(&none, " 403", "refused: cross-origin request\n");
        let wrong = call(
            addr,
            "POST",
            "/probe",
            vec![
                host.clone(),
                "Origin: http://evil.com".to_owned(),
                token.clone(),
            ],
        )
        .await;
        refused(&wrong, " 403", "refused: cross-origin request\n");
        let null = call(
            addr,
            "POST",
            "/probe",
            vec![host.clone(), "Origin: null".to_owned(), token.clone()],
        )
        .await;
        refused(&null, " 403", "refused: cross-origin request\n");
        let no_token = call(addr, "POST", "/probe", vec![host.clone(), origin.clone()]).await;
        refused(
            &no_token,
            " 403",
            "refused: missing or wrong session token\n",
        );
        let bad_token = call(
            addr,
            "POST",
            "/probe",
            vec![
                host.clone(),
                origin.clone(),
                "X-Actrader-Session: 00".to_owned(),
            ],
        )
        .await;
        refused(
            &bad_token,
            " 403",
            "refused: missing or wrong session token\n",
        );
        let bad_host = call(
            addr,
            "POST",
            "/probe",
            vec!["Host: evil.com".to_owned(), origin.clone(), token.clone()],
        )
        .await;
        refused(&bad_host, " 421", "refused: unknown host\n");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let ok = call(
            addr,
            "POST",
            "/probe",
            vec![host.clone(), origin, token.clone()],
        )
        .await;
        assert!(status(&ok).contains(" 200"), "{ok}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_referer_origin_stands_in_when_origin_is_absent() {
        let (addr, calls) = serve().await;
        let port = addr.port();
        let host = format!("Host: localhost:{port}");
        let token = format!("X-Actrader-Session: {}", secret().expose_hex());
        let ok = call(
            addr,
            "POST",
            "/probe",
            vec![
                host.clone(),
                format!("Referer: http://localhost:{port}/records/x?y=1"),
                token.clone(),
            ],
        )
        .await;
        assert!(status(&ok).contains(" 200"), "{ok}");
        for referer in [
            format!("http://localhost:{port}.evil.com/"),
            "http://evil.com/".to_owned(),
            "garbage".to_owned(),
        ] {
            let resp = call(
                addr,
                "POST",
                "/probe",
                vec![host.clone(), format!("Referer: {referer}"), token.clone()],
            )
            .await;
            assert!(status(&resp).contains(" 403"), "{referer}: {resp}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
