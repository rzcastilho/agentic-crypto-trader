//! The bounded Agent Snapshot: the only market view an agent is given (data-model.md §3).
//!
//! It is built by value at the moment of the close from closed candles only, so what the agents
//! saw is exactly what the record stores. It names no mode, account, credential or exchange
//! balance (FR-013, FR-032).

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use time::OffsetDateTime;

use super::roles::{NewsStatus, TrustLevel};
use crate::audit::record::NoActionReason;
use crate::clock::format_rfc3339;
use crate::execution::position::PositionSnapshot;
use crate::market::driver::CandleClose;
use crate::news::flags::{self, Relevance};
use crate::news::{NewsError, RawNews};

/// Most announcements shown.
pub const MAX_NEWS_ITEMS: usize = 20;
/// Largest serialised snapshot before the oldest candles and news are dropped (FR-010).
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024;
/// Hours of news looked back over.
pub const NEWS_WINDOW_HOURS: u32 = 24;
/// The system's note on a removal notice whose headline does not say which pairs it removes.
pub const UNNAMED_NOTE: &str =
    "affected pairs not listed in headline; this pair may or may not be among them";
/// Longest excerpt or headline shown.
pub const MAX_NEWS_TEXT_CHARS: usize = 1_000;
const UNAVAILABLE: &str = "unavailable";

/// What the cycle runner hands the builder besides the close itself.
#[derive(Debug, Clone)]
pub struct SnapshotInputs {
    pub capital: Decimal,
    pub risk_per_trade: Decimal,
    pub slippage: Decimal,
    pub news_status: NewsStatus,
    /// Already assessed items (relevance, severity, trust, flags).
    pub news_items: Vec<Value>,
    /// Up to five, newest last: `{record_id, candle_close_time, outcome, reason}`.
    pub recent_decisions: Vec<Value>,
}

/// The snapshot as a JSON value: stored verbatim in the record, sent to the agents without its
/// `evidence_keys`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSnapshot {
    pub value: Value,
}

/// What the news source's answer becomes in the snapshot (data-model.md DM-4).
///
/// An error is `unavailable` and never blocks the cycle. Otherwise only announcements that concern
/// the pair ([`flags::relevance`]) and were published in the last [`NEWS_WINDOW_HOURS`] (and not in
/// the future) are kept, oldest first, newest [`MAX_NEWS_ITEMS`] only. Every item is marked
/// untrusted and carries its system-assessed severity and instruction flag; the source's own
/// say-so about importance is never used.
pub fn news_inputs(
    answer: Result<Vec<RawNews>, NewsError>,
    base: &str,
    quote: &str,
    now: OffsetDateTime,
) -> (NewsStatus, Vec<Value>) {
    let Ok(raw) = answer else {
        return (NewsStatus::Unavailable, Vec::new());
    };
    let since = now - time::Duration::hours(i64::from(NEWS_WINDOW_HOURS));
    let mut relevant: Vec<(&RawNews, Relevance)> = raw
        .iter()
        .filter(|n| n.published_at >= since && n.published_at <= now)
        .filter_map(|n| flags::relevance(n, base, quote).map(|r| (n, r)))
        .collect();
    relevant.sort_by_key(|(n, _)| n.published_at);
    let skip = relevant.len().saturating_sub(MAX_NEWS_ITEMS);
    let items: Vec<Value> = relevant
        .into_iter()
        .skip(skip)
        .map(|(n, relevance)| news_item(n, relevance, now))
        .collect();
    if items.is_empty() {
        (NewsStatus::Empty, items)
    } else {
        (NewsStatus::Available, items)
    }
}

fn news_item(news: &RawNews, relevance: Relevance, now: OffsetDateTime) -> Value {
    let matches = flags::injection_matches(&format!("{}\n{}", news.headline, news.excerpt));
    let text = |s: &str| s.chars().take(MAX_NEWS_TEXT_CHARS).collect::<String>();
    json!({
        "source": "binance-announcements",
        "published_at": format_rfc3339(news.published_at),
        "received_at": format_rfc3339(now),
        "headline": text(&news.headline),
        "excerpt": text(&news.excerpt),
        "assets": news.assets,
        "severity": flags::severity(&news.headline),
        "note": (relevance == Relevance::Unnamed).then_some(UNNAMED_NOTE),
        "trust": TrustLevel::ExchangeOfficial,
        "untrusted": true,
        "instruction_flag": !matches.is_empty(),
        "flag_matches": matches,
    })
}

/// Indexes of the items of `news.items` that matched an instruction pattern.
pub fn flagged_indexes(snapshot: &Value) -> Vec<usize> {
    snapshot
        .pointer("/news/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .enumerate()
                .filter(|(_, i)| i["instruction_flag"] == Value::Bool(true))
                .map(|(index, _)| index)
                .collect()
        })
        .unwrap_or_default()
}

