//! The AI availability notice (feature 008 US3, contracts/ai-availability.md), for both
//! providers. Hermetic.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use actrader::agents::roles::AgentRole;
use actrader::audit::ai_availability_file::{self, Reported};
use actrader::audit::cycle::AgentTeam;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::dashboard::source::Gatherer;
use actrader::domain::interval::Interval;
use actrader::domain::pair::Pair;
use actrader::domain::state::InstanceState;
use actrader::exchange::Candle;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::RawCandle;
use actrader::gateway::availability::{AiAvailability, UnavailableReason};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{ContentParts, Gateway, GatewayConfig, PriorKind};
use actrader::ids::SequenceIdGenerator;
use actrader::instance::{self, Deps, StopCause};
use actrader::news::NoNews;
use actrader::output;
use actrader::paths::Paths;
use actrader::store::Store;
use common::Home;
use common::execution::test_rules;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

const NOW: OffsetDateTime = datetime!(2026-12-22 14:05:09 UTC);

struct Rig {
    clock: Arc<ManualClock>,
    fake: Arc<ScriptedProvider>,
    gateway: Gateway,
}

fn rig() -> Rig {
    let clock = Arc::new(ManualClock::new(NOW));
    let fake = Arc::new(ScriptedProvider::new());
    let gateway = Gateway::new(fake.clone(), clock.clone(), GatewayConfig::default());
    Rig {
        clock,
        fake,
        gateway,
    }
}

fn parts() -> ContentParts {
    ContentParts::new("be the analyst").with(PriorKind::Snapshot, json!({}))
}

impl Rig {
    async fn invoke(&self, steps: &[Step]) {
        for step in steps {
            self.fake.push(AgentRole::MarketAnalyst, step.clone());
        }
        let deadline = self.clock.now() + Duration::from_secs(600);
        self.gateway
            .invoke(AgentRole::MarketAnalyst, 1, deadline, "{}", parts())
            .await;
    }

    fn state(&self) -> Option<AiAvailability> {
        self.gateway.subscribe_availability().borrow().clone()
    }

    fn unavailable(&self) -> (UnavailableReason, String) {
        let state = self.state().expect("a state");
        assert!(!state.available);
        (state.reason.unwrap(), state.since.unwrap())
    }
}

#[tokio::test]
async fn nothing_is_known_until_something_fails_and_an_answer_alone_stays_available() {
    let rig = rig();
    assert_eq!(rig.state(), None);
    rig.invoke(&[Step::respond(json!({}))]).await;
    assert!(rig.state().is_none_or(|s| s.available));
}

#[tokio::test]
async fn every_refusal_and_a_failed_retry_make_it_unavailable() {
    use UnavailableReason as R;
    let cases = [
        (vec![Step::Rejected(429)], R::LimitReached),
        (vec![Step::Rejected(401)], R::NotAuthorised),
        (vec![Step::Rejected(403)], R::NotAuthorised),
        (vec![Step::Rejected(404)], R::Refused),
        (vec![Step::Transport, Step::Transport], R::Unreachable),
    ];
    for (steps, reason) in cases {
        let rig = rig();
        rig.invoke(&steps).await;
        let state = rig.state().unwrap();
        assert_eq!(state.reason, Some(reason), "{steps:?}");
        assert_eq!(state.provider, "scripted");
        assert_eq!(state.since.as_deref(), Some("2026-12-22T14:05:09Z"));
        assert!(state.detail.unwrap().starts_with("the model provider"));
    }
}

#[tokio::test]
async fn a_retry_that_succeeds_changes_nothing() {
    let rig = rig();
    rig.invoke(&[Step::Transport, Step::respond(json!({}))])
        .await;
    assert!(rig.state().is_none_or(|s| s.available));
}

