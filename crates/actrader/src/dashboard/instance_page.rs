//! The Instance view HTML (contracts/dashboard-http.md §4), rendered from an
//! [`InstanceViewState`] so the page, `/api/state` and the `state` event always agree. Every
//! dynamic value goes through `esc`; the stable `id`/`data-field` hooks are what tests and
//! `app.js` use.

use std::fmt::Write as _;

use super::approval_view::{RequestView, ThresholdView};
use super::chart;
use super::html::{Shell, esc, help_term, page};
use super::recovery_view::RecoveryView;
use super::risk_panel::{RiskPanelEntry, Scope, Status};
use super::view::{
    AiBanner, EXITS_KEEP_WORKING, HaltBanner, InstanceViewState, Integrity, PositionPanel,
};
use crate::clock::format_rfc3339;
use crate::recovery::summary as recovery_summary;

fn field(out: &mut String, name: &str, value: &str) {
    let _ = write!(
        out,
        "<span data-field=\"{}\">{}</span>",
        esc(name),
        esc(value)
    );
}

fn row(out: &mut String, label: &str, name: &str, value: &str) {
    let _ = write!(out, "<tr><th scope=\"row\">{label}</th><td>");
    field(out, name, value);
    out.push_str("</td></tr>\n");
}

fn data_state(state: &InstanceViewState) -> String {
    if state.connection.stale {
        format!("STALE: {}", state.connection.stale_reasons.join("; "))
    } else {
        "fresh".to_owned()
    }
}

/// A panel whose source has not produced data yet (FR-023): says what it waits for and when data
/// last arrived, so no panel is ever blank.
pub fn skeleton(last_data: Option<&str>) -> String {
    format!(
        "<div class=\"skeleton\" aria-busy=\"true\">loading — last data at {}</div>\n",
        esc(last_data.unwrap_or("unknown"))
    )
}

/// The header warning of a failed integrity check (FR-032); empty when the check passed. The
/// records stay visible: nothing is hidden or repaired.
pub fn integrity_warning(integrity: &Integrity) -> String {
    integrity.warning().map_or_else(String::new, |text| {
        format!(
            "<div id=\"integrity-warning\" role=\"alert\" class=\"banner\">{}</div>\n",
            esc(&text)
        )
    })
}

/// The first-cycle panel (until the first Decision Record): when the first cycle runs, a
/// countdown the script keeps ticking, and what happens then; or the warm-up still pending.
fn first_cycle(state: &InstanceViewState) -> String {
    let Some(first) = &state.first_cycle else {
        return String::new();
    };
    let mut out = String::from("<section id=\"first-cycle\">\n<h2>First cycle</h2>\n");
    match (&first.at, &first.warm_up) {
        (Some(at), _) => {
            let _ = writeln!(
                out,
                "<p>The first cycle runs at <span data-countdown-to=\"{at}\" \
                 data-server-now=\"{now}\" data-field=\"first-cycle-at\">{shown}</span> \
                 (<span data-field=\"first-cycle-countdown\"></span>).</p>",
                at = esc(at),
                now = esc(&first.server_now),
                shown = esc(&human_utc(at)),
            );
        }
        (None, warm_up) => {
            let _ = writeln!(
                out,
                "<p data-field=\"first-cycle-warm-up\" data-server-now=\"{}\">The Instance is \
                 still collecting history before its first cycle ({}); no time is promised \
                 until it is done.</p>",
                esc(&first.server_now),
                esc(warm_up.as_deref().unwrap_or("warm-up pending")),
            );
        }
    }
    let _ = writeln!(
        out,
        "<p data-field=\"first-cycle-what\">At that time {}.</p>\n</section>",
        esc(&first.what_happens)
    );
    out
}

/// `2026-12-21T10:15:00Z` as `2026-12-21 10:15:00 UTC` (research D14).
fn human_utc(rfc3339: &str) -> String {
    rfc3339.strip_suffix('Z').map_or_else(
        || rfc3339.to_owned(),
        |t| format!("{} UTC", t.replace('T', " ")),
    )
}

fn no_action_note(state: &InstanceViewState) -> String {
    state
        .no_action_note
        .as_ref()
        .map_or_else(String::new, |note| {
            format!(
                "<section id=\"no-action-note\">\n<p>{}</p>\n\
             <p><a href=\"/records/latest\">Latest Decision Record</a></p>\n</section>\n",
                esc(&note.text)
            )
        })
}

/// The mark on a reduced cycle (feature 012, FR-019, FR-020): present only when the latest cycle
/// ran reduced, with why when it went on as a full one; a full cycle is left unmarked.
pub fn cycle_mode_note(note: Option<&crate::dashboard::view::CycleModeNote>) -> String {
    let Some(note) = note else {
        return String::new();
    };
    let mut out = format!(
        "<section id=\"cycle-mode\" data-mode=\"{}\">\n<p><strong data-field=\"cycle-mode-label\">{}</strong> {}",
        esc(&note.mode),
        esc(&note.mode),
        esc(&note.text)
    );
    if let Some(why) = &note.escalation_reason {
        let _ = write!(
            out,
            " Why: <span data-field=\"cycle-mode-reason\">{}</span>.",
            esc(why)
        );
    }
    out.push_str("</p>\n</section>\n");
    out
}

/// The stopped Instance's final state (FR-025): why it stopped, as of when, and what remains.
fn final_state(state: &InstanceViewState) -> String {
    let Some(fin) = &state.final_state else {
        return String::new();
    };
    let mut out = String::from("<section id=\"final-state\">\n<h2>Final state</h2>\n");
    let _ = writeln!(
        out,
        "<p>Stop reason: <span data-field=\"stop-reason\">{}</span></p>\n\
         <p data-field=\"final-as-of\">{}</p>",
        esc(&fin.reason),
        esc(&fin.label)
    );
    if let Some(note) = &fin.position_note {
        let _ = writeln!(
            out,
            "<p data-field=\"remaining-position\">{}</p>",
            esc(note)
        );
    }
    out.push_str("</section>\n");
    out
}

/// The offline banner (FR-017): shown while an offline period is open, with the reason, and says
/// the entries are held and the position stays protected by its resting stop. Empty otherwise.
fn offline_banner(view: &RecoveryView) -> String {
    let Some((since, reason)) = view.open else {
        return String::new();
    };
    let reason = crate::recovery::summary::reason_phrase(reason);
    format!(
        "<div id=\"offline-banner\" role=\"alert\" class=\"banner\" data-since=\"{}\">Offline since {} ({}) \u{2014} Entries are held; the position stays protected by its resting stop</div>\n",
        esc(&crate::clock::format_rfc3339(since)),
        esc(&crate::recovery::summary::utc_text(since)),
        esc(reason),
    )
}