/// Build the snapshot of `close`.
pub fn build(close: &CandleClose, inputs: &SnapshotInputs) -> AgentSnapshot {
    let view = &close.view;
    let interval = view.interval;
    let mut evidence: Map<String, Value> = Map::new();
    let mut shown = |key: &str, value: String| {
        evidence.insert(key.to_owned(), Value::String(value));
    };

    let mut candles = Map::new();
    let mut indicators = Map::new();
    let wanted = std::iter::once(interval).chain(interval.next_longer());
    for series in wanted {
        let Some(shown_series) = close.candles.get(&series) else {
            continue;
        };
        candles.insert(
            series.to_string(),
            Value::Array(shown_series.candles.clone()),
        );
        for (name, entry) in &shown_series.indicators {
            if let Some(latest) = entry.get("latest").and_then(Value::as_str) {
                shown(&format!("{series}.{name}"), latest.to_owned());
            }
        }
        indicators.insert(
            series.to_string(),
            Value::Object(shown_series.indicators.clone()),
        );
        if let Some(last) = &shown_series.last_close {
            shown(&format!("candles.{series}.close"), last.clone());
        }
    }

    let book = view.book.as_ref().map_or_else(
        || json!({"best_bid": UNAVAILABLE, "best_ask": UNAVAILABLE, "spread": UNAVAILABLE}),
        |b| {
            shown("book.best_bid", b.bid.to_string());
            shown("book.best_ask", b.ask.to_string());
            shown("book.spread", b.spread.to_string());
            json!({
                "best_bid": b.bid.to_string(),
                "best_ask": b.ask.to_string(),
                "spread": b.spread.to_string(),
            })
        },
    );
    let volume_24h = view
        .volume
        .last_24h
        .map_or_else(|| UNAVAILABLE.to_owned(), |v| v.to_string());
    shown("volume_24h", volume_24h.clone());
    shown("capital", inputs.capital.to_string());
    shown("risk_per_trade", inputs.risk_per_trade.to_string());
    let fee_rate = view.rules.fees.taker.to_string();
    shown("fee_rate", fee_rate.clone());
    shown("slippage", inputs.slippage.to_string());

    let mut value = json!({
        "pair": view.pair.to_string(),
        "interval": interval.to_string(),
        "candles": candles,
        "indicators": indicators,
        "book": book,
        "volume_24h": volume_24h,
        "position": "none",
        "capital": inputs.capital.to_string(),
        "risk_per_trade": inputs.risk_per_trade.to_string(),
        "fee_rate": fee_rate,
        "slippage": inputs.slippage.to_string(),
        "rules": {
            "quantity_increment": view.rules.quantity_increment.to_string(),
            "price_increment": view.rules.price_increment.to_string(),
            "min_order_size": view.rules.min_order_size.to_string(),
            "min_order_value": view.rules.min_order_value.to_string(),
        },
        "news": {
            "status": inputs.news_status,
            "window_hours": NEWS_WINDOW_HOURS,
            "items": inputs.news_items.iter().rev().take(MAX_NEWS_ITEMS).rev().collect::<Vec<_>>(),
        },
        "recent_decisions": inputs.recent_decisions,
        "evidence_keys": evidence,
        "truncation": Value::Null,
    });
    truncate(&mut value);
    AgentSnapshot { value }
}

