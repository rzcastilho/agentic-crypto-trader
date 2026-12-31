//! The costs page and its data route (feature 012, contracts/dashboard-costs-http.md):
//! `GET /costs` and `GET /api/costs`.
//!
//! Both are read-only. The figures come from the trail and the lifecycle record through
//! [`CostsReport`], the same report `status --json` carries. A reopened stopped Instance has no
//! controls; on a live one the only control, the way to the AI spend resume, is disabled with
//! the reason while the market data is stale or disconnected (007).

use std::sync::Arc;

use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use rust_decimal::Decimal;

use super::html::{self, esc};
use super::source::DashboardSource;
use super::view::InstanceViewState;
use super::{App, html_reply, reply};
use crate::spend::estimate::money;
use crate::spend::report::{CostsReport, ReportInputs, SpendSettings};
use crate::spend::{HALT_PCT, WARN_PCT};

/// Said where a figure needs the reader to know that part of the spend has no price.
const UNKNOWN_NOTE: &str = "requests of unknown cost are counted, not summed";

/// The published view state: the refresher's latest for a live Instance, the stored one else.
fn view_state(source: &DashboardSource) -> Option<Arc<InstanceViewState>> {
    match source {
        DashboardSource::Live { state, .. } => state.borrow().clone(),
        DashboardSource::Stored { state, .. } => Some(Arc::clone(state)),
    }
}

fn records_dir(source: &DashboardSource) -> &std::path::Path {
    match source {
        DashboardSource::Live { records_dir, .. } | DashboardSource::Stored { records_dir, .. } => {
            records_dir
        }
    }
}

/// The report of the Instance behind `app`, and the view state it was read with.
fn read(app: &App) -> (CostsReport, Option<Arc<InstanceViewState>>) {
    let record = app.source.record();
    let trail = records_dir(&app.source).join("trail.jsonl");
    let state = view_state(&app.source);
    let settings = SpendSettings::read(&record, &trail);
    let halts = state
        .iter()
        .flat_map(|s| &s.halts)
        .map(|h| h.rule.replace('_', "-"))
        .filter(|rule| rule.starts_with("ai-spend"))
        .collect();
    let report = CostsReport::build(&ReportInputs {
        trail: &trail,
        now: app.source.now(),
        mode: record.mode.to_string(),
        quote: record.pair.quote().to_owned(),
        allocation: record.allocation.get(),
        settings: &settings,
        halts,
        warning: state.as_ref().is_some_and(|s| s.spend_warning.is_some()),
    });
    (report, state)
}

/// `GET /api/costs`.
pub(super) async fn api_costs(State(app): State<App>) -> Response {
    let (report, _) = read(&app);
    reply(
        StatusCode::OK,
        "application/json",
        report.to_json().to_string(),
    )
}

/// `GET /costs`: the server-rendered page.
pub(super) async fn costs(State(app): State<App>, method: Method) -> Response {
    let (report, state) = read(&app);
    let record = app.source.record();
    let title = format!(
        "actrader — costs — {} {}",
        record.pair,
        record.interval.as_str()
    );
    let shell = html::Shell {
        title: &title,
        mode: app.source.mode_label(),
        version: 0,
        session: &app.session,
    };
    let body = render(&report, state.as_deref(), app.source.is_live());
    html_reply(&method, StatusCode::OK, html::page(&shell, &body))
}

fn amount(value: &str, quote: &str) -> String {
    let shown = value
        .parse::<Decimal>()
        .map_or_else(|_| value.to_owned(), money);
    format!("{} {}", esc(&shown), esc(quote))
}

fn unknown_suffix(unknown: u64) -> String {
    match unknown {
        0 => String::new(),
        1 => " [1 request of unknown cost]".to_owned(),
        n => format!(" [{n} requests of unknown cost]"),
    }
}

fn pct(value: &str) -> String {
    value
        .parse::<Decimal>()
        .map_or_else(|_| value.to_owned(), |d| d.round_dp(2).to_string())
}