fn header(state: &InstanceViewState) -> String {
    let h = &state.header;
    let class = if state.connection.stale {
        "stale"
    } else {
        "fresh"
    };
    let mut out = format!(
        "<header id=\"instance-header\" class=\"{class}\">\n<h1>{} {} on {}</h1>\n",
        esc(&h.pair),
        esc(&h.interval),
        esc(&h.exchange)
    );
    out.push_str("<p class=\"simulated\">");
    field(&mut out, "simulated", &h.simulated_label);
    out.push_str("</p>\n<table>\n");
    row(&mut out, "Exchange", "exchange", &h.exchange);
    row(&mut out, "Pair", "pair", &h.pair);
    row(&mut out, "Interval", "interval", &h.interval);
    row(
        &mut out,
        &help_term("paper-trading", "Mode"),
        "mode",
        &h.mode,
    );
    row(&mut out, "State", "state", &h.state);
    row(
        &mut out,
        "Last market data",
        "last-market-data",
        state
            .connection
            .last_market_data_at
            .as_deref()
            .unwrap_or("no data yet"),
    );
    row(&mut out, "Data", "data-state", &data_state(state));
    out.push_str("</table>\n");
    out.push_str(
        "<div id=\"disconnected\" role=\"alert\" hidden>Live updates stopped — figures shown \
         are the last known.</div>\n</header>\n",
    );
    out
}

fn position(state: &InstanceViewState) -> String {
    let mut out = String::from("<section id=\"position\">\n<h2>");
    out.push_str(&help_term("position", "Position"));
    out.push_str("</h2>\n");
    match &state.position {
        PositionPanel::None { text } => {
            let _ = writeln!(out, "<p data-field=\"no-position\">{}</p>", esc(text));
        }
        PositionPanel::Open {
            quantity,
            average_entry,
            current_value,
            unrealized,
            unrealized_pct,
            stop,
            target,
            distance_to_stop,
            distance_to_stop_pct,
            distance_to_target,
            distance_to_target_pct,
            valued_at,
            entry_record,
        } => {
            out.push_str("<table>\n");
            row(&mut out, "Quantity", "quantity", quantity);
            row(&mut out, "Average entry", "average-entry", average_entry);
            row(&mut out, "Current value", "current-value", current_value);
            row(&mut out, "Unrealized result", "unrealized", unrealized);
            row(&mut out, "Unrealized %", "unrealized-pct", unrealized_pct);
            row(
                &mut out,
                &help_term("stop", "Stop"),
                "stop",
                stop.as_deref().unwrap_or("none"),
            );
            row(
                &mut out,
                &help_term("target", "Target"),
                "target",
                target.as_deref().unwrap_or("none"),
            );
            row(
                &mut out,
                &help_term("closeness", "To stop"),
                "distance-to-stop",
                distance_to_stop,
            );
            row(
                &mut out,
                "To stop %",
                "distance-to-stop-pct",
                distance_to_stop_pct,
            );
            row(
                &mut out,
                "To target",
                "distance-to-target",
                distance_to_target,
            );
            row(
                &mut out,
                "To target %",
                "distance-to-target-pct",
                distance_to_target_pct,
            );
            row(&mut out, "Valuation", "valued-at", valued_at);
            out.push_str("</table>\n");
            if let Some(record) = entry_record {
                let _ = writeln!(
                    out,
                    "<p><a href=\"/records/{}\">Why this entry was made</a></p>",
                    esc(record)
                );
            }
        }
    }
    out.push_str("</section>\n");
    out
}

