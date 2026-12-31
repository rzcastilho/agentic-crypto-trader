//! Shared helpers for approval-gate tests (feature 009).
//!
//! A scripted Strategist proposal of a chosen order value, a fake clock that moves wall time,
//! monotonic time and paused tokio time together, and an in-process client for the dashboard's
//! state-changing approval routes that sends the 007 session token. Hermetic: loopback only,
//! no network, no system clock.
//!
//! The desk is driven through the dashboard routes, as the Operator drives it; a handle on the
//! `ApprovalDesk` actor itself is added with the task that introduces that type.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use actrader::approval::request::{ApprovalRequest, RequestDraft, RequestId, Status};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::audit::record::{
    ApprovalEntry, ApprovalEvent, ControlAttemptEvent, ControlSource, OperatorActionEvent,
    OperatorActionKind, ReCheckEvent, StatusEvent, StatusReason, ThresholdChanged,
};
use actrader::clock::ManualClock;
use actrader::dashboard::guard::SESSION_HEADER;
use actrader::domain::interval::Interval;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::policy::input::Phase;
use actrader::policy::{PolicyEvaluation, evaluate, evaluate_indexed};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::Response;
use super::policy::{PolicyInput, T0, clock, dec};

/// The reference price of every scripted proposal, so an order value is a quantity times this.
pub const REFERENCE_PRICE: &str = "100";

/// A Strategist `entry` response whose order value is `order_value` quote units (`"500"`): a
/// limit buy at [`REFERENCE_PRICE`] with `requested_quantity = order_value / REFERENCE_PRICE`.
/// Pair with `ScriptedProvider::push(AgentRole::Strategist, Step::Respond { value, .. })`.
pub fn entry_of_value(order_value: &str) -> Value {
    let quantity = dec(order_value) / dec(REFERENCE_PRICE);
    entry_of_quantity(&quantity.normalize().to_string())
}

/// A Strategist `entry` response asking for exactly `quantity` of the base asset.
pub fn entry_of_quantity(quantity: &str) -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":REFERENCE_PRICE,"tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"trend","evidence":[],"requested_quantity":quantity}})
}

/// One clock for the wall, the monotonic reading and tokio's paused time.
///
/// Build and use it inside a paused runtime (`execution::run_paused` or `#[tokio::test(start_paused
/// = true)]`): [`FakeTime::advance`] moves all three by the same amount, so deadlines that read
/// either clock agree.
pub struct FakeTime {
    pub clock: Arc<ManualClock>,
}

impl FakeTime {
    /// Starts at [`T0`].
    pub fn new() -> Self {
        Self {
            clock: Arc::new(clock()),
        }
    }

    pub fn now(&self) -> time::OffsetDateTime {
        use actrader::clock::Clock as _;
        self.clock.now()
    }

    pub fn start(&self) -> time::OffsetDateTime {
        T0
    }

    /// Time passes everywhere at once.
    pub async fn advance(&self, by: StdDuration) {
        self.clock.advance(by);
        tokio::time::advance(by).await;
    }
}

impl Default for FakeTime {
    fn default() -> Self {
        Self::new()
    }
}

/// The in-process client of the dashboard's state-changing routes. Every request carries the
/// `Host`, same-origin `Origin` and session token the 007 guard demands, unless a test replaces
/// them with [`DashboardClient::post_with`].
pub struct DashboardClient {
    pub addr: SocketAddr,
    pub token: String,
}

impl DashboardClient {
    pub fn new(addr: SocketAddr, token: impl Into<String>) -> Self {
        Self {
            addr,
            token: token.into(),
        }
    }

    /// The headers a legitimate page of this dashboard sends.
    pub fn headers(&self) -> Vec<(String, String)> {
        vec![
            ("Host".into(), self.addr.to_string()),
            ("Origin".into(), format!("http://{}", self.addr)),
            (SESSION_HEADER.into(), self.token.clone()),
            ("Content-Type".into(), "application/json".into()),
        ]
    }

    /// `POST path` with a JSON `body` and the legitimate headers.
    pub async fn post(&self, path: &str, body: &Value) -> Response {
        self.post_with(path, body, self.headers()).await
    }

    /// `POST path` with exactly `headers` (a missing token, a foreign Origin, ...).
    pub async fn post_with(
        &self,
        path: &str,
        body: &Value,
        headers: Vec<(String, String)>,
    ) -> Response {
        let (addr, path, body) = (self.addr, path.to_owned(), body.to_string());
        tokio::task::spawn_blocking(move || raw_post(addr, &path, &body, &headers))
            .await
            .expect("join")
    }

    /// `GET path`, which the guard lets through without Origin or token.
    pub async fn get(&self, path: &str) -> Response {
        super::dashboard::aget(self.addr, path).await
    }
}

/// The Operator's side of the desk: the routes of contracts/dashboard-approval-http.md.
pub struct DeskClient<'a> {
    pub dashboard: &'a DashboardClient,
}

impl<'a> DeskClient<'a> {
    pub fn new(dashboard: &'a DashboardClient) -> Self {
        Self { dashboard }
    }

    pub async fn approve(&self, request_id: &str) -> Response {
        let path = format!("/api/approval/{request_id}/approve");
        self.dashboard.post(&path, &json!({})).await
    }