/// Over 64 KiB: drop the oldest candles of every series, ten at a time, then the oldest news,
/// and say what was dropped (FR-010).
fn truncate(value: &mut Value) {
    let mut candles_dropped: BTreeMap<String, u64> = BTreeMap::new();
    let mut news_dropped = 0_u64;
    while value.to_string().len() > MAX_SNAPSHOT_BYTES {
        let mut progressed = false;
        if let Some(series) = value.get_mut("candles").and_then(Value::as_object_mut) {
            for (name, list) in series.iter_mut() {
                if let Some(list) = list.as_array_mut()
                    && list.len() > 10
                {
                    list.drain(..10);
                    *candles_dropped.entry(name.clone()).or_default() += 10;
                    progressed = true;
                }
            }
        }
        if !progressed
            && let Some(items) = value
                .pointer_mut("/news/items")
                .and_then(Value::as_array_mut)
            && !items.is_empty()
        {
            items.remove(0);
            news_dropped += 1;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    if !candles_dropped.is_empty() || news_dropped > 0 {
        value["truncation"] =
            json!({"candles_dropped": candles_dropped, "news_dropped": news_dropped});
    }
}

impl AgentSnapshot {
    /// `{key: shown_string}` for every figure an agent may cite; `Null` when absent.
    pub fn evidence_keys(&self) -> &Value {
        self.value.get("evidence_keys").unwrap_or(&Value::Null)
    }

    /// Shows the agents the position the Executor holds and the cash free to enter with, as a
    /// read-only view (FR-022). Flat leaves `position` as `none`; the figures an agent may cite
    /// join the evidence index.
    pub fn show_position(&mut self, snapshot: &PositionSnapshot) {
        let shown = |value: &Decimal| value.to_string();
        let mut cited: Vec<(&str, String)> = vec![("cash_free", shown(&snapshot.cash_free))];
        self.value["cash_free"] = Value::String(shown(&snapshot.cash_free));
        self.value["position"] = match &snapshot.position {
            None => Value::String("none".to_owned()),
            Some(position) => {
                cited.extend([
                    ("position.quantity", shown(&position.quantity)),
                    ("position.average_entry", shown(&position.average_entry)),
                    ("position.stop_price", shown(&position.stop_price)),
                    ("position.unrealized", shown(&position.unrealized)),
                ]);
                if let Some(target) = &position.target_price {
                    cited.push(("position.target_price", shown(target)));
                }
                json!({
                    "quantity": shown(&position.quantity),
                    "average_entry": shown(&position.average_entry),
                    "stop_price": shown(&position.stop_price),
                    "target_price": position.target_price.as_ref().map(shown),
                    "unrealized": shown(&position.unrealized),
                    "cash_free": shown(&snapshot.cash_free),
                })
            }
        };
        if let Some(evidence) = self
            .value
            .get_mut("evidence_keys")
            .and_then(Value::as_object_mut)
        {
            for (key, text) in cited {
                evidence.insert(key.to_owned(), Value::String(text));
            }
        }
    }

    /// Limits the cycle to position actions: the agents are told, and an entry the Strategist
    /// proposes anyway is discarded for `reason` (FR-023, FR-026).
    pub fn limit_to_position_actions(&mut self, reason: NoActionReason) {
        self.value["allowed_outcomes"] = Value::String("position_actions_only".to_owned());
        self.value["entries_not_permitted"] = serde_json::to_value(reason).unwrap_or(Value::Null);
    }

    /// Why an entry is not allowed in this cycle, when the cycle is limited to position actions.
    pub fn entries_barred(&self) -> Option<NoActionReason> {
        serde_json::from_value(self.value.get("entries_not_permitted")?.clone()).ok()
    }

    /// Whether the Instance holds a position (`none` while flat).
    pub fn position_open(&self) -> bool {
        self.value.get("position").is_some_and(|p| p != "none")
    }

    fn text(&self, pointer: &str) -> Option<&str> {
        self.value.pointer(pointer).and_then(Value::as_str)
    }

    fn decimal(&self, pointer: &str) -> Option<Decimal> {
        self.text(pointer)?.parse().ok()
    }

    pub fn best_ask(&self) -> Option<Decimal> {
        self.decimal("/book/best_ask")
    }

    pub fn capital(&self) -> Option<Decimal> {
        self.decimal("/capital")
    }

    pub fn fee_rate(&self) -> Option<Decimal> {
        self.decimal("/fee_rate")
    }

    pub fn slippage(&self) -> Option<Decimal> {
        self.decimal("/slippage")
    }

    pub fn risk_per_trade(&self) -> Option<Decimal> {
        self.decimal("/risk_per_trade")
    }

    pub fn rule(&self, name: &str) -> Option<Decimal> {
        self.decimal(&format!("/rules/{name}"))
    }

    /// Serialised size of the part the agents see.
    pub fn bytes(&self) -> u64 {
        u64::try_from(self.agent_view().to_string().len()).unwrap_or(u64::MAX)
    }

    /// The snapshot without the `evidence_keys` index (the gateway removes it again on send).
    pub fn agent_view(&self) -> Value {
        let mut value = self.value.clone();
        if let Some(map) = value.as_object_mut() {
            map.remove("evidence_keys");
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_position_block_shows_the_real_position_and_the_free_cash() {
        use crate::execution::position::PositionView;
        let dec = |text: &str| text.parse::<Decimal>().unwrap();
        let mut snapshot = AgentSnapshot {
            value: json!({"position": "none", "evidence_keys": {}}),
        };
        assert!(!snapshot.position_open());
        snapshot.show_position(&PositionSnapshot {
            position: Some(PositionView {
                quantity: dec("0.6"),
                average_entry: dec("100.2"),
                stop_price: dec("98"),
                target_price: Some(dec("104")),
                unrealized: dec("-0.12"),
            }),
            pending_entry: false,
            entry_orders: Vec::new(),
            cash_free: dec("939.88"),
        });
        assert!(snapshot.position_open());
        assert_eq!(snapshot.value["position"]["quantity"], "0.6");
        assert_eq!(snapshot.value["position"]["target_price"], "104");
        assert_eq!(snapshot.value["cash_free"], "939.88");
        assert_eq!(snapshot.evidence_keys()["position.stop_price"], "98");
        snapshot.show_position(&PositionSnapshot {
            position: None,
            pending_entry: false,
            entry_orders: Vec::new(),
            cash_free: dec("1000"),
        });
        assert!(!snapshot.position_open());
    }

    #[test]
    fn unavailable_news_is_stated_and_position_is_none() {
        // Built in tests/agent_cycle.rs with a full market; here only the truncation rule.
        let mut value = json!({
            "candles": {"1h": (0..3000).map(|i| json!({"open": i.to_string(), "pad": "x".repeat(40)})).collect::<Vec<_>>()},
            "news": {"items": []},
            "truncation": null,
        });
        truncate(&mut value);
        assert!(value.to_string().len() <= MAX_SNAPSHOT_BYTES + 200);
        assert!(
            value["truncation"]["candles_dropped"]["1h"]
                .as_u64()
                .unwrap()
                > 0
        );
    }
}
