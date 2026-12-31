//! The guarded control routes (feature 010, contracts/dashboard-control-http.md): for each of the
//! six actions, `POST /api/control/<action>/preview` restates the effect and issues a single-use
//! confirm token, and `POST /api/control/<action>` carries the control out only with that token.
//!
//! The token (from the injected 009 [`TokenSource`]) lives five minutes on the injected clock and
//! is bound to the action, its parameters and the text shown; any difference is `409` and the token
//! is spent. A guard refusal (`403`) never gets here and is not an Operator Action. Everything
//! else about a control is decided by the control desk; here a refusal is a `200` answer.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{App, api_error, reply};
use crate::approval::threshold::{RAISE_TOKEN_VALIDITY, TokenSource};
use crate::audit::operator_action::{RecoveryAction, RecoveryActionEntry};
use crate::clock::{Clock, format_rfc3339};
use crate::control::desk::DeskHandle;
use crate::control::request::{
    CONTROL_REQUEST_FORMAT, ControlAction, ControlRequest, KillChoice, Origin, PeakFlag,
};
use crate::execution::task::SharedTrail;
use crate::ids::IdGenerator;

/// How long a confirm token stays valid.
pub const CONFIRM_TOKEN_TTL: Duration = Duration::minutes(5);

/// The actions the routes serve, as they appear in the path.
pub const ACTIONS: [&str; 6] = [
    "kill",
    "resume",
    "close",
    "cancel-entry",
    "tighten-stop",
    "request-cycle",
];

/// What a route restates to the Operator for `action`; the Instance supplies one that reads the
/// current figures, so a text that changed between preview and confirm is caught.
pub type TextFn = Arc<dyn Fn(&ControlAction) -> String + Send + Sync>;

/// The same, for a text that reads the Instance's current figures asynchronously (the resume from
/// Killed restates the position, the open orders and the limits in force).
pub type LiveTextFn =
    Arc<dyn Fn(ControlAction) -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>;

/// What the resume dialog of the 30-day AI spend halt shows now, read from the Instance; `None`
/// while no `ai-spend-30-day` halt is active (feature 012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSpendResumeView {
    pub text: String,
    pub rolling_30d: Decimal,
    pub pct: Decimal,
    pub allocation: Decimal,
    pub above: bool,
}

/// Reads the [`AiSpendResumeView`].
pub type AiSpendResumeFn = Arc<dyn Fn() -> Option<AiSpendResumeView> + Send + Sync>;

/// What the confirm step is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Issued {
    action: String,
    parameters: Value,
    text: String,
    expires_at: OffsetDateTime,
}

/// What a settings confirmation token is bound to (feature 011, R8): the setting, the value in
/// force and the new value the Operator was shown, and the form's one-time id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsToken {
    pub key: String,
    pub in_force: Decimal,
    pub new: Decimal,
    pub request_id: Uuid,
    pub text: String,
    pub figures_used: Vec<(String, String)>,
    pub expires_at: OffsetDateTime,
}

/// Everything the control routes need beyond the dashboard source.
#[derive(Clone)]
pub struct ControlRoutes {
    desk: DeskHandle,
    tokens: Arc<dyn TokenSource>,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    text: TextFn,
    live_text: Arc<OnceLock<LiveTextFn>>,
    ai_spend_resume: Arc<OnceLock<AiSpendResumeFn>>,
    issued: Arc<Mutex<HashMap<String, Issued>>>,
    setting_tokens: Arc<Mutex<HashMap<String, SettingsToken>>>,
    /// The Instance's trail writer, for the recovery actions the dashboard records (feature 014).
    recovery_trail: Arc<OnceLock<SharedTrail>>,
}

