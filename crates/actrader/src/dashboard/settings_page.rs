//! The settings page and its routes (feature 011, contracts/dashboard-settings-http.md):
//! `GET /settings`, `GET /api/settings`, `POST /api/settings/{key}/preview` and
//! `POST /api/settings/{key}`.
//!
//! Every `POST` has passed `guard.rs` before it gets here. A change is judged and recorded by the
//! control desk; here the text is read as the field's number (a malformed one is a form error
//! and records nothing), the answer is put into the contract's status table, and the page is
//! drawn from the settings the desk (or, for a stopped Instance, the lifecycle record and the
//! trail) holds. Account-level limits are not settings of this page: they answer `404` (FR-002).

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::control::ControlRoutes;
use super::html::{self, esc};
use super::source::DashboardSource;
use super::{App, api_error, glossary, html_reply, parse_body, reply};
use crate::agents::roles::{AgentRole, ModelTier};
use crate::agents::strategy_profiles::StrategyProfile;
use crate::clock::format_rfc3339;
use crate::config::ai::PriceKind;
use crate::config::limits::{self, ChangeKind, INSTANCE_KEYS, LimitKey, Unit};
use crate::config::settings::{SettingKey, SettingValue, SettingsSnapshot};
use crate::control::desk::settings_view;
use crate::control::request::{
    ChangeDirection, Origin, ProfileReply, SettingChange, SettingsOutcome, SettingsRefusal,
    SettingsView,
};
use crate::domain::interval::Interval;

/// History rows per page, newest first.
pub const HISTORY_PAGE: usize = 50;

/// What a limit controls, what moving it toward each bound does, and the rules that stay fixed
/// whatever its value (FR-004).
pub fn explanation(key: LimitKey) -> (&'static str, &'static [&'static str]) {
    match key {
        LimitKey::RiskPerTrade => (
            "The share of the Instance's capital one trade may lose if its stop is hit. Lower means smaller positions; higher means larger ones and bigger losses per trade.",
            &["every entry needs a stop", "stops can only be tightened"],
        ),
        LimitKey::PositionValueCap => (
            "The largest value one position may have, as a share of the Instance's capital. Lower keeps each position small; higher lets one trade use more of the capital.",
            &["the cap can only be lowered from its default"],
        ),
        LimitKey::MinRewardToRisk => (
            "The smallest ratio of possible gain to possible loss an entry must offer. Higher refuses more trades; lower accepts trades that pay less for the risk.",
            &[],
        ),
        LimitKey::LiquidityFraction => (
            "The largest share of the pair's recent traded volume one order may take. Lower keeps orders small against the market; higher lets an order move the price more.",
            &[],
        ),
        LimitKey::EntriesPerDay => (
            "How many entries the Instance may open in one UTC day. Lower means fewer trades; higher allows more.",
            &[],
        ),
        LimitKey::InstanceDailyLoss => (
            "How much of the Instance's capital it may lose in one UTC day before it stops trading until the next day. Lower stops sooner; higher tolerates a worse day.",
            &["a halt cannot be lifted by changing the limit"],
        ),
        LimitKey::InstanceDrawdown => (
            "How far the Instance's capital may fall from its peak before it stops trading until the Operator resumes it. Lower stops sooner; higher tolerates a deeper fall.",
            &["a halt cannot be lifted by changing the limit"],
        ),
        LimitKey::SpreadLimit => (
            "The widest gap between the best bid and ask at which an entry is still placed. Lower avoids thin markets; higher accepts them.",
            &[],
        ),
        LimitKey::PlacementWindow => (
            "How long the Instance waits for a protective stop to be confirmed after an entry fills. Shorter reacts sooner to a missing stop; longer waits more.",
            &["an unprotected position is always sold at market"],
        ),
        LimitKey::ApprovalExpiry => (
            "How long an entry waits for the Operator's approval before it lapses. It cannot be longer than the Instance's candle interval.",
            &[],
        ),
        _ => ("", &[]),
    }
}

fn unit_label(unit: Unit) -> &'static str {
    match unit {
        Unit::Percent => "%",
        Unit::Ratio => "",
        Unit::Seconds => "seconds",
        Unit::Minutes => "minutes",
        Unit::Count => "",
    }
}

/// The number part of a display value: `0.5%` → `0.5`, `60s` → `60`, `30m` → `30`.
fn number_of(display: &str) -> String {
    display.trim_end_matches(['%', 's', 'm']).to_owned()
}

fn plain(value: Decimal) -> String {
    value.normalize().to_string()
}

fn takes_effect(at: OffsetDateTime) -> String {
    format!("about {:02}:{:02} UTC", at.hour(), at.minute())
}

/// The settings page's data, read once for a request.
struct Page {
    controls: bool,
    view: SettingsView,
    interval: Interval,
    quote: String,
    context: Value,
    threshold: Value,
    page: usize,
}

/// Shown on the price rows only (feature 012, FR-005): amounts are in the quote asset.
pub const PRICE_CURRENCY_NOTE: &str =
    "prices in quote asset; convert if your provider bills in another currency";

impl Page {
    fn pages(&self) -> usize {
        self.view.history.len().div_ceil(HISTORY_PAGE).max(1)
    }

    fn row(&self, key: SettingKey) -> Option<&crate::config::settings::SnapshotRow> {
        let form = key.form_key();
        self.view.snapshot.in_force.iter().find(|r| r.key == form)
    }