fn orders(state: &InstanceViewState) -> String {
    let mut out = String::from("<section id=\"orders\">\n<h2>Open orders</h2>\n");
    if state.orders.is_empty() {
        out.push_str("<p>There are no open orders.</p>\n");
    } else {
        out.push_str(
            "<table>\n<thead><tr><th>Purpose</th><th>Side</th><th>Price</th><th>Quantity</th>\
             <th>Filled</th><th>Status</th></tr></thead>\n<tbody>\n",
        );
        for o in &state.orders {
            let _ = writeln!(
                out,
                "<tr data-order-id=\"{}\"><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&o.order_id),
                esc(&o.purpose),
                esc(&o.side),
                esc(&o.price),
                esc(&o.quantity),
                esc(&o.filled_quantity),
                esc(&o.status)
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    out.push_str("</section>\n");
    out
}

fn capital(state: &InstanceViewState) -> String {
    let c = &state.capital;
    let mut out = String::from("<section id=\"capital\">\n<h2>Capital</h2>\n");
    if c.allocation == "not available" {
        out.push_str(&skeleton(state.connection.last_market_data_at.as_deref()));
    }
    out.push_str("<table>\n");
    row(&mut out, "Allocation", "allocation", &c.allocation);
    row(&mut out, "Free cash", "free-cash", &c.free_cash);
    row(&mut out, "Reserved cash", "reserved-cash", &c.reserved_cash);
    row(&mut out, "Equity", "equity", &c.equity);
    row(&mut out, "Result today", "result-today", &c.result_today);
    out.push_str("</table>\n</section>\n");
    out
}

fn trades(state: &InstanceViewState) -> String {
    let t = &state.trades;
    let mut out = String::from("<section id=\"trades\">\n<h2>Trades</h2>\n");
    if t.rows.is_empty() {
        out.push_str("<p>No trades yet.</p>\n");
    } else {
        out.push_str(
            "<table>\n<thead><tr><th>Status</th><th>Entered</th><th>Exited</th><th>Result</th>\
             <th>Records</th></tr></thead>\n<tbody>\n",
        );
        for r in &t.rows {
            let link = |label: &str, path: &Option<String>| {
                path.as_ref().map_or_else(String::new, |p| {
                    format!("<a href=\"/records/{}\">{label}</a> ", esc(p))
                })
            };
            let _ = writeln!(
                out,
                "<tr data-position-id=\"{}\"><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}{}</td></tr>",
                esc(&r.position_id),
                esc(&r.status),
                esc(&r.entry_time),
                esc(r.exit_time.as_deref().unwrap_or("—")),
                esc(r.result.as_deref().unwrap_or("open")),
                link("entry", &r.entry_record),
                link("exit", &r.exit_record),
            );
        }
        out.push_str("</tbody>\n</table>\n");
        let _ = writeln!(
            out,
            "<p class=\"paging\">Page {} of {} trades.",
            t.page, t.total
        );
        if let Some(n) = t.newer {
            let _ = write!(out, " <a rel=\"prev\" href=\"/?trades_page={n}\">newer</a>");
        }
        if let Some(n) = t.older {
            let _ = write!(out, " <a rel=\"next\" href=\"/?trades_page={n}\">older</a>");
        }
        out.push_str("</p>\n");
    }
    out.push_str("</section>\n");
    out
}

/// The halt banners (contracts/dashboard-http.md §4 `#halts`): one `div.halt` per halt in force,
/// each with its cause, what was measured, the limit, since when, what clears it, and that exits
/// and protective stops keep working. Empty and hidden when there is none, so the script can fill
/// it when one starts.
pub fn halts(halts: &[HaltBanner]) -> String {
    let hidden = if halts.is_empty() { " hidden" } else { "" };
    let mut out = format!("<section id=\"halts\" role=\"alert\"{hidden}>\n");
    for halt in halts {
        if halt.rule == "ai_spend_daily_cap" {
            let _ = writeln!(
                out,
                "<div class=\"halt\" data-rule=\"{}\"><strong>{}.</strong> Spent <span \
                 data-field=\"halt-measured\">{}</span> of the daily cap <span \
                 data-field=\"halt-limit\">{}</span>, since {}. Resumes: {}. {}</div>",
                esc(&halt.rule),
                esc(&halt.cause),
                esc(halt.measured.trim_end_matches('%')),
                esc(halt
                    .limit
                    .trim_start_matches('≤')
                    .trim()
                    .trim_end_matches('%')),
                esc(&halt.since),
                esc(&halt.resume),
                EXITS_KEEP_WORKING,
            );
            continue;
        }
        let _ = writeln!(
            out,
            "<div class=\"halt\" data-rule=\"{}\"><strong>Halted: {}.</strong> \
             Measured <span data-field=\"halt-measured\">{}</span> against <span \
             data-field=\"halt-limit\">{}</span>, since {}. Resumes: {}. {}</div>",
            esc(&halt.rule),
            esc(&halt.cause),
            esc(&halt.measured),
            esc(&halt.limit),
            esc(&halt.since),
            esc(&halt.resume),
            EXITS_KEEP_WORKING,
        );
    }
    out.push_str("</section>\n");
    out
}

/// The pause the daily AI spend cap puts on entries (feature 012, FR-018): that entries are
/// paused, when they resume, and what the Operator can do. Hidden and empty while the cap does not
/// hold, so the script can fill it when it starts and clear it at the reset.
pub fn spend_pause(state: &InstanceViewState) -> String {
    let Some(pause) = &state.spend_pause else {
        return "<section id=\"spend-pause\" role=\"status\" hidden></section>\n".to_owned();
    };
    format!(
        "<section id=\"spend-pause\" role=\"status\"><strong data-field=\"spend-pause-message\">{}</strong> \
         Spent <span data-field=\"spend-pause-measured\">{}</span> of the daily cap <span \
         data-field=\"spend-pause-cap\">{}</span>; resumes at <time data-field=\"spend-pause-resumes\" \
         datetime=\"{}\">{}</time>. <span data-field=\"spend-pause-todo\">{}</span></section>\n",
        esc(&pause.message),
        esc(&pause.measured),
        esc(&pause.cap),
        esc(&pause.resumes_at),
        esc(&pause.resumes_at),
        esc(&pause.what_to_do),
    )
}

/// The 30-day AI spend warning (feature 012, FR-015): present only while the warning is raised.
pub fn spend_warning(state: &InstanceViewState) -> String {
    let Some(warning) = &state.spend_warning else {
        return "<section id=\"spend-warning\" role=\"status\" hidden></section>\n".to_owned();
    };
    format!(
        "<section id=\"spend-warning\" role=\"status\"><strong data-field=\"spend-warning-message\">{}</strong></section>\n",
        esc(&warning.message),
    )
}

/// The 30-day AI spend halt and how to resume it (feature 012, FR-016): the halt banner names the
/// `ai-spend-30-day` reason and carries the resume dialog trigger; the dialog shows the text the
/// server writes, needs an acknowledgement, and Dismiss sends nothing. Hidden while the halt is
/// not active.
pub fn resume_ai_spend(halts: &[HaltBanner]) -> String {
    let halt = halts.iter().find(|h| h.rule == "ai_spend_30_day");
    let hidden = if halt.is_some() { "" } else { " hidden" };
    let (measured, since) = halt.map_or((String::new(), String::new()), |h| {
        (h.measured.clone(), h.since.clone())
    });
    format!(
        "<section id=\"resume-ai-spend\" role=\"alert\"{hidden}>\n\
         <h3>Halted: <span data-field=\"ai-spend-halt-rule\">ai-spend-30-day</span></h3>\n\
         <p>AI spend over the last 30 days is <span data-field=\"ai-spend-halt-measured\">{}</span> of \
         the allocation, over the {} % limit, since {}. Entries stay halted until you resume. {}</p>\n\
         <button type=\"button\" id=\"resume-ai-spend-button\">Resume after the AI spend halt</button>\n\
         <div id=\"resume-ai-spend-confirm\" role=\"alertdialog\" aria-labelledby=\"resume-ai-spend-text\" hidden>\n\
         <p id=\"resume-ai-spend-text\"></p>\n\
         <label><input type=\"checkbox\" id=\"resume-ai-spend-ack\"> I have read the spend above and want to resume</label>\n\
         <button type=\"button\" id=\"resume-ai-spend-yes\" disabled>Confirm</button>\n\
         <button type=\"button\" id=\"resume-ai-spend-no\">Dismiss</button>\n</div>\n\
         <p id=\"resume-ai-spend-result\" role=\"status\"></p>\n</section>\n",
        esc(&measured),
        crate::spend::HALT_PCT,
        esc(&since),
        EXITS_KEEP_WORKING,
    )
}

/// The Approval Request waiting for the Operator, at the top of the Instance view (feature 009,
/// FR-008). Always rendered so the script can fill it when a request arrives; hidden while there
/// is none. Every value is escaped: a rationale that looks like markup, or like an instruction to
/// approve, is shown as plain text and changes nothing.
fn approval(state: &InstanceViewState) -> String {
    let request = state.approval.as_ref();
    let text = |f: fn(&RequestView) -> String| request.map_or_else(String::new, f);
    let base = request
        .map(|r| r.pair.split('/').next().unwrap_or(&r.pair).to_owned())
        .unwrap_or_default();
    let label = request.map_or_else(String::new, |r| {
        format!(
            "Approve: buy up to {} {} at no more than {}",
            r.quantity, base, r.entry_bound
        )
    });
    let hidden = if request.is_some() { "" } else { " hidden" };
    let mut out = format!(
        "<section id=\"approval\" role=\"alert\" data-request=\"{}\" data-expires-at=\"{}\" \
         data-instance-now=\"{}\"{hidden}>\n<h2>Approval needed</h2>\n<table>\n",
        esc(&text(|r| r.request_id.clone())),
        esc(&text(|r| r.expires_at.clone())),
        esc(&state.instance_now),
    );
    let rows: [(&str, &str, String); 14] = [
        ("Pair", "approval-pair", text(|r| r.pair.clone())),
        ("Side", "approval-side", text(|r| r.side.to_owned())),
        (
            "Quantity",
            "approval-quantity",
            text(|r| r.quantity.clone()),
        ),
        (
            "Order value",
            "approval-order-value",
            text(|r| r.order_value.clone()),
        ),
        (
            "Reference price",
            "approval-reference-price",
            text(|r| r.reference_price.clone()),
        ),
        (
            "Highest entry price",
            "approval-entry-bound",
            text(|r| r.entry_bound.clone()),
        ),
        ("Stop", "approval-stop", text(|r| r.stop.clone())),
        (
            "Target",
            "approval-target",
            text(|r| r.target.clone().unwrap_or_else(|| "none".to_owned())),
        ),
        (
            "Time exit",
            "approval-time-exit",
            text(|r| {
                r.time_exit
                    .map_or_else(|| "none".to_owned(), |n| format!("{n} candles"))
            }),
        ),
        (
            "Largest loss",
            "approval-max-loss",
            text(|r| r.max_loss_quote.clone()),
        ),
        (
            "Largest loss, % of capital",
            "approval-max-loss-pct",
            text(|r| r.max_loss_pct_capital.clone()),
        ),
        (
            "Reward to risk",
            "approval-reward-to-risk",
            text(|r| {
                r.reward_to_risk
                    .clone()
                    .unwrap_or_else(|| "none".to_owned())
            }),
        ),
        (
            "Price now",
            "approval-current-price",
            text(|r| {
                r.current_price
                    .clone()
                    .unwrap_or_else(|| "unknown".to_owned())
            }),
        ),
        (
            "Tolerance, %",
            "approval-tolerance",
            text(|r| r.tolerance_pct.clone()),
        ),
    ];
    for (label, name, value) in &rows {
        row(&mut out, label, name, value);
    }
    row(
        &mut out,
        "Distance from reference, %",
        "approval-distance",
        &text(|r| {
            r.distance_pct
                .clone()
                .unwrap_or_else(|| "unknown".to_owned())
        }),
    );
    row(
        &mut out,
        "Expires",
        "approval-expires",
        &text(|r| human_utc(&r.expires_at)),
    );
    out.push_str("</table>\n<p>");
    field(
        &mut out,
        "approval-rationale",
        &text(|r| r.rationale_short.clone()),
    );
    let truncated = request.is_some_and(|r| r.rationale_truncated);
    let _ = write!(
        out,
        " <a id=\"approval-record\" href=\"{}\">Decision Record{}</a></p>\n<p>Concerns: ",
        esc(&text(|r| r.decision_record.clone())),
        if truncated { " (full rationale)" } else { "" },
    );
    let concerns = request.map_or_else(String::new, |r| {
        if r.concerns.is_empty() {
            "none".to_owned()
        } else {
            r.concerns.join("; ")
        }
    });
    field(&mut out, "approval-concerns", &concerns);
    // Only a live page can act: a stored one shows the request and has no control.
    let button = if state.mode_label == "live" {
        // The reduced quantity may only go down: below the proposed one, in steps of its own
        // decimals (the quantity increment). No price, stop or target can be typed (FR-015).
        let proposed = request.map_or_else(String::new, |r| r.quantity.clone());
        let step = quantity_step(&proposed);
        format!(
            "<button type=\"button\" id=\"approve\">{}</button>\n\
             <p><label for=\"approval-reduced\">Or approve a smaller quantity (<span data-field=\"approval-base\">{base}</span>): </label>\
             <input type=\"number\" id=\"approval-reduced\" inputmode=\"decimal\" min=\"0\" \
             max=\"{max}\" step=\"{step}\" autocomplete=\"off\">\n\
             <button type=\"button\" id=\"approve-reduced\" disabled>Approve a smaller quantity</button></p>\n\
             <p><label for=\"approval-note\">Note (optional, at most 500 characters): </label>\
             <input type=\"text\" id=\"approval-note\" maxlength=\"500\" autocomplete=\"off\">\n\
             <button type=\"button\" id=\"reject\">Reject: buy nothing</button></p>\n",
            esc(&label),
            base = esc(&base),
            max = esc(&proposed),
            step = esc(&step),
        )
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "</p>\n<p id=\"approval-label\">{}</p>\n{button}\
         <p id=\"approval-result\" role=\"status\"></p>\n</section>\n",
        esc(&label),
    );
    out
}

/// The requests that are no longer waiting, newest first, each with what happened to it and what
/// the system did (FR-028, FR-030). Always rendered so the script can fill it when one ends.
fn approval_history(state: &InstanceViewState) -> String {
    let mut out = String::from(
        "<section id=\"approval-history-section\"><h2>Approval requests</h2>\n\
         <ul id=\"approval-history\">\n",
    );
    if state.approval_history.is_empty() {
        out.push_str("<li>No request has been made.</li>\n");
    }
    for row in &state.approval_history {
        let _ = writeln!(
            out,
            "<li data-request=\"{}\" data-status=\"{}\">{}: {}{}</li>",
            esc(&row.request_id),
            esc(&row.status),
            esc(row.at.as_deref().unwrap_or("")),
            esc(&row.detail),
            row.note
                .as_deref()
                .map_or_else(String::new, |note| format!(" \u{2014} note: {}", esc(note))),
        );
    }
    out.push_str("</ul>\n</section>\n");
    out
}

/// The `step` of the reduced-quantity input: one unit of the last decimal of the proposed
/// quantity, which the system formats at the quantity increment (`1.00000` gives `0.00001`).
fn quantity_step(proposed: &str) -> String {
    match proposed.split_once('.') {
        Some((_, decimals)) if !decimals.is_empty() => {
            format!("0.{}1", "0".repeat(decimals.len() - 1))
        }
        _ => "1".to_owned(),
    }
}

/// What the threshold is, in the Operator's words: `unlimited`, or `50 USDT`.
fn threshold_shown(view: &ThresholdView) -> String {
    if view.value == "unlimited" {
        view.value.clone()
    } else {
        format!("{} {}", view.value, view.quote)
    }
}

/// Where the threshold came from: `default`, or `dashboard, <UTC>`.
fn threshold_source(view: &ThresholdView) -> String {
    match &view.changed_at {
        Some(at) => format!("{}, {at}", view.source),
        None => view.source.to_owned(),
    }
}

/// The autonomy threshold with its control (feature 009, FR-003 to FR-005). A stored page shows
/// the value and its history and has no control. On a live page the control is disabled, with
/// the reason beside it, while the Instance is stopped, the page is disconnected, or the trading
/// rules are not loaded. A raise is confirmed in a dialog whose text comes from the server.
fn threshold(state: &InstanceViewState) -> String {
    let view = &state.threshold;
    let live = state.mode_label == "live";
    let mut out = format!(
        "<section id=\"threshold\" data-quote=\"{}\" data-allowed-decimals=\"{}\">\n\
         <h2>Autonomy threshold</h2>\n<p>In force: ",
        esc(&view.quote),
        view.allowed_decimals
            .map_or_else(String::new, |d| d.to_string()),
    );
    field(&mut out, "threshold-value", &threshold_shown(view));
    out.push_str(" (");
    field(&mut out, "threshold-source", &threshold_source(view));
    out.push_str(")</p>\n");
    let _ = writeln!(
        out,
        "<p id=\"threshold-help\">Entries with an order value up to this amount are placed \
         without asking you once they pass the Policy Engine; larger ones wait for your approval. \
         Raising it asks you to confirm first. The largest single loss is still bounded by this \
         Instance's risk limits.</p>"
    );
    if live {
        let disabled = if view.enabled { "" } else { " disabled" };
        let _ = write!(
            out,
            "<div id=\"threshold-form\" role=\"group\" aria-label=\"Set the threshold\">\n<label for=\"threshold-input\">New threshold \
             ({} or the word unlimited)</label>\n<input id=\"threshold-input\" type=\"text\" \
             inputmode=\"decimal\" autocomplete=\"off\"{disabled}>\n\
             <button type=\"button\" id=\"threshold-save\"{disabled}>Save</button>\n</div>\n\
             <p id=\"threshold-disabled\">",
            esc(&view.quote),
        );
        field(
            &mut out,
            "threshold-disabled",
            view.disabled_reason.as_deref().unwrap_or(""),
        );
        out.push_str(
            "</p>\n<div id=\"threshold-confirm\" role=\"alertdialog\" \
             aria-labelledby=\"threshold-confirm-text\" hidden>\n\
             <p id=\"threshold-confirm-text\"></p>\n\
             <button type=\"button\" id=\"threshold-confirm-yes\">Confirm</button>\n\
             <button type=\"button\" id=\"threshold-confirm-no\">Dismiss</button>\n</div>\n\
             <p id=\"threshold-result\" role=\"status\"></p>\n",
        );
    }
    out.push_str("<details><summary>Change history</summary>\n<ul id=\"threshold-history\">\n");
    if view.history.is_empty() {
        out.push_str("<li>No change yet.</li>\n");
    }
    for change in &view.history {
        let _ = writeln!(
            out,
            "<li>{}: {} \u{2192} {} (session {})</li>",
            esc(&change.at),
            esc(&change.previous),
            esc(&change.new),
            esc(&change.session),
        );
    }
    out.push_str("</ul>\n</details>\n</section>\n");
    out
}

/// The AI availability banner (`#ai-unavailable`), beside the halts. Empty and hidden when there
/// is none, so the script can fill it when one starts.
fn ai_unavailable(banner: Option<&AiBanner>) -> String {
    let Some(banner) = banner else {
        return "<section id=\"ai-unavailable\" role=\"status\" hidden>\n</section>\n".to_owned();
    };
    let heading = if banner.reason == "unknown" {
        "AI availability unknown"
    } else {
        "AI unavailable"
    };
    let since = banner
        .since
        .as_ref()
        .map(|at| format!(", since {}", esc(at)))
        .unwrap_or_default();
    format!(
        "<section id=\"ai-unavailable\" role=\"status\">\n<strong>{heading}.</strong> \
         {}{since}. {EXITS_KEEP_WORKING}\n</section>\n",
        esc(&banner.detail),
    )
}

fn risk_row(entry: &RiskPanelEntry) -> String {
    let class = match entry.status {
        Status::WellInside => "inside",
        Status::Close => "close",
        Status::Tripped { .. } => "tripped",
        Status::NotMeasured { .. } => "unmeasured",
    };
    let evaluated = match &entry.scope {
        Scope::PerAction {
            at: Some(at),
            record: Some(record),
        } => format!("<a href=\"{}\">{}</a>", esc(record), esc(at)),
        Scope::PerAction { .. } | Scope::InstanceLevel => "—".to_owned(),
    };
    format!(
        "<tr data-limit=\"{key}\" data-status=\"{code}\"><th scope=\"row\">{name}</th>\
         <td>{limit}</td><td>{measured}</td>\
         <td><progress class=\"bar\" data-pct=\"{pct}\" max=\"100\" value=\"{pct}\"></progress></td>\
         <td><span class=\"status {class}\">{text}</span></td><td>{evaluated}</td></tr>\n",
        key = esc(&entry.key),
        code = entry.status.code(),
        name = help_term(&entry.key, &entry.name),
        limit = esc(&entry.limit),
        measured = esc(entry.measured.as_deref().unwrap_or("—")),
        pct = entry.fraction_pct,
        text = esc(&entry.status_text),
    )
}

fn risk(state: &InstanceViewState) -> String {
    let mut out = String::from(
        "<section id=\"risk\">\n<h2>Risk limits</h2>\n<table>\n<thead><tr><th>Limit</th>\
         <th>In force</th><th>Measured</th><th>Used</th><th>Status</th><th>Last evaluated</th>\
         </tr></thead>\n<tbody>\n",
    );
    for entry in &state.risk {
        out.push_str(&risk_row(entry));
    }
    out.push_str("</tbody>\n</table>\n</section>\n");
    out
}

/// The activity feed: filled by the script from the `activity` events (backlog first); a stored
/// view has none.
fn activity(state: &InstanceViewState) -> String {
    if state.mode_label == "final" || state.final_state.is_some() {
        return "<section id=\"activity\">\n<h2>Activity</h2>\n<p>Instance stopped — no live \
                activity. <a href=\"/records/latest\">Latest Decision Record</a></p>\n</section>\n"
            .to_owned();
    }
    "<section id=\"activity\">\n<h2>Activity</h2>\n\
     <button type=\"button\" id=\"feed-toggle\" aria-pressed=\"false\">Pause feed</button>\n\
     <ol id=\"activity-list\" aria-live=\"polite\"></ol>\n</section>\n"
        .to_owned()
}

/// The kill switch (feature 010, user story 1): a choice between keeping the position and selling
/// it, the confirmation text from the server in a dialog, and, once killed, what the kill did and
/// how far a flatten got. A stored page shows the kill and has no control. Every text the script
/// adds goes in through `textContent`.
fn kill_switch(state: &InstanceViewState) -> String {
    let live = state.mode_label == "live";
    let mut out = format!(
        "<section id=\"kill-switch\">\n<h2>{}</h2>\n<p id=\"kill-state\">",
        help_term("kill-switch", "Kill switch")
    );
    match &state.killed {
        Some(killed) => {
            let _ = write!(
                out,
                "Killed ({}) {}, from {}. Flatten: ",
                esc(killed.choice),
                esc(&killed.at),
                esc(&killed.origin)
            );
            field(&mut out, "kill-flatten", &killed.flatten);
            if let Some(residual) = &killed.residual {
                out.push_str(" Residual left: ");
                field(&mut out, "kill-residual", residual);
            }
        }
        None => out.push_str("Not killed."),
    }
    out.push_str("</p>\n");
    if live {
        out.push_str(
            "<p id=\"kill-help\">Stops all trading on this Instance now: pending entries and \
             Approval Requests are cancelled and no cycle runs. It works on a stale or \
             disconnected page too.</p>\n",
        );
        let _ = writeln!(
            out,
            "<p id=\"kill-terms\">Terms: {}, {}, {}.</p>",
            help_term("keep-positions", "keep positions"),
            help_term("flatten", "flatten"),
            help_term("dust", "dust"),
        );
        out.push_str(
            "<fieldset id=\"kill-choice\"><legend>What happens to an open position</legend>\n\
             <label><input type=\"radio\" name=\"kill-choice\" value=\"keep_positions\" checked> \
             Keep it, with its stop and target</label>\n\
             <label><input type=\"radio\" name=\"kill-choice\" value=\"flatten\"> \
             Sell it at market</label>\n</fieldset>\n\
             <button type=\"button\" id=\"kill-button\">Kill the Instance</button>\n\
             <div id=\"kill-confirm\" role=\"alertdialog\" aria-labelledby=\"kill-confirm-text\" hidden>\n\
             <p id=\"kill-confirm-text\"></p>\n\
             <p id=\"kill-confirm-stale\" hidden>The page is stale or disconnected: the figures above may be out of date.</p>\n\
             <button type=\"button\" id=\"kill-confirm-yes\">Confirm</button>\n\
             <button type=\"button\" id=\"kill-confirm-no\">Dismiss</button>\n</div>\n\
             <p id=\"kill-result\" role=\"status\"></p>\n",
        );
        out.push_str(&resume_killed(state));
        out.push_str(&resume_drawdown(state));
    }
    out.push_str("</section>\n");
    out
}

/// The manual position controls (feature 010, user story 4): close at market, cancel the resting
/// entry, tighten the stop, request a cycle. Each opens a confirmation dialog with the server's
/// text; a control that cannot be used says why. A stored page shows none of them. The script
/// fills the reasons and the enabled state from `controls` in the view state.
fn manual_controls(state: &InstanceViewState) -> String {
    if state.mode_label != "live" {
        return String::new();
    }
    let controls = &state.controls;
    let mut out = String::from("<section id=\"manual-controls\">\n<h2>Manual controls</h2>\n");
    out.push_str(
        "<p id=\"manual-help\">Each control restates its effect and waits for your \
         confirmation. They are off while the page is stale or disconnected.</p>\n",
    );
    for (id, label, control) in [
        ("close", "Close position at market", &controls.close),
        ("cancel", "Cancel pending entry", &controls.cancel_entry),
        ("cycle", "Request a decision cycle", &controls.request_cycle),
    ] {
        let _ = writeln!(
            out,
            "<div class=\"manual-control\"><button type=\"button\" id=\"manual-{id}\" data-manual=\"{id}\"{}>{label}</button> \
             <span id=\"manual-{id}-reason\" class=\"manual-reason\">{}</span></div>",
            if control.enabled { "" } else { " disabled" },
            esc(&control.reason),
        );
    }
    let _ = writeln!(
        out,
        "<div class=\"manual-control\"><label for=\"manual-tighten-input\">New stop</label> \
         <input type=\"text\" id=\"manual-tighten-input\" inputmode=\"decimal\" autocomplete=\"off\" placeholder=\"{}\"> \
         <button type=\"button\" id=\"manual-tighten\" data-manual=\"tighten\"{}>Tighten stop</button> \
         <span id=\"manual-tighten-reason\" class=\"manual-reason\">{}</span></div>",
        esc(controls.current_stop.as_deref().unwrap_or("")),
        if controls.tighten_stop.enabled {
            ""
        } else {
            " disabled"
        },
        esc(&controls.tighten_stop.reason),
    );
    out.push_str(
        "<div id=\"manual-confirm\" role=\"alertdialog\" aria-labelledby=\"manual-confirm-text\" hidden>\n\
         <p id=\"manual-confirm-text\"></p>\n\
         <button type=\"button\" id=\"manual-confirm-yes\">Confirm</button>\n\
         <button type=\"button\" id=\"manual-confirm-no\">Dismiss</button>\n</div>\n\
         <p id=\"manual-result\" role=\"status\"></p>\n</section>\n",
    );
    out
}

/// The halt and kill banner (feature 010, user story 3): why the Instance is Halted or Killed and
/// what resumes it. Always rendered so the script can fill it when a halt trips; hidden while the
/// Instance is neither Halted nor Killed. Every value is escaped plain text.
pub fn banner(state: &InstanceViewState) -> String {
    let mut out = String::from("<section id=\"banner\" role=\"alert\"");
    let Some(banner) = &state.banner else {
        out.push_str(" hidden></section>\n");
        return out;
    };
    out.push_str(">\n");
    for halt in &banner.halts {
        if halt.rule_id == "ai-spend-daily-cap" {
            let _ = writeln!(
                out,
                "<div class=\"banner-halt\" data-rule=\"{}\"><strong>{}.</strong> Spent {} of the \
                 daily cap {}, tripped {}. {}: {}</div>",
                esc(&halt.rule_id),
                esc(&halt.rule_name),
                esc(&halt.measured),
                esc(&halt.limit),
                esc(&halt.tripped_at),
                help_term("resume-condition", "Resume condition"),
                esc(resume_condition_text(&halt.resume_condition)),
            );
            continue;
        }
        let _ = writeln!(
            out,
            "<div class=\"banner-halt\" data-rule=\"{}\"><strong>{}.</strong> Measured {} % against a \
             limit of {} %, tripped {}. {}: {}</div>",
            esc(&halt.rule_id),
            esc(&halt.rule_name),
            esc(&halt.measured),
            esc(&halt.limit),
            esc(&halt.tripped_at),
            help_term("resume-condition", "Resume condition"),
            esc(resume_condition_text(&halt.resume_condition)),
        );
    }
    if let Some(killed) = &banner.killed {
        let _ = writeln!(
            out,
            "<div class=\"banner-killed\"><strong>{}</strong> ({}) {}, from {}. Flatten: {}.</div>",
            help_term("killed", "Killed"),
            esc(killed.choice),
            esc(&killed.at),
            esc(&killed.origin),
            esc(&killed.flatten),
        );
    }
    out.push_str("</section>\n");
    out
}

fn resume_condition_text(condition: &crate::control::banner::ResumeConditionView) -> &str {
    use crate::control::banner::ResumeConditionView as C;
    match condition {
        C::DailyReset { text, .. }
        | C::NeedsResumePeakChoice { text }
        | C::AuditUnwritable { text } => text,
    }
}

/// The resume after a drawdown halt (feature 010, user story 3): the Operator must choose what
/// happens to the peak; no option is preselected, and the button stays off until one is picked.
fn resume_drawdown(state: &InstanceViewState) -> String {
    let drawdown = state
        .banner
        .as_ref()
        .is_some_and(|b| b.halts.iter().any(|h| h.rule_id == "instance-drawdown"));
    format!(
        "<div id=\"resume-drawdown\"{}>\n<h3>Resume after the drawdown halt</h3>\n\
         <fieldset id=\"resume-peak\"><legend>Choose what happens to the {} (no default)</legend>\n\
         <label><input type=\"radio\" name=\"resume-peak\" value=\"reset_peak\"> \
         Reset the peak to current equity</label>\n\
         <label><input type=\"radio\" name=\"resume-peak\" value=\"keep_peak\"> \
         Keep the peak (refused while the drawdown is at or over the limit)</label>\n</fieldset>\n\
         <button type=\"button\" id=\"resume-drawdown-button\" disabled>Resume after the halt</button>\n\
         <div id=\"resume-drawdown-confirm\" role=\"alertdialog\" aria-labelledby=\"resume-drawdown-text\" hidden>\n\
         <p id=\"resume-drawdown-text\"></p>\n\
         <button type=\"button\" id=\"resume-drawdown-yes\">Confirm</button>\n\
         <button type=\"button\" id=\"resume-drawdown-no\">Dismiss</button>\n</div>\n\
         <p id=\"resume-drawdown-result\" role=\"status\"></p>\n</div>\n",
        if drawdown { "" } else { " hidden" },
        help_term("peak", "peak"),
    )
}

/// The Operator Action history, newest first (feature 010); a stored page shows it too.
pub fn operator_actions(state: &InstanceViewState) -> String {
    let mut out = String::from(
        "<section id=\"operator-actions\">\n<h2>Operator actions</h2>\n<ol id=\"operator-actions-list\">\n",
    );
    for row in &state.operator_actions {
        out.push_str("<li>");
        if !row.mark.is_empty() {
            let _ = write!(
                out,
                "<strong class=\"action-mark\">{}</strong> ",
                esc(row.mark)
            );
        }
        let _ = write!(
            out,
            "{} — {} from {}: {} ({} → {})",
            esc(&row.at),
            esc(&row.action_type),
            esc(&row.origin),
            esc(&row.outcome),
            esc(&row.state_before),
            esc(&row.state_after),
        );
        if let Some(reason) = &row.reason {
            let _ = write!(out, " — {}", esc(reason));
        }
        out.push_str("</li>\n");
    }
    out.push_str("</ol>\n</section>\n");
    out
}

/// Why the resume from Killed is not available now; `None` when it is.
fn resume_killed_blocked(state: &InstanceViewState) -> Option<&'static str> {
    match &state.killed {
        None => Some("The Instance is not killed, so there is nothing to resume."),
        Some(killed) if killed.unconfirmed => {
            Some("Flatten still in progress: the position is not yet sold.")
        }
        Some(_) => None,
    }
}

/// The resume from Killed (feature 010, user story 2): a button that is disabled with its reason
/// while it cannot work, and a dialog whose text the server writes from the current figures.
fn resume_killed(state: &InstanceViewState) -> String {
    let blocked = resume_killed_blocked(state);
    format!(
        "<div id=\"resume-killed\">\n<h3>Resume from Killed</h3>\n\
         <p id=\"resume-help\">Lets the Instance trade again. It places nothing: cycles restart at \
         the next candle close, and orders the kill cancelled do not come back.</p>\n\
         <button type=\"button\" id=\"resume-button\"{}>Resume the Instance</button>\n\
         <p id=\"resume-reason\">{}</p>\n\
         <div id=\"resume-confirm\" role=\"alertdialog\" aria-labelledby=\"resume-confirm-text\" hidden>\n\
         <p id=\"resume-confirm-text\"></p>\n\
         <p id=\"resume-confirm-stale\" hidden>The page is stale or disconnected: the figures above may be out of date.</p>\n\
         <button type=\"button\" id=\"resume-confirm-yes\">Confirm</button>\n\
         <button type=\"button\" id=\"resume-confirm-no\">Dismiss</button>\n</div>\n\
         <p id=\"resume-result\" role=\"status\"></p>\n</div>\n",
        if blocked.is_some() { " disabled" } else { "" },
        esc(blocked.unwrap_or("")),
    )
}

/// The recovery panel (feature 014, contracts/dashboard-recovery-http.md): the newest Recovery
/// Summary until the Operator dismisses it. The four fixed lines come first, then the detail
/// lines of the summary. The dismiss control is shown only on a live page and only when the
/// summary has no unresolved part (unreconciled differences, pending reconciliation); an
/// unresolved part says why there is no control. Empty when there is nothing to show.
pub fn recovery_panel(view: &RecoveryView, live: bool, instance_id: &str) -> String {
    let banner = offline_banner(view);
    let Some((summary, offline)) = &view.latest else {
        return banner;
    };
    if view.is_dismissed() {
        return banner;
    }
    let lines = recovery_summary::four_lines(summary, offline.as_ref());
    let mut out = format!(
        "<section id=\"recovery\" data-instance=\"{}\" data-summary-id=\"{}\" data-part=\"{}\">\n<h2>Recovery</h2>\n<ol class=\"recovery-lines\">\n",
        esc(instance_id),
        esc(&summary.summary_id.to_string()),
        summary.part
    );
    for (name, line) in ["offline", "position", "state", "action-needed"]
        .into_iter()
        .zip(&lines)
    {
        let _ = writeln!(out, "<li data-field=\"recovery-{name}\">{}</li>", esc(line));
    }
    out.push_str("</ol>\n");
    let text = recovery_summary::render(summary, offline.as_ref());
    let detail: Vec<&str> = text.lines().skip(lines.len()).collect();
    if !detail.is_empty() {
        out.push_str("<ul class=\"recovery-detail\" data-field=\"recovery-detail\">\n");
        for line in detail {
            let _ = writeln!(out, "<li>{}</li>", esc(line));
        }
        out.push_str("</ul>\n");
    }
    let unresolved = view.unresolved();
    if !unresolved.is_empty() {
        let _ = writeln!(
            out,
            "<p id=\"recovery-unresolved\">This summary has an unresolved part ({}); it stays until it is resolved.</p>",
            esc(&unresolved.join("; "))
        );
        if live {
            out.push_str(
                "<button type=\"button\" id=\"recovery-reconcile\" data-recovery-reconcile>Re-run reconciliation</button>\n\
                 <p id=\"recovery-result\" role=\"status\"></p>\n",
            );
        }
    } else if live {
        let _ = writeln!(
            out,
            "<button type=\"button\" id=\"recovery-dismiss\" data-recovery-dismiss data-summary-id=\"{}\">Dismiss</button>\n\
             <p id=\"recovery-result\" role=\"status\"></p>",
            esc(&summary.summary_id.to_string())
        );
    }
    out.push_str("</section>\n");
    banner + &out
}

/// The offline history: the closed offline periods, newest first, with since, until, duration,
/// reason and the cycles missed. Empty when there is none.
pub fn offline_history(view: &RecoveryView) -> String {
    if view.periods.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<section id=\"offline-history\">\n<h2>Offline history</h2>\n<table>\n<thead><tr>\
         <th>Since</th><th>Until</th><th>Duration</th><th>Reason</th><th>Missed cycles</th>\
         </tr></thead>\n<tbody>\n",
    );
    for period in view.periods.iter().rev() {
        let reason = serde_json::to_value(period.reason)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "<tr data-field=\"offline-period\"><td>{}</td><td>{}</td><td>{} s</td><td>{}</td><td>{}</td></tr>",
            esc(&format_rfc3339(period.since)),
            esc(&format_rfc3339(period.until)),
            period.duration_s,
            esc(&reason),
            period.missed_cycles
        );
    }
    out.push_str("</tbody>\n</table>\n</section>\n");
    out
}

