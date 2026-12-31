//! US4 (012): resuming after the 30-day AI spend halt (QS15, QS17). Needs an acknowledgement and
//! an unexpired token; recorded before it clears; clears only that halt; a second screen finds it
//! already cleared; nothing is inferred from agent text. Hermetic: loopback only, manual clock.
mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration as StdDuration;

use actrader::approval::threshold::TokenSource;
use actrader::control::consequence::resume_ai_spend_text;
use actrader::control::request::{ControlAction, KillChoice, Origin, Outcome};
use actrader::control::validate::AiSpendHaltFacts;
use actrader::dashboard::control::{AiSpendResumeView, ControlRoutes, describe};
use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::domain::state::InstanceState;
use actrader::market::driver::SharedMarket;
use common::approval::DashboardClient;
use common::control::{DeskRig, open_position};
use common::dashboard::{FixedSecret, Fixture, paper_file};
use common::execution::ExecRig;
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// Tokens `t1`, `t2`, ... so a test can name them.
struct CountingTokens(AtomicU32);

impl TokenSource for CountingTokens {
    fn next_token(&self) -> String {
        format!("t{}", self.0.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

struct Served {
    rig: DeskRig,
    client: DashboardClient,
    _fixture: Fixture,
}

fn body(response: &common::Response) -> Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
}

async fn serve() -> Served {
    let controls = true;
    let text: Option<Arc<dyn Fn() -> String + Send + Sync>> = None;
    let exec = ExecRig::start();
    open_position(&exec).await;
    let rig = DeskRig::start(exec, 0);
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let record = actrader::store::read_record(
        &fixture
            .paths
            .record_file(&fixture.id.parse().expect("instance id")),
    )
    .expect("record");
    let market: SharedMarket = Arc::new(RwLock::new(None));
    let (source, _task) = actrader::dashboard::source::live(
        Arc::new(RwLock::new(record)),
        market,
        Arc::default(),
        fixture.records_dir(),
        rig.rig.harness.clock.clone(),
        actrader::dashboard::activity::ActivityLog::new(),
    );
    // The desk of the rig answers the routes' requests.
    let desk = rig.desk.clone();
    let mut routes = ControlRoutes::new(
        desk,
        Arc::new(CountingTokens(AtomicU32::new(0))),
        rig.rig.harness.ids.clone(),
        rig.rig.harness.clock.clone(),
    );
    let _ = text;
    let env = rig.env.clone();
    let shown = rig.env.clone();
    // What the dialog shows is read from the Instance's own figures, as the Instance does.
    routes = routes.with_text(Arc::new(move |action| match action {
        ControlAction::ResumeAiSpend { .. } => match shown.ai_spend_halt.lock().unwrap().as_ref() {
            Some(facts) => resume_ai_spend_text(facts, "USDT"),
            None => describe(action),
        },
        other => describe(other),
    }));
    routes.set_ai_spend_resume(Arc::new(move || {
        env.ai_spend_halt
            .lock()
            .unwrap()
            .clone()
            .map(|facts| AiSpendResumeView {
                text: resume_ai_spend_text(&facts, "USDT"),
                rolling_30d: facts.rolling_30d,
                pct: facts.pct,
                allocation: facts.allocation,
                above: facts.above,
            })
    }));
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router_with_control(
        source,
        Guard::new(addr.port(), secret),
        controls.then_some(routes),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Served {
        rig,
        client: DashboardClient::new(addr, hex),
        _fixture: fixture,
    }
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// 51 of 1,000: 5.1 %, above the 5 % limit.
fn halt_facts() -> AiSpendHaltFacts {
    AiSpendHaltFacts {
        rolling_30d: dec("51"),
        pct: dec("5.1"),
        allocation: dec("1000"),
        threshold_pct: 5,
        above: true,
    }
}

async fn preview(served: &Served, params: &Value) -> common::Response {
    served
        .client
        .post("/api/control/resume_ai_spend/preview", params)
        .await
}

async fn act(served: &Served, token: &str, params: &Value) -> common::Response {
    let mut sent = params.clone();
    sent["confirm_token"] = json!(token);
    served
        .client
        .post("/api/control/resume_ai_spend", &sent)
        .await
}

fn actions(served: &Served) -> Vec<Value> {
    served
        .rig
        .trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .map(|(_, entry)| entry)
        .collect()
}

fn token_of(response: &common::Response) -> String {
    body(response)["confirm_token"].as_str().unwrap().to_owned()
}

fn acknowledged() -> Value {
    json!({ "acknowledged": true })
}

#[tokio::test(start_paused = true)]
async fn the_preview_is_a_409_while_no_spend_halt_is_active() {
    let served = serve().await;
    let response = preview(&served, &acknowledged()).await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(body(&response)["error"], "no_ai_spend_halt");
    assert!(actions(&served).is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_preview_states_the_spend_the_limit_the_allocation_and_the_retrip_rule() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let shown = preview(&served, &acknowledged()).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let shown = body(&shown);
    let text = shown["text"].as_str().unwrap();
    for part in [
        "51 USDT",
        "5.1 %",
        "1000 USDT",
        "above the 5 % limit",
        "again only after",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(shown["figures"]["above"], true);
    assert_eq!(shown["figures"]["threshold_pct"], "5");
}

#[tokio::test(start_paused = true)]
async fn qs15_a_resume_without_acknowledgement_changes_nothing() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let params = json!({ "acknowledged": false });
    let token = token_of(&preview(&served, &params).await);
    let answer = act(&served, &token, &params).await;
    assert_eq!(body(&answer)["outcome"], "refused", "{}", answer.body);
    assert_eq!(served.rig.env.ai_spend_resumed.load(Ordering::SeqCst), 0);
    assert!(served.rig.env.ai_spend_halt.lock().unwrap().is_some());
    assert!(actions(&served).is_empty(), "not an Operator Action");
}

#[tokio::test(start_paused = true)]
async fn qs15_an_acknowledged_resume_is_recorded_with_the_text_shown_and_then_clears() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let shown = preview(&served, &acknowledged()).await;
    let text = body(&shown)["text"].as_str().unwrap().to_owned();
    let token = token_of(&shown);
    let answer = act(&served, &token, &acknowledged()).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(body(&answer)["outcome"], "done");
    assert_eq!(served.rig.env.ai_spend_resumed.load(Ordering::SeqCst), 1);
    let recorded = actions(&served);
    assert_eq!(recorded.len(), 1);
    let entry = &recorded[0];
    assert_eq!(entry["action_type"], "resume_ai_spend");
    assert_eq!(entry["v"], 3);
    assert_eq!(entry["origin"]["kind"], "dashboard");
    let body = &entry["ai_spend"];
    assert_eq!(body["type"], "resume");
    assert_eq!(body["acknowledged"], true);
    assert_eq!(body["shown_text"], text.as_str());
    assert_eq!(body["rolling_30d"], "51");
    assert_eq!(body["pct"], "5.1");
    assert_eq!(body["threshold"], "5");
    assert_eq!(body["allocation"], "1000");
    assert_eq!(body["above"], true);
}

#[tokio::test(start_paused = true)]
async fn a_token_older_than_five_minutes_or_a_session_less_request_changes_nothing() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let token = token_of(&preview(&served, &acknowledged()).await);
    served
        .rig
        .rig
        .harness
        .clock
        .advance(StdDuration::from_secs(5 * 60 + 1));
    let late = act(&served, &token, &acknowledged()).await;
    assert_eq!(late.status, 409, "{}", late.body);
    assert_eq!(body(&late)["error"], "confirmation_required");
    // A made-up token is no better.
    let bad = act(&served, "not-a-token", &acknowledged()).await;
    assert_eq!(bad.status, 409);
    // The guard refuses a request that does not carry the session.
    let headers: Vec<(String, String)> = served
        .client
        .headers()
        .into_iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("x-actrader-session"))
        .collect();
    let refused = served
        .client
        .post_with("/api/control/resume_ai_spend", &acknowledged(), headers)
        .await;
    assert_eq!(refused.status, 403);
    assert_eq!(served.rig.env.ai_spend_resumed.load(Ordering::SeqCst), 0);
    assert!(actions(&served).is_empty());
}

#[tokio::test(start_paused = true)]
async fn qs15_a_second_screen_finds_the_halt_already_cleared() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let first = token_of(&preview(&served, &acknowledged()).await);
    let second = token_of(&preview(&served, &acknowledged()).await);
    assert_eq!(
        body(&act(&served, &first, &acknowledged()).await)["outcome"],
        "done"
    );
    let again = act(&served, &second, &acknowledged()).await;
    let again = body(&again);
    assert_eq!(again["outcome"], "no_change", "{again}");
    assert_eq!(
        served.rig.env.ai_spend_resumed.load(Ordering::SeqCst),
        1,
        "cleared once"
    );
}

#[tokio::test(start_paused = true)]
async fn the_command_line_cannot_resume_the_spend_halt() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let mut request = served
        .rig
        .request(ControlAction::ResumeAiSpend { acknowledged: true });
    request.origin = Origin::CommandLine;
    let answer = served.rig.submit(request).await;
    assert_eq!(answer.outcome, Outcome::Refused);
    assert_eq!(served.rig.env.ai_spend_resumed.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn qs17_the_kill_resume_leaves_the_spend_halt_and_the_spend_resume_leaves_the_kill() {
    let served = serve().await;
    *served.rig.env.ai_spend_halt.lock().unwrap() = Some(halt_facts());
    let rig = &served.rig;
    rig.submit(rig.request(ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }))
    .await;
    // Resuming from Killed lands in Halted: the spend halt is still in force.
    let resumed = rig
        .submit(rig.request(ControlAction::ResumeKilled { acknowledged: true }))
        .await;
    assert_eq!(resumed.outcome, Outcome::Done, "{resumed:?}");
    assert_eq!(resumed.status.state, InstanceState::Halted);
    assert!(rig.env.ai_spend_halt.lock().unwrap().is_some());
    // The reverse: kill again, then resume the spend halt: the Instance stays Killed.
    rig.env.drawdown_halt.store(false, Ordering::SeqCst);
    rig.submit(rig.request(ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }))
    .await;
    let spend = rig
        .submit(rig.request(ControlAction::ResumeAiSpend { acknowledged: true }))
        .await;
    assert_eq!(spend.outcome, Outcome::Done, "{spend:?}");
    assert_eq!(
        spend.status.state,
        InstanceState::Killed,
        "the kill is untouched"
    );
    assert!(rig.env.ai_spend_halt.lock().unwrap().is_none());
}