    fn pending(&self, key: SettingKey) -> Option<Value> {
        let form = key.form_key();
        let pending = self.view.snapshot.pending.iter().find(|p| p.key == form)?;
        let at = self.view.snapshot.promote_at.as_deref().and_then(|t| {
            OffsetDateTime::parse(t, &time::format_description::well_known::Rfc3339).ok()
        });
        let mut body = json!({
            "value": match key {
                SettingKey::Limit(_) => number_of(&pending.value),
                _ => pending.value.clone(),
            },
            "changed_at": pending.changed_at,
            "takes_effect": at.map(takes_effect),
        });
        if !self.controls {
            body["never_took_effect"] = json!(true);
        }
        Some(body)
    }

    fn settings_json(&self) -> Vec<Value> {
        let mut rows = Vec::new();
        for key in INSTANCE_KEYS {
            let setting = SettingKey::Limit(key);
            let Some(row) = self.row(setting) else {
                continue;
            };
            let bounds = limits::bounds_for(key, self.interval);
            let spec = key.spec();
            let (text, fixed) = explanation(key);
            rows.push(json!({
                "key": spec.name, "label": spec.label, "unit": unit_label(spec.unit),
                "value": number_of(&row.value), "default": plain(bounds.default),
                "tightest": plain(bounds.tightest), "loosest": plain(bounds.loosest),
                "source": row.source, "source_label": row.source.label(),
                "pending": self.pending(setting),
                "explanation": text, "fixed_rules": fixed,
            }));
        }
        if let Some(row) = self.row(SettingKey::StrategyProfile) {
            let (name, version) = row.value.split_once('@').unwrap_or((&row.value, "1"));
            rows.push(json!({
                "key": "strategy_profile", "label": "strategy profile", "value": name,
                "version": version.parse::<u32>().unwrap_or(1),
                "default": "trend_following", "source": row.source,
                "source_label": row.source.label(),
                "pending": self.pending(SettingKey::StrategyProfile),
                "options": StrategyProfile::names(),
                "profiles": StrategyProfile::ALL.map(|p| {
                    let content = p.content();
                    json!({
                        "name": content.name, "label": content.label,
                        "version": content.version, "summary": content.summary,
                        "description": content.description,
                        "parameters": content.parameters,
                    })
                }),
                "open_position_note": "An open position keeps its stop and target; a new profile applies to the next entry decision only.",
                "explanation": "The style of trading the Strategist is asked to follow. It changes what the agents look for, never a limit.",
            }));
        }
        for role in AgentRole::ALL {
            let setting = SettingKey::Tier(role);
            let Some(row) = self.row(setting) else {
                continue;
            };
            rows.push(json!({
                "key": setting.form_key(), "label": format!("model tier, {}", role.as_str()),
                "value": row.value, "default": role.default_tier().as_str(),
                "options": ModelTier::ALL.map(ModelTier::as_str), "role_note": role_note(role),
                "source": row.source,
                "source_label": row.source.label(), "pending": self.pending(setting),
                "explanation": "The model tier this agent role runs on. Advanced costs more and may reason better; it never changes a limit.",
            }));
        }
        for tier in ModelTier::ALL {
            for kind in PriceKind::ALL {
                let setting = SettingKey::Price(tier, kind);
                let Some(row) = self.row(setting) else {
                    continue;
                };
                rows.push(json!({
                    "key": setting.form_key(),
                    "label": format!("{tier} tier price, {} per million units", kind.key()),
                    "value": row.value, "default": "unknown", "unit": self.quote,
                    "source": row.source, "source_label": row.source.label(),
                    "pending": self.pending(setting),
                    "currency_note": PRICE_CURRENCY_NOTE,
                    "explanation": format!(
                        "What the provider charges per million {} units of the {tier} tier. Without it, requests on this tier have an unknown cost and the daily cap cannot count them. {PRICE_CURRENCY_NOTE}.",
                        kind.key()
                    ),
                }));
            }
        }
        if let Some(row) = self.row(SettingKey::DailySpendCap) {
            let setting = SettingKey::DailySpendCap;
            rows.push(json!({
                "key": setting.form_key(), "label": "daily AI spend cap",
                "value": row.value, "default": "proposed from the interval",
                "unit": self.quote,
                "source": row.source, "source_label": row.source.label(),
                "pending": self.pending(setting),
                "explanation": DAILY_CAP_EXPLANATION,
            }));
        }
        // The 30-day thresholds are fixed rules, shown for what they are and never editable
        // (feature 012, FR-015): read-only, no form.
        rows.push(json!({
            "key": "ai.spend_30_day_thresholds",
            "label": "30-day AI spend thresholds",
            "value": format!(
                "warning above {} %, halt above {} % of the allocation",
                crate::spend::WARN_PCT, crate::spend::HALT_PCT
            ),
            "default": "fixed", "source": "fixed", "source_label": "fixed rule",
            "pending": Value::Null,
            "explanation": THIRTY_DAY_EXPLANATION,
        }));
        rows
    }

    fn history_json(&self) -> Value {
        let start = (self.page - 1) * HISTORY_PAGE;
        let entries: Vec<Value> = self
            .view
            .history
            .iter()
            .skip(start)
            .take(HISTORY_PAGE)
            .map(|h| {
                json!({
                    "at": format_rfc3339(h.at), "setting": h.setting,
                    "previous": h.previous, "new": h.new, "kind": h.kind,
                    "outcome": h.outcome,
                    "in_force_from": h.in_force_from.map(format_rfc3339),
                    "refusal": h.refusal,
                })
            })
            .collect();
        json!({ "page": self.page, "pages": self.pages(), "entries": entries })
    }