impl ControlRoutes {
    pub fn new(
        desk: DeskHandle,
        tokens: Arc<dyn TokenSource>,
        ids: Arc<dyn IdGenerator>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            desk,
            tokens,
            ids,
            clock,
            text: Arc::new(describe),
            live_text: Arc::default(),
            ai_spend_resume: Arc::default(),
            issued: Arc::default(),
            setting_tokens: Arc::default(),
            recovery_trail: Arc::default(),
        }
    }

    /// Give the recovery routes the Instance's trail writer, once it is open. Set once, through
    /// any clone; until then `POST /instances/{id}/recovery/dismiss` answers 409.
    pub fn set_recovery_trail(&self, trail: SharedTrail) {
        let _ = self.recovery_trail.set(trail);
    }

    /// The control desk the settings routes talk to.
    pub fn desk(&self) -> &DeskHandle {
        &self.desk
    }

    /// The injected clock and id generator the routes draw from.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub fn ids(&self) -> &Arc<dyn IdGenerator> {
        &self.ids
    }

    /// Issue a confirmation token for a loosening; valid [`RAISE_TOKEN_VALIDITY`] on the injected
    /// clock and bound to what it names.
    pub fn issue_setting_token(
        &self,
        key: &str,
        in_force: Decimal,
        new: Decimal,
        request_id: Uuid,
        text: String,
        figures_used: Vec<(String, String)>,
    ) -> (String, OffsetDateTime) {
        let token = self.tokens.next_token();
        let expires_at = self.clock.now() + RAISE_TOKEN_VALIDITY;
        self.setting_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                token.clone(),
                SettingsToken {
                    key: key.to_owned(),
                    in_force,
                    new,
                    request_id,
                    text,
                    figures_used,
                    expires_at,
                },
            );
        (token, expires_at)
    }

    /// Spend `token`: single use whatever happens next. `Err` says why it does not count — it is
    /// unknown or spent, it expired, or it was issued for another setting, value or form.
    pub fn take_setting_token(
        &self,
        token: &str,
        key: &str,
        new: Decimal,
        request_id: Uuid,
    ) -> Result<SettingsToken, &'static str> {
        let issued = self
            .setting_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)
            .ok_or("it is unknown or was already used")?;
        if self.clock.now() >= issued.expires_at {
            return Err("it expired");
        }
        if issued.key != key || issued.new != new || issued.request_id != request_id {
            return Err("the setting, its value or the form changed since it was shown");
        }
        Ok(issued)
    }

    /// Settings events for the SSE stream.
    pub fn settings_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<crate::control::desk::SettingsEvent> {
        self.desk.settings_events()
    }

    /// Restate with `text` instead of the plain description.
    #[must_use]
    pub fn with_text(mut self, text: TextFn) -> Self {
        self.text = text;
        self
    }

    /// Restate with `text` once the Instance can read its own figures. The routes are built before
    /// the Instance's desk exists, so this is set later, once, through any clone.
    pub fn set_live_text(&self, text: LiveTextFn) {
        let _ = self.live_text.set(text);
    }

    /// Say what the resume dialog of the 30-day AI spend halt shows, once the Instance can read
    /// its own figures. Set once, through any clone.
    pub fn set_ai_spend_resume(&self, view: AiSpendResumeFn) {
        let _ = self.ai_spend_resume.set(view);
    }

    /// What the Operator is shown for `action` now.
    async fn text_of(&self, action: &ControlAction) -> String {
        match self.live_text.get() {
            Some(live) => live(action.clone()).await,
            None => (self.text)(action),
        }
    }
}