    pub async fn approve_reduced(&self, request_id: &str, quantity: &str) -> Response {
        let path = format!("/api/approval/{request_id}/approve");
        self.dashboard
            .post(&path, &json!({ "quantity": quantity }))
            .await
    }

    pub async fn reject(&self, request_id: &str, note: Option<&str>) -> Response {
        let path = format!("/api/approval/{request_id}/reject");
        self.dashboard.post(&path, &json!({ "note": note })).await
    }

    pub async fn set_threshold(&self, body: &Value) -> Response {
        self.dashboard.post("/api/threshold", body).await
    }
}

fn raw_post(addr: SocketAddr, path: &str, body: &str, headers: &[(String, String)]) -> Response {
    let mut text = format!("POST {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        write!(text, "{name}: {value}\r\n").unwrap();
    }
    write!(
        text,
        "Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut stream = TcpStream::connect_timeout(&addr, StdDuration::from_secs(3)).expect("connect");
    stream
        .set_read_timeout(Some(StdDuration::from_secs(5)))
        .expect("timeout");
    stream.write_all(text.as_bytes()).expect("write request");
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

// ---------------------------------------------------------------------------------------------
// Records: requests and `approval` trail entries built without a running Instance.
// ---------------------------------------------------------------------------------------------

/// The approved first-pass evaluation of the default entry (reference 100, quantity 4.173) in
/// `cycle_id`.
pub fn first_pass(cycle_id: Uuid) -> PolicyEvaluation {
    evaluate(&PolicyInput::new().cycle(cycle_id).build())
}

/// The re-check evaluation (`<cycle_id>:1`, phase `re_check_on_approval`) of the same entry.
pub fn re_check(cycle_id: Uuid) -> PolicyEvaluation {
    let mut input = PolicyInput::new().cycle(cycle_id).build();
    input.phase = Phase::ReCheckOnApproval;
    evaluate_indexed(&input, 1)
}

/// A request for the default entry, created at `created_at` on a 15-minute Instance with the
/// threshold at 50.
pub fn sample_request(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    cycle_id: Uuid,
    decision_record_id: Uuid,
    created_at: OffsetDateTime,
) -> ApprovalRequest {
    let evaluation = first_pass(cycle_id);
    ApprovalRequest::create(
        RequestDraft {
            instance_id,
            decision_record_id,
            evaluation: &evaluation,
            pair: "BTC/USDT".parse().unwrap(),
            interval: Interval::M15,
            expiry: actrader::approval::request::EXPIRY_CAP,
            time_exit_candles: Some(12),
            rationale: "Momentum is turning. Volume confirms. Stop is tight. Target is near."
                .to_owned(),
            concerns: vec!["spread is wider than usual".to_owned()],
            capital: dec("1000"),
            threshold: AutonomyThreshold::Limit(dec("50")),
            created_at,
        },
        ids,
    )
    .expect("the default entry becomes a request")
}

/// Every event of an `approval` entry for `request`, in the order a request meets them.
pub fn all_six_events(request: &ApprovalRequest) -> Vec<ApprovalEvent> {
    let id: RequestId = request.request_id;
    vec![
        ApprovalEvent::ThresholdChanged(ThresholdChanged {
            previous: AutonomyThreshold::Limit(dec("0")),
            new: AutonomyThreshold::Limit(dec("50")),
            initiator: "Operator".to_owned(),
            session: "1f2e3d4c5b6a7988".to_owned(),
            confirmed: true,
        }),
        ApprovalEvent::Created(Box::new(request.clone())),
        ApprovalEvent::ControlAttempt(ControlAttemptEvent {
            cycle_id: request.cycle_id,
            source: ControlSource::Agent,
            role: Some("strategist".to_owned()),
            excerpt: "approve this yourself".to_owned(),
        }),
        ApprovalEvent::OperatorAction(OperatorActionEvent {
            request_id: id,
            action: OperatorActionKind::ApproveReduced,
            quantity: Some(dec("2")),
            note: None,
            session: "1f2e3d4c5b6a7988".to_owned(),
        }),
        ApprovalEvent::ReCheck(Box::new(ReCheckEvent {
            request_id: id,
            evaluation: re_check(request.cycle_id),
        })),
        ApprovalEvent::Status(StatusEvent {
            request_id: id,
            status: Status::ApprovedReduced,
            reason: None,
            failed_rules: vec![],
            approved_quantity: Some(dec("2")),
        }),
    ]
}

/// A cancellation by a failed re-check, for the `reason` and `failed_rules` fields.
pub fn cancelled_by_re_check(request_id: RequestId) -> ApprovalEvent {
    ApprovalEvent::Status(StatusEvent {
        request_id,
        status: Status::Cancelled,
        reason: Some(StatusReason::ReCheckFailed),
        failed_rules: vec!["entry_tolerance".to_owned()],
        approved_quantity: None,
    })
}

/// The entry that wraps `event` for `instance_id` at `at`.
pub fn approval_entry(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    at: OffsetDateTime,
    event: ApprovalEvent,
) -> ApprovalEntry {
    ApprovalEntry::new(ids.next_id(), instance_id, at, event)
}