    fn json(&self, instance_id: &str) -> Value {
        json!({
            "instance_id": instance_id, "controls": self.controls, "quote_asset": self.quote,
            "next_promotion_at": self.view.snapshot.promote_at,
            "settings": self.settings_json(),
            "autonomy_threshold": self.threshold,
            "context": self.context,
            "history": self.history_json(),
        })
    }
}

/// Read what the page shows: from the control desk of a live Instance, from the lifecycle record
/// and the trail of a stopped one.
async fn read_page(app: &App, query: &HashMap<String, String>) -> Option<Page> {
    let record = app.source.record();
    let page = query
        .get("page")
        .and_then(|p| p.parse::<usize>().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(1);
    let (controls, view) = match (&app.control, &app.source) {
        (Some(control), DashboardSource::Live { .. }) => {
            (true, control.desk().settings_view().await?)
        }
        (_, DashboardSource::Live { .. }) => return None,
        (_, DashboardSource::Stored { records_dir, .. }) => {
            let fold = crate::control::fold::fold_trail(&records_dir.join("trail.jsonl"))
                .unwrap_or_default();
            let snapshot = record.settings_snapshot.clone().unwrap_or_else(|| {
                SettingsSnapshot::of(&crate::config::settings::SettingsInForce::from_resolved(
                    &crate::config::ResolvedConfig::with_defaults(
                        record.pair.clone(),
                        record.interval,
                    ),
                    app.source.now(),
                ))
            });
            (false, settings_view(snapshot, &fold))
        }
    };
    let threshold = match app.source.desk() {
        Some(desk) => match desk.snapshot().await {
            Ok(state) => json!({
                "value": state.threshold.current.as_text(),
                "default": "unlimited", "source": { "kind": "default" },
            }),
            Err(_) => json!({ "value": "unavailable", "default": "unlimited" }),
        },
        None => json!({ "value": "unavailable", "default": "unlimited" }),
    };
    let context = json!({
        "mode": record.mode.to_string(), "exchange": record.exchange.to_string(),
        "pair": record.pair.to_string(), "interval": record.interval.as_str(),
        "allocation": record.allocation.to_string(),
    });
    let page = page.min(view.history.len().div_ceil(HISTORY_PAGE).max(1));
    Some(Page {
        controls,
        view,
        interval: record.interval,
        quote: record.pair.quote().to_owned(),
        context,
        threshold,
        page,
    })
}

fn unavailable() -> Response {
    api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "settings_unavailable",
        "The Instance is not publishing its settings.",
        "Nothing was changed.",
        "Check `actrader status`.",
        json!({}),
    )
}

/// `GET /api/settings`.
pub(super) async fn api_settings(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(page) = read_page(&app, &query).await else {
        return unavailable();
    };
    let id = app.source.record().id.to_string();
    reply(
        StatusCode::OK,
        "application/json",
        page.json(&id).to_string(),
    )
}

/// `GET /settings`: the server-rendered page.
pub(super) async fn settings(
    State(app): State<App>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(page) = read_page(&app, &query).await else {
        return unavailable();
    };
    let record = app.source.record();
    let title = format!(
        "actrader — settings — {} {}",
        record.pair,
        record.interval.as_str()
    );
    let shell = html::Shell {
        title: &title,
        mode: app.source.mode_label(),
        version: 0,
        session: &app.session,
    };
    let ids: Vec<Uuid> = match &app.control {
        Some(control) if page.controls => (0..page.view.snapshot.in_force.len())
            .map(|_| *control.ids().next_id().as_uuid())
            .collect(),
        _ => Vec::new(),
    };
    let body = render(
        &page,
        &ids,
        &super::notifications::sections(&app, page.controls),
    );
    html_reply(&method, StatusCode::OK, html::page(&shell, &body))
}

/// A setting's heading, with the plain-language help of the term it names when there is one.
/// The three model tier rows share one term, so only the first carries it (its tooltip id is
/// unique on the page).
fn row_label(key: &str, label: &str, tier_help_given: &mut bool) -> String {
    let term = if key == "strategy_profile" {
        "strategy-profile"
    } else if label.starts_with("model tier") {
        if std::mem::replace(tier_help_given, true) {
            return esc(label);
        }
        "model-tier"
    } else {
        key
    };
    if glossary::lookup(term).is_some() {
        html::help_term(term, label)
    } else {
        esc(label)
    }
}