/// The page's markup, in the order of the contract.
pub fn render(report: &CostsReport, state: Option<&InstanceViewState>, live: bool) -> String {
    let quote = &report.quote;
    let halt_30 = report.halts.iter().any(|h| h == "ai-spend-30-day");
    let paused = report.halts.iter().any(|h| h == "ai-spend-daily-cap");
    let stale = state.is_some_and(|s| s.connection.stale);
    let controls = live && !stale;
    let mut out = format!(
        "<main class=\"costs\" data-controls=\"{controls}\">\n<h1>Costs</h1>\n\
         <p><a href=\"/\">Back to the Instance</a></p>\n"
    );
    if !live {
        out.push_str("<p data-field=\"read-only\">This Instance has stopped; its costs are shown as they were and nothing here can be changed.</p>\n");
    }

    // (1) The active spend pause or halt, and what the Operator can do.
    out.push_str("<section id=\"spend-banner\" role=\"status\">\n");
    if halt_30 {
        out.push_str(&format!(
            "<p data-field=\"halt\"><strong>Halted: ai-spend-30-day.</strong> AI spend over the last 30 days is \
             {} % of the allocation, over the {HALT_PCT} % limit. Entries stay halted until you resume; exits and \
             protective stops keep working.</p>\n",
            esc(&pct(&report.rolling_30d.pct))
        ));
        if controls {
            out.push_str("<p><a id=\"resume-link\" href=\"/#resume-ai-spend\">Resume after the AI spend halt</a></p>\n");
        } else if live {
            let reasons = state
                .map(|s| s.connection.stale_reasons.join("; "))
                .unwrap_or_default();
            out.push_str(&format!(
                "<p><span id=\"resume-link\" aria-disabled=\"true\">Resume after the AI spend halt</span> \
                 <span data-field=\"controls-disabled\">Controls are disabled while the market data is stale or disconnected{}.</span></p>\n",
                if reasons.is_empty() { String::new() } else { format!(": {}", esc(&reasons)) }
            ));
        }
    }
    if paused {
        out.push_str(&format!(
            "<p data-field=\"pause\"><strong>{}</strong> {}</p>\n",
            esc(crate::spend::guard::ENTRIES_PAUSED_STATUS),
            esc(crate::spend::guard::ENTRIES_PAUSED_WHAT_TO_DO)
        ));
    }
    if !halt_30 && !paused {
        out.push_str("<p data-field=\"no-halt\">No AI spend pause or halt is active.</p>\n");
    }
    out.push_str("</section>\n");

    // (2) The enforcement notice, unless every tier is priced.
    match report.enforcement {
        "not_enforced" => out.push_str("<p data-field=\"enforcement\">AI spend caps are not enforced: no prices configured; set prices to enable them.</p>\n"),
        "partial" => out.push_str(&format!(
            "<p data-field=\"enforcement\">AI spend caps partly enforced: tier {} has no price.</p>\n",
            esc(&report.unpriced_tiers.join(", "))
        )),
        _ => {}
    }

    // (3) Today against the cap.
    let today = &report.today;
    out.push_str("<section id=\"today\">\n<h2>Today</h2>\n");
    match (&today.cap, &today.pct_of_cap) {
        (Some(cap), Some(share)) => out.push_str(&format!(
            "<p data-field=\"today\">{} of {} ({} % of the cap), resets <time datetime=\"{r}\">{r}</time>{}</p>\n",
            amount(&today.spend, quote),
            amount(cap, quote),
            esc(share),
            esc(&unknown_suffix(today.unknown)),
            r = esc(&today.resets_at),
        )),
        _ => out.push_str(&format!(
            "<p data-field=\"today\">{} (no daily cap in force), resets <time datetime=\"{r}\">{r}</time>{}</p>\n",
            amount(&today.spend, quote),
            esc(&unknown_suffix(today.unknown)),
            r = esc(&today.resets_at),
        )),
    }
    if today.position_management {
        out.push_str("<p data-field=\"position-management\">Above 100 % of the cap: position management only. Open positions are still looked after; no new entries.</p>\n");
    }
    out.push_str("</section>\n");

    // (4) The 30 days against the fixed thresholds.
    let rolling = &report.rolling_30d;
    out.push_str(&format!(
        "<section id=\"rolling\">\n<h2>Last 30 days</h2>\n\
         <p data-field=\"rolling\">{} = {} % of the allocation {} (warning above {WARN_PCT} %, halt above {HALT_PCT} %; fixed){}</p>\n",
        amount(&rolling.spend, quote),
        esc(&pct(&rolling.pct)),
        amount(&rolling.allocation, quote),
        esc(&unknown_suffix(rolling.unknown)),
    ));
    if report.warning {
        out.push_str("<p data-field=\"warning\">Warning: the AI spend of the last 30 days is above the warning share.</p>\n");
    }
    out.push_str("</section>\n");

    // (5) Per UTC day.
    out.push_str("<section id=\"days\">\n<h2>Per day (UTC)</h2>\n<table>\n<thead><tr><th>Day</th><th>Fees</th><th>AI spend</th><th>Requests</th><th>Unknown cost</th></tr></thead>\n<tbody>\n");
    for day in &report.days {
        out.push_str(&format!(
            "<tr data-day=\"{d}\"><td>{d}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            amount(&day.fees, quote),
            amount(&day.ai_spend, quote),
            day.requests,
            day.unknown,
            d = esc(&day.day),
        ));
    }
    out.push_str("</tbody>\n</table>\n");
    out.push_str(&format!("<p>{UNKNOWN_NOTE}.</p>\n</section>\n"));

    // (6) Per role, and per trade.
    out.push_str("<section id=\"roles\">\n<h2>Per role</h2>\n<table>\n<thead><tr><th>Role</th><th>AI spend</th><th>Requests</th><th>Unknown cost</th></tr></thead>\n<tbody>\n");
    for role in &report.roles {
        out.push_str(&format!(
            "<tr data-role=\"{r}\"><td>{r}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            amount(&role.spend, quote),
            role.requests,
            role.unknown,
            r = esc(&role.role),
        ));
    }
    out.push_str("</tbody>\n</table>\n</section>\n<section id=\"trades\">\n<h2>Per trade</h2>\n<table>\n<thead><tr><th>Trade</th><th>AI spend</th><th>Fees</th></tr></thead>\n<tbody>\n");
    for trade in &report.trades {
        out.push_str(&format!(
            "<tr data-trade=\"{t}\"><td>{t}</td><td>{}</td><td>{}</td></tr>\n",
            amount(&trade.ai_spend, quote),
            amount(&trade.fees, quote),
            t = esc(&trade.trade_id),
        ));
    }
    out.push_str(&format!(
        "</tbody>\n</table>\n<p data-field=\"not-attributed\">Not attributed to a trade: {} in {} requests.</p>\n</section>\n",
        amount(&report.not_attributed.spend, quote),
        report.not_attributed.requests,
    ));

    // (7) The total cost of operation.
    let total = &report.total_cost;
    let gross = match (&total.pct_gross, &total.gross_note) {
        (Some(share), _) => format!("{} % of the gross result", esc(&pct(share))),
        (None, Some(note)) => format!("share of the gross result not shown: {}", esc(note)),
        (None, None) => String::new(),
    };
    out.push_str(&format!(
        "<section id=\"total\">\n<h2>Total cost of operation</h2>\n\
         <p data-field=\"total\">{} (fees and AI spend) = {} % of the allocation; {gross}</p>\n</section>\n",
        amount(&total.amount, quote),
        esc(&pct(&total.pct_allocation)),
    ));
    out.push_str("</main>\n");
    out
}