/// The plain restatement used when nothing richer is supplied.
pub fn describe(action: &ControlAction) -> String {
    match action {
        ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        } => "Stops the Instance trading and keeps any open position with its stop and target."
            .to_owned(),
        ControlAction::Kill {
            choice: KillChoice::Flatten,
        } => "Stops the Instance trading and sells any open position at market.".to_owned(),
        ControlAction::ResumeKilled { .. } => "Lets the Killed Instance trade again.".to_owned(),
        ControlAction::ResumeDrawdown { peak, .. } => match peak {
            PeakFlag::ResetPeak => {
                "Resumes after the drawdown halt and starts tracking the peak from now.".to_owned()
            }
            PeakFlag::KeepPeak => {
                "Resumes after the drawdown halt and keeps the old peak.".to_owned()
            }
        },
        ControlAction::ClosePosition => "Sells the whole position at market.".to_owned(),
        ControlAction::CancelEntry { .. } => "Cancels the resting entry order.".to_owned(),
        ControlAction::TightenStop { new_stop } => {
            format!("Moves the stop up to {new_stop}.")
        }
        ControlAction::RequestCycle => "Starts a decision cycle now.".to_owned(),
        ControlAction::Reconcile => {
            "Re-runs reconciliation; a consistent result clears the unsure halt.".to_owned()
        }
        ControlAction::ResumeAiSpend { .. } => {
            "Resumes entries after the 30-day AI spend halt.".to_owned()
        }
        ControlAction::ConfigProfileDelete { name } => {
            format!("Deletes the Configuration Profile {name}.")
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KillParams {
    choice: KillChoice,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ResumeParams {
    Killed,
    Drawdown { peak: PeakFlag },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ResumeAiSpendParams {
    #[serde(default)]
    acknowledged: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelParams {
    order_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TightenParams {
    new_stop: String,
}

fn bad_request(what: &str, next: &str) -> Response {
    api_error(
        StatusCode::BAD_REQUEST,
        "invalid_body",
        what,
        "Nothing was recorded.",
        next,
        json!({}),
    )
}

/// The action named by the path and its parameters, or the `400`/`404` to answer with.
#[allow(clippy::result_large_err)]
fn action_of(name: &str, parameters: &Value) -> Result<ControlAction, Response> {
    let malformed = |error: serde_json::Error| {
        bad_request(
            &format!("The request is not valid: {error}."),
            "Use the controls on the Instance page.",
        )
    };
    match name {
        "kill" => serde_json::from_value::<KillParams>(parameters.clone())
            .map(|p| ControlAction::Kill { choice: p.choice })
            .map_err(malformed),
        "resume" => serde_json::from_value::<ResumeParams>(parameters.clone())
            .map(|p| match p {
                ResumeParams::Killed => ControlAction::ResumeKilled { acknowledged: true },
                ResumeParams::Drawdown { peak } => ControlAction::ResumeDrawdown {
                    peak,
                    acknowledged: true,
                },
            })
            .map_err(malformed),
        "resume_ai_spend" => serde_json::from_value::<ResumeAiSpendParams>(parameters.clone())
            .map(|p| ControlAction::ResumeAiSpend {
                acknowledged: p.acknowledged,
            })
            .map_err(malformed),
        "close" => serde_json::from_value::<NoParams>(parameters.clone())
            .map(|_| ControlAction::ClosePosition)
            .map_err(malformed),
        "request-cycle" => serde_json::from_value::<NoParams>(parameters.clone())
            .map(|_| ControlAction::RequestCycle)
            .map_err(malformed),
        "cancel-entry" => serde_json::from_value::<CancelParams>(parameters.clone())
            .map(|p| ControlAction::CancelEntry {
                order_id: p.order_id,
            })
            .map_err(malformed),
        "tighten-stop" => {
            let params: TightenParams =
                serde_json::from_value(parameters.clone()).map_err(malformed)?;
            let new_stop: Decimal = params.new_stop.parse().map_err(|_| {
                bad_request(
                    "The new stop is not a number.",
                    "Enter a price such as 95.00.",
                )
            })?;
            Ok(ControlAction::TightenStop { new_stop })
        }
        _ => Err(api_error(
            StatusCode::NOT_FOUND,
            "unknown_action",
            &format!("There is no control called {name}."),
            "Nothing was recorded.",
            "Use the controls on the Instance page.",
            json!({}),
        )),
    }
}

/// The routes behind a live Instance with a desk; `503` otherwise (a reopened dashboard has no
/// controls).
#[allow(clippy::result_large_err)]
fn available(app: &App) -> Result<&ControlRoutes, Response> {
    match (&app.control, app.source.is_live()) {
        (Some(control), true) => Ok(control),
        _ => Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "controls_unavailable",
            "This dashboard shows a stopped Instance, so it has no controls.",
            "Nothing was recorded.",
            "Start the Instance again with `actrader start` to act on it.",
            json!({}),
        )),
    }
}

fn parse_object(body: &Bytes) -> Result<serde_json::Map<String, Value>, Response> {
    let text: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body
    };
    match serde_json::from_slice::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(bad_request(
            "The request body is not a JSON object.",
            "Use the controls on the Instance page.",
        )),
    }
}

/// `POST /api/control/{action}/preview`.
pub(super) async fn preview(
    State(app): State<App>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let control = match available(&app) {
        Ok(control) => control,
        Err(refusal) => return refusal,
    };
    let parameters = match parse_object(&body) {
        Ok(map) => Value::Object(map),
        Err(refusal) => return refusal,
    };
    let action = match action_of(&name, &parameters) {
        Ok(action) => action,
        Err(refusal) => return refusal,
    };
    let mut figures = json!({});
    let text = if matches!(action, ControlAction::ResumeAiSpend { .. }) {
        // Nothing to resume while the halt is not active (a second screen, or already cleared).
        let Some(view) = control.ai_spend_resume.get().and_then(|view| view()) else {
            return api_error(
                StatusCode::CONFLICT,
                "no_ai_spend_halt",
                "No 30-day AI spend halt is active; it may already have been cleared.",
                "Nothing was recorded.",
                "Reload the page to see the current state.",
                json!({}),
            );
        };
        figures = json!({
            "rolling_30d": view.rolling_30d.normalize().to_string(),
            "pct": view.pct.normalize().to_string(),
            "threshold_pct": crate::spend::HALT_PCT.to_string(),
            "allocation": view.allocation.normalize().to_string(),
            "above": view.above,
        });
        control.text_of(&action).await
    } else {
        control.text_of(&action).await
    };
    let token = control.tokens.next_token();
    let issued = Issued {
        action: name,
        parameters,
        text: text.clone(),
        expires_at: control.clock.now() + CONFIRM_TOKEN_TTL,
    };
    control
        .issued
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token.clone(), issued);
    let stale_warning = !app.source.market_view().is_some_and(|view| view.current);
    reply(
        StatusCode::OK,
        "application/json",
        json!({
            "confirm_token": token,
            "text": text,
            "figures": figures,
            "stale_warning": stale_warning,
        })
        .to_string(),
    )
}

fn token_refused(why: &str) -> Response {
    api_error(
        StatusCode::CONFLICT,
        "confirmation_required",
        &format!("The confirmation is not valid: {why}."),
        "Nothing was recorded.",
        "Open the control again and read the text before confirming.",
        json!({}),
    )
}

/// `POST /api/control/{action}`: `{ "confirm_token": "...", ...parameters }`.
pub(super) async fn act(State(app): State<App>, Path(name): Path<String>, body: Bytes) -> Response {
    let control = match available(&app) {
        Ok(control) => control,
        Err(refusal) => return refusal,
    };
    let mut map = match parse_object(&body) {
        Ok(map) => map,
        Err(refusal) => return refusal,
    };
    let token = match map.remove("confirm_token") {
        Some(Value::String(token)) => token,
        Some(_) => {
            return bad_request(
                "The confirmation token is not text.",
                "Open the control again.",
            );
        }
        None => return token_refused("none was sent"),
    };
    let parameters = Value::Object(map);
    let action = match action_of(&name, &parameters) {
        Ok(action) => action,
        Err(refusal) => return refusal,
    };
    // Single use: the token is spent whatever happens next.
    let issued = control
        .issued
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
    let Some(issued) = issued else {
        return token_refused("it is unknown or was already used");
    };
    let now = control.clock.now();
    if now > issued.expires_at {
        return token_refused("it expired");
    }
    let text = control.text_of(&action).await;
    // A resume whose halt is already cleared (a second screen) goes to the desk, which answers
    // that it was cleared; the text the Operator read no longer exists to be compared.
    let already_cleared = matches!(action, ControlAction::ResumeAiSpend { .. })
        && control
            .ai_spend_resume
            .get()
            .is_some_and(|view| view().is_none());
    if issued.action != name
        || issued.parameters != parameters
        || (issued.text != text && !already_cleared)
    {
        return token_refused("the action, its parameters or the text changed since it was shown");
    }
    let request = ControlRequest {
        format: CONTROL_REQUEST_FORMAT,
        request_id: *control.ids.next_id().as_uuid(),
        origin: Origin::dashboard(app.session_id.to_string()),
        requested_at: now,
        action,
        confirmation_text: text,
        confirmed: true,
    };
    match control.desk.submit(request).await {
        Some(answer) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::to_string(&answer).unwrap_or_else(|_| "{}".to_owned()),
        ),
        None => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "controls_unavailable",
            "The Instance is not taking controls any more.",
            "Nothing was recorded.",
            "Check `actrader status`.",
            json!({ "at": format_rfc3339(now) }),
        ),
    }
}