fn render(page: &Page, ids: &[Uuid], notifications: &str) -> String {
    let mut out = String::new();
    out.push_str("<main class=\"settings\" data-controls=\"");
    out.push_str(if page.controls { "true" } else { "false" });
    out.push_str("\">\n<h1>Settings</h1>\n<p><a href=\"/\">Back to the Instance</a></p>\n");
    if !page.controls {
        out.push_str("<p data-field=\"read-only\">This Instance has stopped; its settings are shown as they were and cannot be changed.</p>\n");
    }
    out.push_str("<p data-field=\"next-promotion\"");
    out.push_str(">A change takes effect at the next candle close");
    if let Some(at) = &page.view.snapshot.promote_at {
        out.push_str(&format!(" (about {})", esc(at)));
    }
    out.push_str(".</p>\n<section id=\"limits\">\n<h2>Limits</h2>\n");
    let mut tier_help_given = false;
    for (index, row) in page.settings_json().iter().enumerate() {
        let key = row["key"].as_str().unwrap_or_default();
        let request_id = ids.get(index).map(Uuid::to_string).unwrap_or_default();
        let is_limit = row.get("tightest").is_some();
        out.push_str(&format!(
            "<article class=\"setting\" data-key=\"{k}\">\n<h3>{label}</h3>\n\
             <p data-field=\"value\">{value}</p>\n<p data-field=\"source\">Source: {source}</p>\n",
            k = esc(key),
            label = row_label(
                key,
                row["label"].as_str().unwrap_or_default(),
                &mut tier_help_given,
            ),
            value = esc(row["value"].as_str().unwrap_or_default()),
            source = esc(row["source_label"].as_str().unwrap_or_default()),
        ));
        if is_limit {
            out.push_str(&format!(
                "<p data-field=\"bounds\">Default {d}; tightest {t}; loosest {l} {u}</p>\n",
                d = esc(row["default"].as_str().unwrap_or_default()),
                t = esc(row["tightest"].as_str().unwrap_or_default()),
                l = esc(row["loosest"].as_str().unwrap_or_default()),
                u = esc(row["unit"].as_str().unwrap_or_default()),
            ));
        }
        out.push_str(&format!(
            "<p data-field=\"explanation\">{}</p>\n",
            esc(row["explanation"].as_str().unwrap_or_default())
        ));
        if let Some(rules) = row["fixed_rules"].as_array() {
            for rule in rules.iter().filter_map(Value::as_str) {
                out.push_str(&format!("<p data-field=\"fixed-rule\">{}</p>\n", esc(rule)));
            }
        }
        if let Some(note) = row["role_note"].as_str() {
            out.push_str(&format!("<p data-field=\"role-note\">{}</p>\n", esc(note)));
        }
        if let Some(pending) = row["pending"].as_object() {
            let note = if pending.contains_key("never_took_effect") {
                "never took effect".to_owned()
            } else {
                format!(
                    "takes effect {}",
                    pending
                        .get("takes_effect")
                        .and_then(Value::as_str)
                        .unwrap_or("at the next candle close")
                )
            };
            out.push_str(&format!(
                "<p data-field=\"pending\" class=\"badge\">{}: {} — {}</p>\n",
                html::help_term("pending-change", "Pending"),
                esc(pending
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()),
                esc(&note)
            ));
        }
        if let Some(profiles) = row["profiles"].as_array() {
            out.push_str(&format!(
                "<p data-field=\"version\">Version {}</p>\n",
                row["version"]
            ));
            out.push_str("<ul data-field=\"profiles\">\n");
            for profile in profiles {
                out.push_str(&format!(
                    "<li data-profile=\"{name}\"><strong>{label}</strong> (version {version}) — \
                     <span data-field=\"summary\">{summary}</span>\n\
                     <p data-field=\"description\">{description}</p>\n<dl data-field=\"parameters\">",
                    name = esc(profile["name"].as_str().unwrap_or_default()),
                    label = esc(profile["label"].as_str().unwrap_or_default()),
                    version = profile["version"],
                    summary = esc(profile["summary"].as_str().unwrap_or_default()),
                    description = esc(profile["description"].as_str().unwrap_or_default()),
                ));
                for pair in profile["parameters"].as_array().into_iter().flatten() {
                    out.push_str(&format!(
                        "<dt>{}</dt><dd>{}</dd>",
                        esc(pair[0].as_str().unwrap_or_default()),
                        esc(pair[1].as_str().unwrap_or_default())
                    ));
                }
                out.push_str("</dl></li>\n");
            }
            out.push_str("</ul>\n");
            out.push_str(&format!(
                "<p data-field=\"open-position-note\">{}</p>\n",
                esc(row["open_position_note"].as_str().unwrap_or_default())
            ));
        }
        if page.controls && (row.get("profiles").is_some() || row.get("role_note").is_some()) {
            let options: String = row["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|name| {
                    let selected = if row["value"].as_str() == Some(name) {
                        " selected"
                    } else {
                        ""
                    };
                    format!(
                        "<option value=\"{n}\"{selected}>{n}</option>",
                        n = esc(name)
                    )
                })
                .collect();
            out.push_str(&format!(
                "<form class=\"setting-form\" data-key=\"{k}\" data-request-id=\"{r}\">\
                 <select name=\"value\" aria-label=\"New value for {label}\">{options}</select>\
                 <button type=\"submit\">Change</button><p class=\"result\" role=\"status\"></p></form>\n",
                k = esc(key),
                r = esc(&request_id),
                label = esc(row["label"].as_str().unwrap_or_default()),
            ));
        }
        if page.controls && is_limit {
            out.push_str(&format!(
                "<form class=\"setting-form\" data-key=\"{k}\" data-request-id=\"{r}\">\
                 <input name=\"value\" inputmode=\"decimal\" autocomplete=\"off\" aria-label=\"New value for {label}\">\
                 <button type=\"submit\">Change</button><p class=\"result\" role=\"status\"></p></form>\n",
                k = esc(key),
                r = esc(&request_id),
                label = esc(row["label"].as_str().unwrap_or_default()),
            ));
        }
        out.push_str("</article>\n");
    }
    out.push_str("</section>\n");
    if page.controls {
        // Save what is set here, with the pending changes, as a Configuration Profile; the running
        // Instance does not change (feature 011, user story 6).
        out.push_str(&format!(
            "<section id=\"profile\">\n<h2>{}</h2>\n",
            html::help_term("configuration-profile", "Save as profile")
        ));
        out.push_str(
            "<p>Saves the fifteen values above, with any pending changes, as a profile you can start another Instance with (<code>--profile</code>). This Instance does not change.</p>\n\
             <form class=\"profile-form\">\
             <input name=\"name\" autocomplete=\"off\" aria-label=\"Profile name\" placeholder=\"1 to 40 letters, digits, hyphen or underscore\">\
             <button type=\"submit\">Save profile</button><p class=\"result\" role=\"status\"></p></form>\n</section>\n",
        );
    }
    out.push_str("<section id=\"threshold\">\n<h2>Autonomy threshold</h2>\n");
    out.push_str(&format!(
        "<p data-field=\"value\">{}</p>\n<p>Changed from the Instance page.</p>\n</section>\n",
        esc(page.threshold["value"].as_str().unwrap_or_default())
    ));
    out.push_str("<section id=\"context\">\n<h2>This Instance</h2>\n<ul>\n");
    for (name, value) in page.context.as_object().into_iter().flatten() {
        out.push_str(&format!(
            "<li>{}: {}</li>\n",
            esc(name),
            esc(value.as_str().unwrap_or_default())
        ));
    }
    out.push_str("</ul>\n</section>\n");
    out.push_str(notifications);
    out.push_str("<section id=\"history\">\n<h2>History</h2>\n<ol>\n");
    for entry in page.history_json()["entries"]
        .as_array()
        .into_iter()
        .flatten()
    {
        out.push_str(&format!(
            "<li>{at} — {setting}: {previous} → {new} ({kind}, {outcome}){force}</li>\n",
            at = esc(entry["at"].as_str().unwrap_or_default()),
            setting = esc(entry["setting"].as_str().unwrap_or_default()),
            previous = esc(entry["previous"].as_str().unwrap_or_default()),
            new = esc(entry["new"].as_str().unwrap_or_default()),
            kind = esc(entry["kind"].as_str().unwrap_or_default()),
            outcome = esc(entry["outcome"].as_str().unwrap_or_default()),
            force = entry["in_force_from"]
                .as_str()
                .map(|t| format!(", in force from {}", esc(t)))
                .unwrap_or_default(),
        ));
    }
    out.push_str(&format!(
        "</ol>\n<p>Page {} of {}</p>\n</section>\n</main>\n",
        page.page,
        page.pages()
    ));
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewBody {
    request_id: Uuid,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeBody {
    request_id: Uuid,
    value: String,
    #[serde(default)]
    confirm_token: Option<String>,
}

/// The limit a path names; `404` for an unknown key and for the account-level limits.
#[allow(clippy::result_large_err)]
fn limit_of(name: &str) -> Result<LimitKey, Response> {
    let unknown = || {
        api_error(
            StatusCode::NOT_FOUND,
            "unknown_setting",
            &format!("There is no setting called {name} on this page."),
            "Nothing was changed.",
            "Use the settings listed on the page; account-level limits are changed in the account configuration.",
            json!({}),
        )
    };
    match SettingKey::from_form_key(name) {
        Some(SettingKey::Limit(key)) if INSTANCE_KEYS.contains(&key) => Ok(key),
        Some(_) => Err(api_error(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            "Changing this setting from the page is not available yet.",
            "Nothing was changed.",
            "Change a limit instead.",
            json!({}),
        )),
        None => Err(unknown()),
    }
}

/// A form value read as the field's number, or the `422 malformed` answer.
#[allow(clippy::result_large_err)]
fn value_of(key: LimitKey, text: &str, interval: Interval) -> Result<Decimal, Response> {
    limits::parse_form(key, text).map_err(|_| {
        let bounds = limits::bounds_for(key, interval);
        let (lo, hi) = (
            bounds.tightest.min(bounds.loosest),
            bounds.tightest.max(bounds.loosest),
        );
        let scale = match key.spec().unit {
            Unit::Percent | Unit::Ratio => "at most two decimals",
            _ => "whole numbers only",
        };
        reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            "application/json",
            json!({
                "error": "malformed", "setting": key.spec().label,
                "accepted": format!("a number from {} to {} with {scale}", plain(lo), plain(hi)),
            })
            .to_string(),
        )
    })
}