/// The whole Instance view page for `state`.
/// `alerts` is the line with the active alert counts and the link to the alert centre.
pub fn render(state: &InstanceViewState, session: &str, legacy: &str, alerts: &str) -> String {
    let title = format!(
        "actrader — {} {} ({})",
        state.header.pair, state.header.interval, state.header.state
    );
    let mut body = String::new();
    body.push_str("<main>\n");
    body.push_str("<p id=\"costs-link\"><a href=\"/costs\">Costs: fees and AI spend</a></p>\n");
    body.push_str(alerts);
    // The 001-004 status sections come first (the market header is the first `<header>`).
    body.push_str(legacy);
    body.push_str(&header(state));
    body.push_str(&integrity_warning(&state.integrity));
    body.push_str(&final_state(state));
    body.push_str(&approval(state));
    body.push_str(&approval_history(state));
    body.push_str(&threshold(state));
    body.push_str(&banner(state));
    body.push_str(&kill_switch(state));
    body.push_str(&manual_controls(state));
    body.push_str(&operator_actions(state));
    body.push_str(&halts(&state.halts));
    body.push_str(&spend_pause(state));
    body.push_str(&spend_warning(state));
    if state.mode_label == "live" {
        // A stored page shows no controls.
        body.push_str(&resume_ai_spend(&state.halts));
    }
    body.push_str(&ai_unavailable(state.ai_unavailable.as_ref()));
    body.push_str(&first_cycle(state));
    body.push_str(&no_action_note(state));
    body.push_str(&cycle_mode_note(state.cycle_mode_note.as_ref()));
    let last_data = state.connection.last_market_data_at.as_deref();
    let chart_wait = if state.chart.candles.is_empty() {
        skeleton(last_data)
    } else {
        String::new()
    };
    let _ = write!(
        body,
        "<section id=\"chart\">\n<h2>Chart</h2>\n{chart_wait}{}</section>\n",
        chart::render_svg(&state.chart)
    );
    body.push_str(&position(state));
    body.push_str(&orders(state));
    body.push_str(&capital(state));
    body.push_str(&risk(state));
    body.push_str(&activity(state));
    body.push_str(&trades(state));
    body.push_str("</main>\n");
    page(
        &Shell {
            title: &title,
            mode: &state.mode_label,
            version: state.version,
            session,
        },
        &body,
    )
}

