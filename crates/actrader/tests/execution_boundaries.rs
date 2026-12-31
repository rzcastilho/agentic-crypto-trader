//! Feature 006, execution boundaries: structural limits of `src/execution/` (contracts/execution.md
//! "Boundary"; FR-001, FR-029, Constitution I, III, and VI) and the no-real-orders check against
//! the loopback exchange stub (SC-001). A source scan, because the type system alone cannot keep a
//! module from importing something.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::Home;
use common::fake_binance::{FakeBinance, KLINES_PATH};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source text without comments, so prose that names a forbidden thing is not a violation.
fn code(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn execution_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/execution")
}

fn execution_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files(&execution_dir(), &mut files);
    files.sort();
    files
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap()
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `word` occurs in `text` as a whole token: not inside a longer identifier, so `rand`
/// does not match `operand` and `Clock::now` does not match `Clock::now_utc`.
fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// The files that perform no I/O: everything but the shell in `task.rs` (and the module root).
const PURE: [&str; 8] = [
    "account.rs",
    "order.rs",
    "fill_model.rs",
    "position.rs",
    "client_id.rs",
    "executor.rs",
    "monitor.rs",
    "paper.rs",
];

/// `crate::` imports any file may use, as module paths.
const ALLOWED: [&str; 12] = [
    "execution",
    // The Executor binds an entry that waited for the Operator to its request (feature 009).
    "approval::request",
    "policy::approval",
    // The venue log shares the quarantine helper and the owner-only file creation (feature 014).
    "audit::quarantine",
    "paths",
    "policy::input",
    "policy::risk_state",
    "exchange::types",
    "domain",
    "sizing",
    "clock",
    // `config::limits` is not here: slippage and event move reach this module as values.
    "error",
];

/// `crate::` imports only `task.rs` may use.
const TASK_ONLY: [&str; 7] = [
    "exchange::ExchangeAdapter",
    // The in-memory exchange its unit tests run against.
    "exchange::fake",
    "ids",
    "audit",
    // The ticks and candle closes the task consumes.
    "market::driver::CandleClose",
    "market::MarketTick",
    // The fire-and-forget observer of fills and position changes for the dashboard's feed
    // (feature 007, D7): it is told after the fact and nothing flows back.
    "dashboard::activity",
];

#[test]
fn execution_modules_exist_and_are_scanned() {
    let names: Vec<String> = execution_files()
        .iter()
        .map(|f| file_name(f).to_owned())
        .collect();
    for expected in ["mod.rs", "task.rs"].into_iter().chain(PURE) {
        assert!(
            names.iter().any(|n| n == expected),
            "src/execution/{expected} is missing; scanned {names:?}"
        );
    }
}