/// `POST /api/settings/{key}/preview`: restates the effect; nothing is recorded.
pub(super) async fn preview(
    State(app): State<App>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let Some(control) = app.control.as_ref().filter(|_| app.source.is_live()) else {
        return super::read_only();
    };
    if name == "profile" {
        return preview_profile(&app, control, &body).await;
    }
    if name == "strategy_profile" {
        return preview_strategy(&body);
    }
    if let Some(SettingKey::Tier(role)) = SettingKey::from_form_key(&name) {
        return preview_tier(role, &body);
    }
    let key = match limit_of(&name) {
        Ok(key) => key,
        Err(refusal) => return refusal,
    };
    let parsed = match parse_body::<PreviewBody>(&body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let interval = app.source.record().interval;
    let value = match value_of(key, &parsed.value, interval) {
        Ok(value) => value,
        Err(refusal) => return refusal,
    };
    let Some(view) = control.desk().settings_view().await else {
        return unavailable();
    };
    let in_force = view
        .snapshot
        .in_force
        .iter()
        .find(|r| r.key == key.key())
        .map(|r| number_of(&r.value))
        .and_then(|n| n.parse::<Decimal>().ok())
        .unwrap_or(key.spec().default);
    if limits::check_bounds_at(key, value, interval).is_err() {
        let answer = out_of_bounds_message(key, value, in_force, interval);
        return reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            "application/json",
            json!({ "error": "out_of_bounds", "message": answer }).to_string(),
        );
    }
    let pending = view.snapshot.pending.iter().any(|p| p.key == key.key());
    let kind = match limits::direction(key, in_force, value) {
        ChangeKind::Loosen => "loosen",
        ChangeKind::Tighten => "tighten",
        ChangeKind::Unchanged if pending => "cancels_pending",
        ChangeKind::Unchanged => "unchanged",
    };
    let Some(preview) = control.desk().preview_setting(key, value).await else {
        return unavailable();
    };
    let consequence = preview.consequence;
    if kind != "loosen" {
        return reply(
            StatusCode::OK,
            "application/json",
            json!({ "kind": kind, "confirmation": null, "warnings": consequence.warnings })
                .to_string(),
        );
    }
    // The token is bound to the value in force the cost was worked out against.
    let (token, expires_at) = control.issue_setting_token(
        key.key(),
        preview.in_force,
        value,
        parsed.request_id,
        consequence.text.clone(),
        consequence.figures_used.clone(),
    );
    reply(
        StatusCode::OK,
        "application/json",
        json!({
            "kind": kind,
            "confirmation": {
                "text": consequence.text,
                "figures_used": consequence.figures_used,
                "token": token,
                "expires_at": format_rfc3339(expires_at),
            },
            "warnings": consequence.warnings,
        })
        .to_string(),
    )
}