/// `summary_id` of a form body (`summary_id=<id>&csrf=...`) or, failing that, of the query.
fn summary_id_of(body: &Bytes, query: &HashMap<String, String>) -> Option<String> {
    String::from_utf8_lossy(body)
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == "summary_id")
        .map(|(_, value)| value.to_owned())
        .or_else(|| query.get("summary_id").cloned())
        .filter(|id| !id.is_empty())
}

/// `POST /instances/{id}/reconcile` (contracts/dashboard-recovery-http.md): re-run reconciliation
/// through the control desk, as the Operator Action `rerun_reconciliation`. The guard has already
/// refused a request without the session token (`403`). `303` back to the page once the desk has
/// answered (the panel shows the result); `409` with the three-part text when the Instance is not
/// running here.
pub(super) async fn reconcile_instance(
    State(app): State<App>,
    Path(instance_id): Path<String>,
) -> Response {
    let record = app.source.record();
    if instance_id != record.id.to_string() {
        return api_error(
            StatusCode::NOT_FOUND,
            "unknown_instance",
            "This dashboard does not show that Instance.",
            "Nothing was changed.",
            "Open the dashboard of the Instance you mean.",
            json!({}),
        );
    }
    if !app.source.is_live() {
        return super::read_only();
    }
    let Some(control) = app.control.as_ref() else {
        return super::not_running();
    };
    let now = control.clock.now();
    let request = ControlRequest {
        format: CONTROL_REQUEST_FORMAT,
        request_id: *control.ids.next_id().as_uuid(),
        origin: Origin::dashboard(app.session_id.to_string()),
        requested_at: now,
        action: ControlAction::Reconcile,
        confirmation_text: describe(&ControlAction::Reconcile),
        confirmed: true,
    };
    // The desk answers when the check is done; the page shows the result when it is reloaded.
    let desk = control.desk.clone();
    tokio::spawn(async move {
        let _ = desk.submit(request).await;
    });
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/"));
    response
}