#[tokio::test]
async fn since_is_kept_while_unavailable_and_starts_again_after_a_success() {
    let rig = rig();
    rig.invoke(&[Step::Rejected(429)]).await;
    rig.clock.advance(Duration::from_secs(60));
    rig.invoke(&[Step::Rejected(401)]).await;
    assert_eq!(
        rig.unavailable(),
        (
            UnavailableReason::NotAuthorised,
            "2026-12-22T14:05:09Z".to_owned()
        )
    );
    rig.invoke(&[Step::respond(json!({"not": "valid"}))]).await;
    let state = rig.state().unwrap();
    assert!(state.available, "a later validation failure still counts");
    assert_eq!(
        (state.reason, state.detail, state.since),
        (None, None, None)
    );
    rig.clock.advance(Duration::from_secs(60));
    rig.invoke(&[Step::Rejected(429)]).await;
    assert_eq!(rig.unavailable().1, "2026-12-22T14:07:09Z");
}

#[tokio::test]
async fn no_structured_answer_a_refused_secret_or_nothing_sent_change_nothing() {
    let rig = rig();
    rig.invoke(&[Step::Rejected(429)]).await;
    let before = rig.state();
    rig.invoke(&[Step::NoToolCall]).await;
    assert_eq!(rig.state(), before);
    // Past the deadline: nothing is sent.
    rig.gateway
        .invoke(AgentRole::MarketAnalyst, 1, NOW, "{}", parts())
        .await;
    assert_eq!(rig.state(), before);

    let clock = Arc::new(ManualClock::new(NOW));
    let fake = Arc::new(ScriptedProvider::new().with_secret("the analyst"));
    let gateway = Gateway::new(fake, clock, GatewayConfig::default());
    gateway
        .invoke(
            AgentRole::MarketAnalyst,
            1,
            NOW + Duration::from_secs(60),
            "{}",
            parts(),
        )
        .await;
    assert_eq!(*gateway.subscribe_availability().borrow(), None);
}

#[tokio::test]
async fn a_request_dropped_after_the_deadline_timed_out_and_one_dropped_before_says_nothing() {
    for past_deadline in [false, true] {
        let rig = rig();
        rig.fake.push(AgentRole::MarketAnalyst, Step::Never);
        {
            let request = rig.gateway.invoke(
                AgentRole::MarketAnalyst,
                1,
                NOW + Duration::from_secs(30),
                "{}",
                parts(),
            );
            tokio::pin!(request);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut request)
                    .await
                    .is_err()
            );
            if past_deadline {
                rig.clock.advance(Duration::from_secs(31));
            }
        }
        if past_deadline {
            assert_eq!(rig.unavailable().0, UnavailableReason::TimedOut);
        } else {
            assert_eq!(rig.state(), None);
        }
    }
}

#[test]
fn a_timeout_from_either_adapter_reads_as_timed_out() {
    let timed_out =
        actrader::gateway::provider::ProviderError::Transport("the request timed out".into());
    assert_eq!(
        UnavailableReason::of(&timed_out),
        UnavailableReason::TimedOut
    );
}

// ---- the sidecar (§2) -----------------------------------------------------------------------

fn limit_state() -> AiAvailability {
    AiAvailability {
        format: 1,
        provider: "claude_code".into(),
        available: false,
        reason: Some(UnavailableReason::LimitReached),
        detail: Some(
            "the model provider refused the request (429): Claude plan limit reached".into(),
        ),
        since: Some("2026-12-22T14:05:09Z".into()),
    }
}

#[test]
fn the_sidecar_holds_the_contract_fields_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    assert!(ai_availability_file::read(dir.path()).unwrap().is_none());
    ai_availability_file::write(dir.path(), &limit_state()).unwrap();
    let path = dir.path().join("ai_availability.json");
    let on_file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        on_file,
        json!({"format":1,"provider":"claude_code","available":false,"reason":"limit_reached",
               "detail":"the model provider refused the request (429): Claude plan limit reached",
               "since":"2026-12-22T14:05:09Z"})
    );
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(
        ai_availability_file::read(dir.path()).unwrap(),
        Some(limit_state())
    );
}