fn out_of_bounds_message(
    key: LimitKey,
    value: Decimal,
    in_force: Decimal,
    interval: Interval,
) -> String {
    let bounds = limits::bounds_for(key, interval);
    let (lo, hi) = (
        bounds.tightest.min(bounds.loosest),
        bounds.tightest.max(bounds.loosest),
    );
    let edge = if value > hi { "loosest" } else { "tightest" };
    let bound = if value > hi { hi } else { lo };
    format!(
        "{label} cannot be {value}. The {edge} allowed is {bound}. Nothing was changed; the limit stays at {now}. Enter a value between {lo} and {hi}.",
        label = capitalised(key.spec().label),
        value = limits::format_limit(key, value),
        bound = limits::format_limit(key, bound),
        now = limits::format_limit(key, in_force),
        lo = limits::format_limit(key, lo),
        hi = limits::format_limit(key, hi),
    )
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `POST /api/settings/{key}`.
pub(super) async fn change(
    State(app): State<App>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let Some(control) = app.control.as_ref().filter(|_| app.source.is_live()) else {
        return super::read_only();
    };
    if name == "profile" {
        return save_profile(&app, control, &body).await;
    }
    if name == "strategy_profile" {
        return change_strategy(&app, control, &body).await;
    }
    if let Some(SettingKey::Tier(role)) = SettingKey::from_form_key(&name) {
        return change_tier(&app, control, role, &body).await;
    }
    let key = match limit_of(&name) {
        Ok(key) => key,
        Err(refusal) => return refusal,
    };
    let parsed = match parse_body::<ChangeBody>(&body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let interval = app.source.record().interval;
    let value = match value_of(key, &parsed.value, interval) {
        Ok(value) => value,
        Err(refusal) => return refusal,
    };
    // A loosening is confirmed by the token the preview issued; the token is spent here whatever
    // the desk decides. A token that does not count is refused before anything is recorded.
    let mut confirmation = None;
    if let Some(token) = parsed.confirm_token.as_deref() {
        match control.take_setting_token(token, key.key(), value, parsed.request_id) {
            Ok(issued) => confirmation = Some(issued),
            Err(why) => return token_refused(why),
        }
    }
    let request = SettingChange {
        request_id: parsed.request_id,
        key: SettingKey::Limit(key),
        value: SettingValue::Limit(value),
        origin: Origin::dashboard(app.session_id.to_string()),
        confirmed: confirmation.is_some(),
        confirmation_text: confirmation
            .as_ref()
            .map(|c| c.text.clone())
            .unwrap_or_default(),
        confirmed_against: confirmation.as_ref().map(|c| c.in_force),
        figures_used: confirmation.map(|c| c.figures_used).unwrap_or_default(),
    };
    let Some(outcome) = control.desk().apply_setting(request).await else {
        return unavailable();
    };
    answer(outcome)
}

/// The profile a form value names, or the `422 malformed` answer that lists the four.
#[allow(clippy::result_large_err)]
fn profile_of(text: &str) -> Result<StrategyProfile, Response> {
    StrategyProfile::parse(text).ok_or_else(|| {
        reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            "application/json",
            json!({
                "error": "malformed", "setting": "strategy profile",
                "accepted": format!("one of {}", StrategyProfile::names().join(", ")),
            })
            .to_string(),
        )
    })
}

/// A strategy profile change needs no confirmation: it changes what the Strategist looks for,
/// never a limit (FR-024).
fn preview_strategy(body: &Bytes) -> Response {
    let parsed = match parse_body::<PreviewBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = profile_of(&parsed.value) {
        return refusal;
    }
    reply(
        StatusCode::OK,
        "application/json",
        json!({
            "kind": "unchanged", "confirmation": null, "warnings": [],
        })
        .to_string(),
    )
}

async fn change_strategy(app: &App, control: &ControlRoutes, body: &Bytes) -> Response {
    let parsed = match parse_body::<ChangeBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let profile = match profile_of(&parsed.value) {
        Ok(profile) => profile,
        Err(refusal) => return refusal,
    };
    let request = SettingChange {
        request_id: parsed.request_id,
        key: SettingKey::StrategyProfile,
        value: SettingValue::Strategy(profile),
        origin: Origin::dashboard(app.session_id.to_string()),
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    };
    let Some(outcome) = control.desk().apply_setting(request).await else {
        return unavailable();
    };
    answer(outcome)
}

/// What one role does and what a higher tier buys it, for the tier rows of the page.
/// What the 30-day AI spend thresholds are, for their read-only row on the page.
const THIRTY_DAY_EXPLANATION: &str = "AI spend over the last 30 days as a share of the allocation. \
Above the first figure the Instance warns; above the second it stops opening positions until \
you resume it from the dashboard after reading the spend. Neither can be changed here.";

/// What the daily AI spend cap is, for its row on the page.
const DAILY_CAP_EXPLANATION: &str = "The most the agents may cost in one UTC day. When the day's \
known AI spend reaches it, no agent is invoked for an entry until 00:00 UTC; an open position is \
still looked after by the Strategist alone. Raising it asks for a confirmation that states the \
most you may then spend per day; lowering it does not. It cannot be above the allocation.";

fn role_note(role: AgentRole) -> &'static str {
    match role {
        AgentRole::MarketAnalyst => {
            "Reads candles, indicators and the order book, and states a market view. A short, structured job; the standard tier is usually enough."
        }
        AgentRole::NewsAnalyst => {
            "Reads the news and announcements in the window and states how they bear on the pair. The advanced tier can weigh unclear or conflicting items better."
        }
        AgentRole::Strategist => {
            "Decides whether to enter, adjust, close or wait, under the strategy profile. The decision that counts most; it runs on the advanced tier unless you say otherwise."
        }
        AgentRole::RiskManager => {
            "Reviews every proposal and may veto it. The Policy still has the last word; the advanced tier is the default for this second look."
        }
    }
}