/// `POST /instances/{id}/recovery/dismiss` (contracts/dashboard-recovery-http.md): the Operator
/// dismisses the newest Recovery Summary. The guard has already refused a request without the
/// session token (`403`). `303` when the dismissal is recorded (as the Operator Action
/// `dismiss_recovery_summary`, before the panel is hidden); `409` when the Instance is not running
/// here, when `summary_id` is not the newest summary, or when the summary has an unresolved part.
pub(super) async fn dismiss_recovery(
    State(app): State<App>,
    Path(instance_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let record = app.source.record();
    if instance_id != record.id.to_string() {
        return api_error(
            StatusCode::NOT_FOUND,
            "unknown_instance",
            "This dashboard does not show that Instance.",
            "Nothing was changed.",
            "Open the dashboard of the Instance you mean.",
            json!({}),
        );
    }
    if !app.source.is_live() {
        return super::read_only();
    }
    let Some((routes, trail)) = app
        .control
        .as_ref()
        .and_then(|routes| Some((routes, routes.recovery_trail.get()?)))
    else {
        return super::not_running();
    };
    let conflict = |what: &str| {
        api_error(
            StatusCode::CONFLICT,
            "recovery_summary_not_dismissable",
            what,
            "Nothing was changed.",
            "Reload the page; the summary stays until it is resolved or replaced.",
            json!({}),
        )
    };
    let Some(summary_id) = summary_id_of(&body, &query) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "The request names no summary_id.",
            "Nothing was changed.",
            "Send the summary_id shown on the page.",
            json!({}),
        );
    };
    let view = super::recovery_view::RecoveryView::read(super::records_dir_of(&app.source));
    let Some(latest) = view
        .summary()
        .filter(|s| s.summary_id.to_string() == summary_id)
    else {
        return conflict("That is not the latest Recovery Summary.");
    };
    let unresolved = view.unresolved();
    if !unresolved.is_empty() {
        return conflict(&format!(
            "This summary has an unresolved part ({}); it stays until it is resolved.",
            unresolved.join("; ")
        ));
    }
    if !view.is_dismissed() {
        let ids = routes.ids();
        let entry = RecoveryActionEntry::new(
            ids.next_id(),
            record.id,
            *ids.next_id().as_uuid(),
            Origin::dashboard(app.session_id.to_string()),
            RecoveryAction::DismissRecoverySummary {
                summary_id: latest.summary_id,
            },
            routes.clock().now(),
        );
        let appended = trail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .append_recovery_action(&entry);
        if appended.is_err() {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "not_recorded",
                "The dismissal could not be recorded.",
                "Nothing was changed.",
                "Try again in a moment; if it keeps failing, check the Instance's records.",
                json!({}),
            );
        }
    }
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/"));
    response
}
