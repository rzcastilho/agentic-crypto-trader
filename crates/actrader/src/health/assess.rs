//! The seven-item deterministic assessment (FR-029, FR-030, research R16). Fixed thresholds from
//! [`crate::alerts::thresholds`]; the same inputs and time always give the same report.

use std::time::Duration;

use time::OffsetDateTime;

use super::window::OutcomeWindow;
use super::{AccountMeasure, Guidance, HealthItem, HealthReading, HealthReport, HealthStatus};
use crate::alerts::thresholds;
use crate::clock::format_rfc3339;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExchangeInput {
    /// Whether the last request got an answer; `None` before any.
    pub reachable: Option<bool>,
    pub window: OutcomeWindow,
    /// The real-time feed is down and the Instance falls back to polling.
    pub feed_down_polling: bool,
    pub last_contact: Option<OffsetDateTime>,
}

/// One kind of market data: how long it has been continuously stale (zero when fresh).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshnessInput {
    pub kind: String,
    pub stale_for: Duration,
    pub measured_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconciliationInput {
    pub matched: bool,
    pub at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AiInput {
    pub window: OutcomeWindow,
    /// The latest result (`true` = answered) and its time, kept when no request is recent.
    pub last_known: Option<(bool, OffsetDateTime)>,
    /// The report is made by a process other than the Instance's own (`status`): request results
    /// live in the Instance's memory, so nothing is known here about whether any was made.
    pub separate_process: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NotificationInput {
    pub configured: bool,
    pub last_success: Option<OffsetDateTime>,
    pub pending_retries: usize,
    /// The channel cannot be reached now (a send failed and has not been followed by a success).
    pub failing: bool,
    /// The Instance currently sending, by name.
    pub sender: Option<String>,
}

/// Everything [`assess`] reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HealthInputs {
    /// Paper mode: no exchange orders, so no reconciliation and no request-limit figure.
    pub paper: bool,
    pub exchange: ExchangeInput,
    pub freshness: Vec<FreshnessInput>,
    pub reconciliation: Option<ReconciliationInput>,
    pub ai: AiInput,
    pub notification: NotificationInput,
    pub account: Option<AccountMeasure>,
}

fn reading(
    item: HealthItem,
    status: HealthStatus,
    figure: String,
    measured_at: Option<OffsetDateTime>,
    guidance: Option<Guidance>,
) -> HealthReading {
    HealthReading {
        item,
        status,
        figure,
        measured_at,
        guidance: if status.is_unhealthy() || status == HealthStatus::Failed {
            guidance
        } else {
            None
        },
    }
}

fn seconds(d: Duration) -> String {
    if d.as_millis() < 1_000 {
        format!("{} ms", d.as_millis())
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

fn exchange(i: &HealthInputs, now: OffsetDateTime) -> HealthReading {
    let e = &i.exchange;
    let measured = e.last_contact;
    let w = &e.window;
    if e.reachable.is_none() && w.is_empty() {
        return reading(
            HealthItem::Exchange,
            HealthStatus::Unknown,
            "no exchange request yet".to_owned(),
            None,
            Some(Guidance::new(
                "The Instance has not yet reached the exchange.",
                "It is retrying; entries wait until market data arrives.",
                "Check the network connection if this lasts more than a minute.",
            )),
        );
    }
    let stats = match (w.failure_percent(), w.median_latency()) {
        (Some(p), Some(m)) => format!(
            "{p} % of {} requests failed, median {}",
            w.len(),
            seconds(m)
        ),
        _ => "no recent requests".to_owned(),
    };
    let contact = measured.map_or_else(String::new, |t| {
        format!(", last good contact {}", format_rfc3339(t))
    });
    if e.reachable == Some(false) {
        return reading(
            HealthItem::Exchange,
            HealthStatus::Failed,
            format!("disconnected; {stats}{contact}"),
            measured.or(Some(now)),
            Some(Guidance::new(
                "The exchange cannot be reached.",
                "It keeps retrying with its own pacing; no new entries are opened without fresh data.",
                "Check the network connection and the exchange's status page; nothing else is needed once it is back.",
            )),
        );
    }
    let slow = w
        .median_latency()
        .is_some_and(|m| m > thresholds::EXCHANGE_MEDIAN_LATENCY);
    let failing = w.failure_share_at_least(thresholds::FAILURE_SHARE_PERCENT);
    if failing || slow || e.feed_down_polling {
        return reading(
            HealthItem::Exchange,
            HealthStatus::Degraded,
            format!(
                "degraded; {stats}{}{contact}",
                if e.feed_down_polling {
                    "; live feed down, polling"
                } else {
                    ""
                }
            ),
            measured.or(Some(now)),
            Some(Guidance::new(
                "Requests to the exchange are failing, slow, or the live feed is down.",
                "It retries within the exchange's request budget and polls when the feed is down.",
                "Wait a few minutes; if it persists, check the exchange's status page.",
            )),
        );
    }
    reading(
        HealthItem::Exchange,
        HealthStatus::Healthy,
        format!("connected; {stats}{contact}"),
        measured.or(Some(now)),
        None,
    )
}

fn freshness(i: &HealthInputs, now: OffsetDateTime) -> HealthReading {
    if i.freshness.is_empty() {
        return reading(
            HealthItem::DataFreshness,
            HealthStatus::Unknown,
            "no data received yet".to_owned(),
            None,
            Some(Guidance::new(
                "No market data has been received yet.",
                "It is loading history and waiting for the first update.",
                "Wait for the Instance to finish starting.",
            )),
        );
    }
    let stale: Vec<&FreshnessInput> = i
        .freshness
        .iter()
        .filter(|f| !f.stale_for.is_zero())
        .collect();
    let measured = i.freshness.iter().map(|f| f.measured_at).max();
    if stale.is_empty() {
        return reading(
            HealthItem::DataFreshness,
            HealthStatus::Healthy,
            "all data fresh".to_owned(),
            measured,
            None,
        );
    }
    let longest = stale.iter().map(|f| f.stale_for).max().unwrap_or_default();
    let kinds: Vec<&str> = stale.iter().map(|f| f.kind.as_str()).collect();
    let status = if longest >= thresholds::STALE_AFTER {
        HealthStatus::Failed
    } else {
        HealthStatus::Degraded
    };
    reading(
        HealthItem::DataFreshness,
        status,
        format!(
            "{} stale for {} min",
            kinds.join(", "),
            longest.as_secs() / 60
        ),
        measured.or(Some(now)),
        Some(Guidance::new(
            "Data has not been refreshed within its tolerance.",
            "Entries are held while data is stale; open positions keep their stops.",
            "Check the exchange item above; no action is needed if it recovers by itself.",
        )),
    )
}

fn reconciliation(i: &HealthInputs) -> HealthReading {
    if i.paper {
        return reading(
            HealthItem::Reconciliation,
            HealthStatus::NotApplicable,
            "not applicable in this mode".to_owned(),
            None,
            None,
        );
    }
    match i.reconciliation {
        None => reading(
            HealthItem::Reconciliation,
            HealthStatus::Unknown,
            "no reconciliation run yet".to_owned(),
            None,
            Some(Guidance::new(
                "The Instance has not yet compared its records with the exchange.",
                "The first run happens at start.",
                "Wait for it to finish.",
            )),
        ),
        Some(r) if r.matched => reading(
            HealthItem::Reconciliation,
            HealthStatus::Healthy,
            format!("matched at {}", format_rfc3339(r.at)),
            Some(r.at),
            None,
        ),
        Some(r) => reading(
            HealthItem::Reconciliation,
            HealthStatus::Failed,
            format!("did not match at {}", format_rfc3339(r.at)),
            Some(r.at),
            Some(Guidance::new(
                "The Instance's records differ from the exchange's.",
                "Entries are blocked until the difference is understood.",
                "Open the reconciliation record linked from the alert and resolve the difference.",
            )),
        ),
    }
}

fn ai(i: &HealthInputs) -> HealthReading {
    let w = &i.ai.window;
    let guidance = || {
        Some(Guidance::new(
            "The AI provider is failing or slow.",
            "Cycles that cannot be answered hold their entries; open positions keep their stops.",
            "Check the provider's status and your credential or subscription; it retries by itself.",
        ))
    };
    if w.is_empty() {
        return match i.ai.last_known {
            Some((true, at)) => reading(
                HealthItem::AiProvider,
                HealthStatus::Healthy,
                format!(
                    "no recent requests; last known: available at {}",
                    format_rfc3339(at)
                ),
                Some(at),
                None,
            ),
            Some((false, at)) => reading(
                HealthItem::AiProvider,
                HealthStatus::Failed,
                format!(
                    "no recent requests; last known: unavailable at {}",
                    format_rfc3339(at)
                ),
                Some(at),
                guidance(),
            ),
            None if i.ai.separate_process => reading(
                HealthItem::AiProvider,
                HealthStatus::Unknown,
                "not available to this command; a running Instance's dashboard shows it".to_owned(),
                None,
                Some(Guidance::new(
                    "This command cannot see the results of AI requests.",
                    "Nothing is affected; the Instance itself tracks them.",
                    "Open the running Instance's dashboard to see the AI provider's health.",
                )),
            ),
            None => reading(
                HealthItem::AiProvider,
                HealthStatus::Unknown,
                "no request made yet".to_owned(),
                None,
                Some(Guidance::new(
                    "No AI request has been made yet.",
                    "The first cycle will make one.",
                    "Wait for the first cycle.",
                )),
            ),
        };
    }
    let measured = i.ai.last_known.map(|l| l.1);
    let stats = format!(
        "{} % of {} requests failed, median {}",
        w.failure_percent().unwrap_or(0),
        w.len(),
        seconds(w.median_latency().unwrap_or_default())
    );
    if w.last_failed(3) {
        return reading(
            HealthItem::AiProvider,
            HealthStatus::Failed,
            format!("unavailable; {stats}"),
            measured,
            guidance(),
        );
    }
    if w.failure_share_at_least(thresholds::FAILURE_SHARE_PERCENT)
        || w.median_latency()
            .is_some_and(|m| m > thresholds::AI_MEDIAN_LATENCY)
    {
        return reading(
            HealthItem::AiProvider,
            HealthStatus::Degraded,
            format!("degraded; {stats}"),
            measured,
            guidance(),
        );
    }
    reading(
        HealthItem::AiProvider,
        HealthStatus::Healthy,
        format!("available; {stats}"),
        measured,
        None,
    )
}

fn notification(i: &HealthInputs) -> HealthReading {
    let n = &i.notification;
    if !n.configured {
        return reading(
            HealthItem::Notification,
            HealthStatus::NotApplicable,
            "not configured; alerts are shown in the dashboard only".to_owned(),
            None,
            None,
        );
    }
    let last = n.last_success.map_or_else(
        || "no send yet".to_owned(),
        |t| format!("last success {}", format_rfc3339(t)),
    );
    let sender = n
        .sender
        .as_ref()
        .map_or_else(String::new, |s| format!("; sender: {s}"));
    let figure = format!(
        "configured; {last}; {} pending retries{sender}",
        n.pending_retries
    );
    let guidance = Some(Guidance::new(
        "Notifications are not reaching the channel.",
        "It keeps retrying each notification for 24 hours and tells the dashboard.",
        "Check the destination in secrets.toml and that the receiving service is up; use Send test notification.",
    ));
    if n.failing {
        reading(
            HealthItem::Notification,
            HealthStatus::Failed,
            format!("failing; {figure}"),
            n.last_success,
            guidance,
        )
    } else if n.pending_retries > 0 {
        reading(
            HealthItem::Notification,
            HealthStatus::Degraded,
            figure,
            n.last_success,
            guidance,
        )
    } else {
        reading(
            HealthItem::Notification,
            HealthStatus::Healthy,
            figure,
            n.last_success,
            None,
        )
    }
}

fn clock_offset(i: &HealthInputs) -> HealthReading {
    let Some((account, offset)) = i
        .account
        .as_ref()
        .and_then(|a| a.clock_offset_ms.map(|o| (a, o)))
    else {
        return reading(
            HealthItem::ClockOffset,
            HealthStatus::Unknown,
            "not measured".to_owned(),
            i.account.as_ref().map(|a| a.at),
            Some(Guidance::new(
                "The exchange's time could not be read.",
                "Entries wait until the clock check succeeds.",
                "Check the network connection; the check repeats every few minutes.",
            )),
        );
    };
    let figure = format!("{:.2} s (tolerance 1 s)", offset as f64 / 1000.0);
    if account.clock_beyond_tolerance().is_some() {
        reading(
            HealthItem::ClockOffset,
            HealthStatus::Degraded,
            figure,
            Some(account.at),
            Some(Guidance::new(
                "This machine's clock differs from the exchange's by more than 1 second.",
                "Entries are blocked while the offset is beyond tolerance.",
                "Turn on automatic time synchronisation on this machine.",
            )),
        )
    } else {
        reading(
            HealthItem::ClockOffset,
            HealthStatus::Healthy,
            figure,
            Some(account.at),
            None,
        )
    }
}

fn request_limit(i: &HealthInputs) -> HealthReading {
    let share = i
        .account
        .as_ref()
        .and_then(|a| a.request_share_percent().map(|s| (a, s)));
    let Some((account, share)) = share else {
        return if i.paper {
            reading(
                HealthItem::RequestLimit,
                HealthStatus::NotApplicable,
                "not applicable in this mode".to_owned(),
                None,
                None,
            )
        } else {
            reading(
                HealthItem::RequestLimit,
                HealthStatus::Unknown,
                "not measured".to_owned(),
                i.account.as_ref().map(|a| a.at),
                Some(Guidance::new(
                    "The exchange's request usage has not been measured.",
                    "Requests are paced against a fallback limit.",
                    "Wait for the first exchange request.",
                )),
            )
        };
    };
    let figure = format!(
        "{} of {} ({share} % of window)",
        account.request_used.unwrap_or(0),
        account.request_limit.unwrap_or(0)
    );
    if account.request_limit_high() {
        reading(
            HealthItem::RequestLimit,
            HealthStatus::Degraded,
            figure,
            Some(account.at),
            Some(Guidance::new(
                "The Instance has used 80 % or more of the exchange's request limit.",
                "It slows its own requests to stay within the limit.",
                "Stop other programs that use the same exchange account's API if this persists.",
            )),
        )
    } else {
        reading(
            HealthItem::RequestLimit,
            HealthStatus::Healthy,
            figure,
            Some(account.at),
            None,
        )
    }
}

/// The seven readings at `now`, in display order.
pub fn assess(inputs: &HealthInputs, now: OffsetDateTime) -> HealthReport {
    HealthReport {
        computed_at: now,
        exchange_fail_share_percent: inputs.exchange.window.failure_percent(),
        items: vec![
            exchange(inputs, now),
            freshness(inputs, now),
            reconciliation(inputs),
            ai(inputs),
            notification(inputs),
            clock_offset(inputs),
            request_limit(inputs),
        ],
    }
}