/// The `422 unknown_tier` answer: the role and the tiers there are.
fn unknown_tier(role: AgentRole, message: &str) -> Response {
    reply(
        StatusCode::UNPROCESSABLE_ENTITY,
        "application/json",
        json!({
            "outcome": "refused", "reason": "unknown_tier", "role": role.as_str(),
            "available": ModelTier::ALL.map(ModelTier::as_str), "message": message,
        })
        .to_string(),
    )
}

/// A tier change needs no confirmation: it changes what a role costs, never a limit (FR-021).
fn preview_tier(role: AgentRole, body: &Bytes) -> Response {
    let parsed = match parse_body::<PreviewBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    if ModelTier::parse(&parsed.value).is_none() {
        return unknown_tier(role, &tier_message(&parsed.value));
    }
    reply(
        StatusCode::OK,
        "application/json",
        json!({ "kind": "unchanged", "confirmation": null, "warnings": [] }).to_string(),
    )
}

fn tier_message(text: &str) -> String {
    format!(
        "\"{text}\" is not a model tier; the available tiers are {}.",
        ModelTier::ALL.map(ModelTier::as_str).join(", ")
    )
}

async fn change_tier(
    app: &App,
    control: &ControlRoutes,
    role: AgentRole,
    body: &Bytes,
) -> Response {
    let parsed = match parse_body::<ChangeBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let origin = Origin::dashboard(app.session_id.to_string());
    let Some(tier) = ModelTier::parse(&parsed.value) else {
        // An unknown tier is recorded as a refusal, then answered with the tiers there are.
        let Some(outcome) = control
            .desk()
            .refuse_unknown_tier(parsed.request_id, role, parsed.value, origin)
            .await
        else {
            return unavailable();
        };
        return answer(outcome);
    };
    let request = SettingChange {
        request_id: parsed.request_id,
        key: SettingKey::Tier(role),
        value: SettingValue::Tier(tier),
        origin,
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    };
    let Some(outcome) = control.desk().apply_setting(request).await else {
        return unavailable();
    };
    answer(outcome)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileBody {
    request_id: Uuid,
    name: String,
    #[serde(default)]
    confirm_token: Option<String>,
}

/// The token key of a profile save: bound to the profile's own name.
fn profile_token_key(name: &str) -> String {
    format!("profile:{name}")
}

fn profile_refused(reason: &str, message: &str) -> Response {
    let (status, error) = match reason {
        "invalid_name" => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_name"),
        "confirmation_required" => (StatusCode::CONFLICT, "confirmation_required"),
        "trail_unwritable" | "unavailable" => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "io_error"),
    };
    let mut body =
        json!({ "outcome": "refused", "reason": reason, "error": error, "message": message });
    if reason == "invalid_name" {
        body["accepted"] = json!(crate::config::file::PROFILE_NAME_FORM);
    }
    reply(status, "application/json", body.to_string())
}