#[test]
fn execution_names_no_gateway_agents_news_network_or_ai_provider() {
    let forbidden = [
        "crate::gateway",
        "crate::agents",
        "crate::news",
        "reqwest",
        "tokio_tungstenite",
        "anthropic",
        "Anthropic",
        "openai",
        "OpenAI",
    ];
    for file in execution_files() {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !mentions(&text, word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn pure_files_name_no_runtime_file_or_clock_access() {
    let forbidden = ["tokio", "std::fs", "std::time", "Clock::now"];
    for file in execution_files()
        .iter()
        .filter(|f| PURE.contains(&file_name(f)))
    {
        let text = code(file);
        for word in forbidden {
            assert!(
                !mentions(&text, word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn no_file_makes_ids_from_the_clock_or_randomness() {
    let forbidden = [
        "Uuid::now_v7",
        "Uuid::new_v4",
        "Uuid::new_v7",
        "now_v7",
        "new_v4",
    ];
    for file in execution_files() {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !mentions(&text, word),
                "{} must not mention `{word}`; ids come from the injected IdGenerator",
                file.display()
            );
        }
    }
}

#[test]
fn imports_stay_inside_the_allowlist() {
    for file in execution_files() {
        let task = file_name(&file) == "task.rs";
        let text = code(&file);
        let mut rest = text.as_str();
        while let Some(at) = rest.find("crate::") {
            let tail = &rest[at + "crate::".len()..];
            let path: String = tail
                .chars()
                .take_while(|c| is_ident(*c) || *c == ':' || *c == '{')
                .collect();
            // A brace group is judged by the module path before it; `crate::{..}` names none.
            let path = path.split('{').next().unwrap_or_default();
            assert!(
                !path.is_empty(),
                "{} imports `crate::{{..}}`; name the module so the allowlist can be checked",
                file.display()
            );
            let path = path.trim_end_matches(':');
            let under =
                |a: &&str| path == *a || path.strip_prefix(*a).is_some_and(|r| r.starts_with("::"));
            let ok = ALLOWED.iter().any(under) || (task && TASK_ONLY.iter().any(under));
            assert!(
                ok,
                "{} imports `crate::{path}`, outside the allowlist {ALLOWED:?}{}",
                file.display(),
                if task {
                    format!(" plus {TASK_ONLY:?}")
                } else {
                    String::new()
                }
            );
            rest = tail;
        }
    }
}

#[test]
fn only_the_task_names_the_id_generator_the_ledger_or_the_adapter() {
    for file in execution_files()
        .iter()
        .filter(|f| file_name(f) != "task.rs")
    {
        let text = code(file);
        for word in ["IdGenerator", "ExchangeAdapter", "TrailWriter"] {
            assert!(
                !mentions(&text, word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn the_scan_helper_matches_whole_tokens_only() {
    assert!(mentions("let x = reqwest::get();", "reqwest"));
    assert!(!mentions("let operand = 1;", "rand"));
    assert!(mentions("let t = clock.now();", "now"));
    assert!(!mentions("Clock::now_utc()", "Clock::now"));
    assert!(mentions("Clock::now()", "Clock::now"));
    assert!(mentions("Uuid::now_v7()", "Uuid::now_v7"));
    assert!(!mentions("use crate::policy_extra;", "crate::policy"));
}

/// Paths a paper run must never request: real order placement and signed account endpoints.
fn is_real_order_request(line: &str) -> bool {
    line.contains("/api/v3/order")
        || line.contains("/api/v3/orderList")
        || line.contains("/sapi/")
        || line.to_ascii_lowercase().contains("signature=")
}

#[test]
fn the_request_matcher_recognises_order_and_signed_requests() {
    for line in [
        "POST /api/v3/order?symbol=BTCUSDT",
        "DELETE /api/v3/order",
        "POST /api/v3/orderList/oco",
        "GET /sapi/v1/capital/config/getall",
        "GET /api/v3/account?timestamp=1&signature=ab",
    ] {
        assert!(is_real_order_request(line), "{line}");
    }
    for line in [
        "GET /api/v3/klines?symbol=BTCUSDT",
        "GET /api/v3/time",
        "GET /api/v3/ticker/24hr",
    ] {
        assert!(!is_real_order_request(line), "{line}");
    }
}

#[test]
fn a_started_instance_never_sends_an_order_or_signed_request() {
    let stub = FakeBinance::start();
    let home = Home::new()
        .with_rest_url(stub.url.clone())
        .with_stream_url(stub.ws_url.clone());
    let mut started = home.start(&["BTC/USDT", "5m"]);
    // Not vacuous: the instance really talked to the stub before the log is read.
    assert!(
        stub.wait_until(Duration::from_secs(10), |s| s.requests(KLINES_PATH) > 0),
        "the instance never reached the exchange stub"
    );
    std::thread::sleep(Duration::from_millis(500));
    started.guard.kill();
    let sent = stub.unrouted_requests();
    let bad: Vec<_> = sent.iter().filter(|l| is_real_order_request(l)).collect();
    assert!(
        bad.is_empty(),
        "real order or signed requests were sent: {bad:?}"
    );
}