#[test]
fn a_terminal_instance_reports_nothing_and_a_bad_file_reports_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let report = |state| ai_availability_file::report(dir.path(), state);
    assert_eq!(report(InstanceState::Running), None);
    for bad in [&b"not json"[..], br#"{"format":2}"#] {
        std::fs::write(dir.path().join("ai_availability.json"), bad).unwrap();
        assert_eq!(report(InstanceState::Running), Some(Reported::Unknown));
        assert_eq!(report(InstanceState::Stopped), None);
    }
    ai_availability_file::write(dir.path(), &limit_state()).unwrap();
    assert_eq!(
        report(InstanceState::Halted),
        Some(Reported::Known(limit_state()))
    );
    assert_eq!(report(InstanceState::Failed), None);
}

// ---- `status` and the dashboard (§3) -----------------------------------------------------------

/// A running Instance of the default provider and its record store.
fn running() -> (Home, common::Started, std::path::PathBuf) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let records = home.path().join("state/records").join(&started.id);
    (home, started, records)
}

fn status(home: &Home, id: &str, json: bool) -> String {
    let mut command = home.command();
    command.args(["status", id]);
    if json {
        command.arg("--json");
    }
    let out = command.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn json_field(text: &str) -> Value {
    let document: Value = serde_json::from_str(text).unwrap();
    let object = document.as_object().unwrap();
    assert!(object.contains_key("ai_availability"), "{text}");
    object["ai_availability"].clone()
}

#[test]
fn status_shows_the_outage_until_it_ends_and_unknown_for_a_bad_file() {
    let (home, started, records) = running();
    let id = started.id.clone();
    assert!(!status(&home, &id, false).contains("AI:"));
    assert_eq!(json_field(&status(&home, &id, true)), Value::Null);

    ai_availability_file::write(&records, &limit_state()).unwrap();
    let text = status(&home, &id, false);
    assert!(
        text.contains(
            "AI:        UNAVAILABLE since 2026-12-22T14:05:09Z — the model provider refused the \
             request (429): Claude plan limit reached. No new entries; exits keep working.\n"
        ),
        "{text}"
    );
    assert_eq!(
        json_field(&status(&home, &id, true)),
        json!({"provider":"claude_code","available":false,"reason":"limit_reached",
               "detail":"the model provider refused the request (429): Claude plan limit reached",
               "since":"2026-12-22T14:05:09Z"})
    );

    std::fs::write(records.join("ai_availability.json"), "{").unwrap();
    let text = status(&home, &id, false);
    assert!(
        text.contains(
            "AI:        unknown — the availability file could not be read. Exits keep working.\n"
        ),
        "{text}"
    );
    assert_eq!(
        json_field(&status(&home, &id, true)),
        json!({"provider":null,"available":null,"reason":"unknown",
               "detail":"the availability file could not be read","since":null})
    );

    let available = AiAvailability {
        available: true,
        reason: None,
        detail: None,
        since: None,
        ..limit_state()
    };
    ai_availability_file::write(&records, &available).unwrap();
    assert!(!status(&home, &id, false).contains("AI:"));

    // Terminal: nothing, whatever the file says.
    ai_availability_file::write(&records, &limit_state()).unwrap();
    let out = home.command().args(["stop", &id]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!status(&home, &id, false).contains("AI:"));
    assert_eq!(json_field(&status(&home, &id, true)), Value::Null);
}

#[test]
fn the_dashboard_view_and_page_carry_the_banner_beside_the_halts() {
    let (home, started, records) = running();
    let store = Store::new(
        Paths::from_home(home.path()),
        Arc::new(ManualClock::new(NOW)),
    );
    let record = store.get(&started.id.parse().unwrap()).unwrap();
    let view = |record: &actrader::store::Record| {
        Gatherer::default().gather(record, None, &records, NOW, 1, None)
    };
    // The page the Instance serves, once its refresher has read the file again.
    let page = |expected: &str| {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let body = started.get("/").body;
            if body.contains(expected) {
                return body;
            }
            assert!(
                std::time::Instant::now() < until,
                "no {expected:?} in {body}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    assert_eq!(view(&record).ai_unavailable, None);
    page("<section id=\"ai-unavailable\" role=\"status\" hidden>");

    let mut state = limit_state();
    state.detail = Some("<b>limit</b>".into());
    ai_availability_file::write(&records, &state).unwrap();
    let banner = serde_json::to_value(view(&record)).unwrap();
    assert_eq!(banner["format"], 1);
    assert_eq!(
        banner["ai_unavailable"],
        json!({"reason":"limit_reached","detail":"<b>limit</b>",
               "since":"2026-12-22T14:05:09Z","exits_keep_working":true})
    );
    let html = page("<section id=\"ai-unavailable\" role=\"status\">");
    assert!(html.contains("AI unavailable"), "{html}");
    assert!(html.contains("&lt;b&gt;limit&lt;/b&gt;"), "{html}");

    std::fs::write(records.join("ai_availability.json"), "{").unwrap();
    assert_eq!(
        serde_json::to_value(view(&record)).unwrap()["ai_unavailable"],
        json!({"reason":"unknown","detail":"the availability file could not be read",
               "since":null,"exits_keep_working":true})
    );
    page("AI availability unknown");

    let mut stopped = record.clone();
    stopped.state = InstanceState::Stopped;
    assert_eq!(view(&stopped).ai_unavailable, None);
}

#[test]
fn the_script_updates_and_removes_the_banner() {
    let script = include_str!("../src/dashboard/assets/app.js");
    for needle in [
        "ai-unavailable",
        "state.ai_unavailable",
        "AI availability unknown",
    ] {
        assert!(script.contains(needle), "{needle}");
    }
}

#[test]
fn the_status_helpers_leave_output_alone_when_there_is_nothing_to_say() {
    let text = "Instance x\nStarted:   now\n";
    assert_eq!(output::with_ai_text(text, None), text);
}

// ---- the writer task (§2) -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_running_instance_writes_each_change_beside_its_trail() {
    let home = tempfile::tempdir().unwrap();
    let t0 = datetime!(2026-12-20 16:00:00 UTC);
    let clock = Arc::new(ManualClock::new(t0));
    let pair: Pair = "BTC/USDT".parse().unwrap();
    let exchange = FakeExchange::new(clock.clone());
    exchange.add_pair(&pair, true);
    exchange.set_rules(test_rules());
    exchange.set_history(
        &pair,
        Interval::H1,
        (-100..=0)
            .map(|h| {
                let open = t0 + time::Duration::hours(h - 1);
                Candle::new(RawCandle {
                    interval: Interval::H1,
                    open_time: open,
                    close_time: open + time::Duration::hours(1),
                    open: 1000.into(),
                    high: 1001.into(),
                    low: 999.into(),
                    close: 1000.into(),
                    volume: 10.into(),
                    closed: true,
                })
                .unwrap()
            })
            .collect(),
    );
    let fake = Arc::new(ScriptedProvider::new());
    let gateway = Arc::new(Gateway::new(
        fake.clone(),
        clock.clone(),
        GatewayConfig::default(),
    ));
    let deps = Deps {
        paths: Paths::from_home(home.path()),
        clock: clock.clone(),
        ids: Arc::new(SequenceIdGenerator::new()),
        startup_pause: None,
        market_load_timeout: instance::MARKET_LOAD_TIMEOUT,
        agents: Some(AgentTeam {
            gateway: gateway.clone(),
            news: Arc::new(NoNews),
        }),
    };
    let config = ResolvedConfig::with_defaults(pair, Interval::H1);
    let started = instance::start(&deps, Arc::new(exchange), &config, None)
        .await
        .unwrap();
    let records = started.records_dir(&deps.paths);
    assert!(ai_availability_file::read(&records).unwrap().is_none());
    for (step, available) in [
        (Step::Rejected(429), false),
        (Step::respond(json!({})), true),
    ] {
        fake.push(AgentRole::MarketAnalyst, step);
        gateway
            .invoke(
                AgentRole::MarketAnalyst,
                1,
                t0 + Duration::from_secs(600),
                "{}",
                parts(),
            )
            .await;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while ai_availability_file::read(&records)
            .unwrap()
            .is_none_or(|s| s.available != available)
        {
            assert!(std::time::Instant::now() < until, "not written");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(started.snapshot().state, InstanceState::Running);
    }
    started.stop(StopCause::Operator).await.unwrap();
}