/// The restatement of an overwrite: what the old file holds, what the new one will, and the
/// keys the old file held that the new one will not.
fn overwrite_text(preview: &crate::control::request::ProfilePreview) -> String {
    let join = |m: &std::collections::BTreeMap<String, String>| {
        m.iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let new: std::collections::BTreeMap<String, String> = preview
        .values
        .iter()
        .map(|(k, v)| (crate::config::file::file_key(k), v.clone()))
        .collect();
    let mut text = format!(
        "Profile {} exists. Saving replaces it. Old values: {}. New values: {}.",
        preview.name,
        join(&preview.old_values),
        join(&new),
    );
    if preview.dropped_keys.is_empty() {
        text.push_str(" No keys are dropped.");
    } else {
        text.push_str(&format!(
            " Keys the old file held that the new one drops: {}.",
            preview.dropped_keys.join(", ")
        ));
    }
    text
}

/// `POST /api/settings/profile/preview`: what saving `name` would write; issues the token the
/// save is confirmed with. Nothing is written or recorded.
async fn preview_profile(app: &App, control: &ControlRoutes, body: &Bytes) -> Response {
    let parsed = match parse_body::<ProfileBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let origin = Origin::dashboard(app.session_id.to_string());
    let Some(reply_) = control
        .desk()
        .save_profile(
            parsed.request_id,
            parsed.name,
            false,
            true,
            origin,
            String::new(),
        )
        .await
    else {
        return unavailable();
    };
    match reply_ {
        ProfileReply::Preview(preview) => {
            let text = if preview.exists {
                overwrite_text(&preview)
            } else {
                format!("Saves the 15 values as profile {}.", preview.name)
            };
            let (token, expires_at) = control.issue_setting_token(
                &profile_token_key(&preview.name),
                Decimal::ZERO,
                Decimal::ZERO,
                parsed.request_id,
                text.clone(),
                Vec::new(),
            );
            reply(
                StatusCode::OK,
                "application/json",
                json!({
                    "name": preview.name, "values": preview.values, "exists": preview.exists,
                    "old_values": preview.old_values, "dropped_keys": preview.dropped_keys,
                    "text": text, "token": token, "expires_at": format_rfc3339(expires_at),
                })
                .to_string(),
            )
        }
        ProfileReply::Refused { reason, message } => profile_refused(reason, &message),
        ProfileReply::Saved { .. } => unavailable(),
    }
}

/// `POST /api/settings/profile`: save the profile; an existing one only with the token its
/// preview issued. The running Instance is unchanged.
async fn save_profile(app: &App, control: &ControlRoutes, body: &Bytes) -> Response {
    let parsed = match parse_body::<ProfileBody>(body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let origin = Origin::dashboard(app.session_id.to_string());
    let Some(looked) = control
        .desk()
        .save_profile(
            parsed.request_id,
            parsed.name.clone(),
            false,
            true,
            origin.clone(),
            String::new(),
        )
        .await
    else {
        return unavailable();
    };
    let preview = match looked {
        ProfileReply::Preview(preview) => preview,
        ProfileReply::Refused { reason, message } => return profile_refused(reason, &message),
        ProfileReply::Saved { .. } => return unavailable(),
    };
    // The token is spent whatever the desk decides; an existing profile needs one that counts.
    let mut confirmation = None;
    if let Some(token) = parsed.confirm_token.as_deref() {
        match control.take_setting_token(
            token,
            &profile_token_key(&preview.name),
            Decimal::ZERO,
            parsed.request_id,
        ) {
            Ok(issued) => confirmation = Some(issued),
            Err(why) => return token_refused(why),
        }
    }
    let Some(saved) = control
        .desk()
        .save_profile(
            parsed.request_id,
            parsed.name,
            confirmation.is_some(),
            false,
            origin,
            confirmation.map(|c| c.text).unwrap_or_default(),
        )
        .await
    else {
        return unavailable();
    };
    match saved {
        ProfileReply::Saved {
            name,
            path,
            overwritten,
            action_id,
        } => reply(
            StatusCode::OK,
            "application/json",
            json!({
                "outcome": if overwritten { "overwritten" } else { "saved" },
                "name": name, "path": path.display().to_string(), "action_id": action_id,
            })
            .to_string(),
        ),
        ProfileReply::Refused { reason, message } => profile_refused(reason, &message),
        ProfileReply::Preview(_) => unavailable(),
    }
}

/// A token that is unknown, spent, expired or bound to something else: the loosening is not
/// recorded and not applied.
fn token_refused(why: &str) -> Response {
    reply(
        StatusCode::CONFLICT,
        "application/json",
        json!({
            "outcome": "refused", "reason": "confirmation_required",
            "message": format!(
                "The confirmation is not valid: {why}. Nothing was changed. Preview the change again and read what it costs before confirming."
            ),
        })
        .to_string(),
    )
}

fn answer(outcome: SettingsOutcome) -> Response {
    let (status, body) = match outcome {
        SettingsOutcome::Pending {
            action_id,
            direction,
            promote_at,
        } => (
            StatusCode::OK,
            json!({
                "outcome": "pending",
                "kind": match direction {
                    ChangeDirection::Loosen => "loosen",
                    ChangeDirection::Neutral => "unchanged",
                    _ => "tighten",
                },
                "takes_effect": takes_effect(promote_at),
                "action_id": action_id,
            }),
        ),
        SettingsOutcome::NoChange => (StatusCode::OK, json!({ "outcome": "no_change" })),
        SettingsOutcome::CancelledPending => {
            (StatusCode::OK, json!({ "outcome": "cancelled_pending" }))
        }
        SettingsOutcome::Refused {
            refusal,
            message,
            in_force,
            ..
        } => {
            let status = match &refusal {
                SettingsRefusal::ConfirmationRequired | SettingsRefusal::Stale => {
                    StatusCode::CONFLICT
                }
                SettingsRefusal::OutOfBounds { .. } | SettingsRefusal::Inconsistent => {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
                SettingsRefusal::TrailUnwritable { .. } => StatusCode::SERVICE_UNAVAILABLE,
                SettingsRefusal::Unsupported | SettingsRefusal::UnknownTier { .. } => {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
            };
            let mut body = json!({
                "outcome": "refused", "reason": refusal.reason(), "message": message,
                "in_force_now": number_of(&in_force),
            });
            if let SettingsRefusal::OutOfBounds { bound } = &refusal {
                body["bound"] = json!(number_of(bound));
            }
            if let SettingsRefusal::UnknownTier { role } = &refusal {
                body["role"] = json!(role.as_str());
                body["available"] = json!(ModelTier::ALL.map(ModelTier::as_str));
            }
            (status, body)
        }
    };
    reply(status, "application/json", body.to_string())
}