/// The page shown before the refresher has published its first state: panels as skeletons that
/// say what they wait for (FR-026).
pub fn loading(mode: &str, session: &str, header_title: &str, state: &str) -> String {
    let body = format!(
        "<main>\n<header id=\"instance-header\"><h1>{}</h1>\n\
         <p class=\"simulated\" data-field=\"simulated\">{}</p>\n\
         <p>State: <span data-field=\"state\">{}</span></p></header>\n\
         <div class=\"skeleton\" aria-busy=\"true\">loading — last data at unknown</div>\n</main>\n",
        esc(header_title),
        esc(super::view::SIMULATED_LABEL),
        esc(state)
    );
    page(
        &Shell {
            title: header_title,
            mode,
            version: 0,
            session,
        },
        &body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_before_the_first_state_is_a_skeleton_never_blank() {
        let page = loading("live", "s", "actrader — BTC/USDT 5m (Running)", "Running");
        assert!(page.contains(
            "<div class=\"skeleton\" aria-busy=\"true\">loading — last data at unknown</div>"
        ));
        assert!(page.contains("<main>"));
    }

    #[test]
    fn a_skeleton_names_the_time_of_the_last_data_when_known() {
        assert!(
            skeleton(Some("2026-12-21T09:59:58Z")).contains("last data at 2026-12-21T09:59:58Z")
        );
        assert!(skeleton(None).contains("last data at unknown"));
    }

    #[test]
    fn the_integrity_warning_is_empty_when_the_check_passed() {
        assert_eq!(integrity_warning(&Integrity::ok()), "");
        let failed = integrity_warning(&Integrity::failed(3, "abc"));
        assert!(failed.contains("id=\"integrity-warning\""));
        assert!(
            failed.contains("record integrity check failed at entry 3 — run: actrader verify abc")
        );
    }
}
