//! The market snapshot: a serialisable projection of the market state, written by the Instance's
//! owner process to `<state>/instances/<id>.market.json` and read by `status`
//! (contracts/market-status.schema.json, research M19).
//!
//! Decimals are strings, times are RFC 3339 UTC, durations are whole seconds, clock offsets are
//! signed milliseconds. Every key the schema requires is always written (`null` when absent).

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;

use crate::audit::record::{
    CandleSnapshot, Feed as AuditFeed, Freshness, MarketSnapshot, SeriesRange, SeriesSnapshot,
    WarmUp,
};
use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
use crate::market::indicators::IndicatorValue;
use crate::paths::write_private_file_atomic;

/// `schema_version` written to and required from every snapshot.
pub const SCHEMA_VERSION: u32 = 1;

/// Decimals as strings (`"97012.10"`), never JSON numbers.
mod decimal {
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            value: &Option<Decimal>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(v) => serializer.collect_str(v),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Decimal>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|t| t.parse().map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}

use time::serde::rfc3339;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketView {
    pub schema_version: u32,
    #[serde(with = "rfc3339")]
    pub written_at: OffsetDateTime,
    /// `false` when the snapshot is older than 5 s or its owner is gone; set by the reader.
    pub current: bool,
    pub exchange: Exchange,
    pub pair: Pair,
    pub interval: Interval,
    pub rules: RulesView,
    pub warm_up: WarmUpView,
    pub feed: FeedView,
    pub last_received: LastReceivedView,
    pub book: Option<BookView>,
    pub volume: VolumeView,
    /// One entry per required series.
    pub indicators: BTreeMap<Interval, IndicatorSetView>,
    pub stale: StaleView,
    pub clock: ClockView,
    pub entries_blocked: bool,
    pub blocking_reasons: Vec<BlockingReasonView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulesView {
    #[serde(with = "decimal")]
    pub price_increment: Decimal,
    #[serde(with = "decimal")]
    pub quantity_increment: Decimal,
    #[serde(with = "decimal")]
    pub min_order_size: Decimal,
    #[serde(with = "decimal")]
    pub max_order_size: Decimal,
    #[serde(with = "decimal")]
    pub min_order_value: Decimal,
    pub fees: FeesView,
    #[serde(with = "rfc3339")]
    pub fetched_at: OffsetDateTime,
    pub age_seconds: u64,
    /// Rules older than 24 hours.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeesView {
    #[serde(with = "decimal")]
    pub maker: Decimal,
    #[serde(with = "decimal")]
    pub taker: Decimal,
    /// `exchange default tier` in this feature.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarmUpView {
    pub complete: bool,
    /// One or two series: the Instance interval and the next longer one.
    pub series: Vec<WarmUpSeriesView>,
    pub estimate_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarmUpSeriesView {
    pub interval: Interval,
    pub closed: u32,
    /// 0 to 200.
    pub remaining: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedStateView {
    Live,
    ReconnectingPolling,
    PollingOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedView {
    pub state: FeedStateView,
    pub attempt: u32,
    #[serde(with = "rfc3339::option")]
    pub next_retry_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastReceivedView {
    #[serde(with = "rfc3339::option")]
    pub bid_ask: Option<OffsetDateTime>,
    #[serde(with = "rfc3339::option")]
    pub candles: Option<OffsetDateTime>,
    #[serde(with = "rfc3339::option")]
    pub volume: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookView {
    #[serde(with = "decimal")]
    pub bid: Decimal,
    #[serde(with = "decimal")]
    pub ask: Decimal,
    #[serde(with = "decimal")]
    pub spread: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeView {
    #[serde(with = "decimal::option")]
    pub current_candle: Option<Decimal>,
    #[serde(with = "decimal::option")]
    pub last_24h: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndicatorSetView {
    #[serde(with = "rfc3339::option")]
    pub as_of: Option<OffsetDateTime>,
    pub sma20: IndicatorValue,
    pub sma50: IndicatorValue,
    pub sma200: IndicatorValue,
    pub ema12: IndicatorValue,
    pub ema26: IndicatorValue,
    pub rsi14: IndicatorValue,
    pub macd: MacdView,
    pub atr14: IndicatorValue,
    pub bollinger: BollingerView,
    pub avg_volume20: IndicatorValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MacdView {
    pub line: IndicatorValue,
    pub signal: IndicatorValue,
    pub histogram: IndicatorValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BollingerView {
    pub middle: IndicatorValue,
    pub upper: IndicatorValue,
    pub lower: IndicatorValue,
}

/// Why data is stale, in the words shown to the Operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StaleReasonView {
    #[serde(rename = "no data yet")]
    NoDataYet,
    #[serde(rename = "bid/ask older than 10 seconds")]
    BidAskOlderThan10s,
    #[serde(rename = "candle missed")]
    CandleMissed,
    #[serde(rename = "series gap")]
    SeriesGap,
    #[serde(rename = "pair not trading normally")]
    PairNotTrading,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StaleView {
    pub stale: bool,
    pub reasons: Vec<StaleReasonView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockView {
    /// `None` means unknown, which blocks.
    pub offset_ms: Option<i64>,
    #[serde(with = "rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    pub blocking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BlockingReasonView {
    #[serde(rename = "data stale")]
    DataStale,
    #[serde(rename = "clock offset beyond tolerance")]
    ClockBeyondTolerance,
    #[serde(rename = "clock offset unknown")]
    ClockUnknown,
    #[serde(rename = "insufficient history")]
    InsufficientHistory,
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("cannot access the market snapshot: {0}")]
    Io(#[from] io::Error),
    #[error("the market snapshot is not valid: {0}")]
    Invalid(#[from] serde_json::Error),
    #[error(
        "the market snapshot has schema version {found}; this program reads version {SCHEMA_VERSION}"
    )]
    UnsupportedVersion { found: u32 },
}

/// Replace the snapshot at `path` atomically; the file is owner-only (mode 0600).
pub fn write(path: &Path, view: &MarketView) -> Result<(), SnapshotError> {
    let mut json = serde_json::to_vec_pretty(view)?;
    json.push(b'\n');
    write_private_file_atomic(path, &json)?;
    Ok(())
}

/// Read the snapshot at `path`; `Ok(None)` when none was ever written.
pub fn read(path: &Path) -> Result<Option<MarketView>, SnapshotError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let view: MarketView = serde_json::from_slice(&bytes)?;
    if view.schema_version != SCHEMA_VERSION {
        return Err(SnapshotError::UnsupportedVersion {
            found: view.schema_version,
        });
    }
    Ok(Some(view))
}

/// The audit trail's by-value copy of a market view (003 research A16): decimals as strings, no
/// floats, nothing borrowed. `series` is supplied by the caller because the view carries only
/// counts, not candles.
pub fn audit_snapshot(view: &MarketView, series: Vec<SeriesSnapshot>) -> MarketSnapshot {
    let mut indicators = BTreeMap::new();
    for (interval, set) in &view.indicators {
        let mut put = |name: &str, value: IndicatorValue| {
            indicators.insert(format!("{interval}.{name}"), value.to_string());
        };
        put("sma_20", set.sma20);
        put("sma_50", set.sma50);
        put("sma_200", set.sma200);
        put("ema_12", set.ema12);
        put("ema_26", set.ema26);
        put("rsi_14", set.rsi14);
        put("macd_line", set.macd.line);
        put("macd_signal", set.macd.signal);
        put("macd_histogram", set.macd.histogram);
        put("atr_14", set.atr14);
        put("bollinger_middle", set.bollinger.middle);
        put("bollinger_upper", set.bollinger.upper);
        put("bollinger_lower", set.bollinger.lower);
        put("avg_volume_20", set.avg_volume20);
    }
    let rules = &view.rules;
    let trading_rules = BTreeMap::from([
        ("tick_size".to_owned(), rules.price_increment.to_string()),
        ("step_size".to_owned(), rules.quantity_increment.to_string()),
        ("min_qty".to_owned(), rules.min_order_size.to_string()),
        ("max_qty".to_owned(), rules.max_order_size.to_string()),
        ("min_notional".to_owned(), rules.min_order_value.to_string()),
        ("maker_fee".to_owned(), rules.fees.maker.to_string()),
        ("taker_fee".to_owned(), rules.fees.taker.to_string()),
    ]);
    let reasons = view
        .stale
        .reasons
        .iter()
        .filter_map(|r| serde_json::to_value(r).ok())
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let bid_ask_age_ms = view
        .last_received
        .bid_ask
        .map(|at| u64::try_from((view.written_at - at).whole_milliseconds().max(0)).unwrap_or(0));
    MarketSnapshot {
        pair: view.pair.to_string(),
        series,
        indicators,
        best_bid: view.book.as_ref().map(|b| b.bid.to_string()),
        best_ask: view.book.as_ref().map(|b| b.ask.to_string()),
        spread: view.book.as_ref().map(|b| b.spread.to_string()),
        recent_volume: view.volume.current_candle.map(|v| v.to_string()),
        freshness: Freshness {
            stale: view.stale.stale,
            reasons,
            bid_ask_age_ms,
        },
        warm_up: WarmUp {
            complete: view.warm_up.complete,
            remaining: view
                .warm_up
                .series
                .iter()
                .map(|s| (s.interval.to_string(), u64::from(s.remaining)))
                .collect(),
        },
        trading_rules,
        clock_offset_ms: view.clock.offset_ms,
        clock_flagged: view.clock.blocking,
        feed: match view.feed.state {
            FeedStateView::Live => AuditFeed::Live,
            FeedStateView::PollingOnly => AuditFeed::Polling,
            FeedStateView::ReconnectingPolling => AuditFeed::Down,
        },
    }
}

/// One series of the audit snapshot: its newest closed candle and the range held.
pub fn audit_series(series: &crate::market::series::CandleSeries) -> SeriesSnapshot {
    let closed = series.closed();
    SeriesSnapshot {
        interval: series.interval().to_string(),
        latest_closed: series.last_closed().map(|c| CandleSnapshot {
            open_time: c.open_time,
            close_time: c.close_time,
            open: c.open.to_string(),
            high: c.high.to_string(),
            low: c.low.to_string(),
            close: c.close.to_string(),
            volume: c.volume.to_string(),
        }),
        range: SeriesRange {
            first_open: closed
                .front()
                .map(|c| crate::clock::format_rfc3339(c.open_time)),
            last_open: closed
                .back()
                .map(|c| crate::clock::format_rfc3339(c.open_time)),
            count: closed.len() as u64,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use time::macros::datetime;

    const SCHEMA: &str = include_str!(
        "../../../../specs/002-exchange-market-data/contracts/market-status.schema.json"
    );

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn av(s: &str) -> IndicatorValue {
        IndicatorValue::Available(dec(s))
    }

    fn indicators(complete: bool) -> IndicatorSetView {
        let v = |s: &str| {
            if complete {
                av(s)
            } else {
                IndicatorValue::Unavailable
            }
        };
        IndicatorSetView {
            as_of: complete.then_some(datetime!(2026-12-20 16:00:00 UTC)),
            sma20: v("97000.12345678"),
            sma50: v("96500"),
            sma200: v("90000.5"),
            ema12: v("97010"),
            ema26: v("96990"),
            rsi14: v("55.5"),
            macd: MacdView {
                line: v("20"),
                signal: v("18.5"),
                histogram: v("1.5"),
            },
            atr14: v("120.25"),
            bollinger: BollingerView {
                middle: v("97000"),
                upper: v("98000"),
                lower: v("96000"),
            },
            avg_volume20: v("12.5"),
        }
    }

    fn view() -> MarketView {
        MarketView {
            schema_version: SCHEMA_VERSION,
            written_at: datetime!(2026-12-20 16:31:07 UTC),
            current: true,
            exchange: Exchange::Binance,
            pair: "BTC/USDT".parse().unwrap(),
            interval: Interval::H1,
            rules: RulesView {
                price_increment: dec("0.01"),
                quantity_increment: dec("0.00001"),
                min_order_size: dec("0.00001"),
                max_order_size: dec("9000"),
                min_order_value: dec("5"),
                fees: FeesView {
                    maker: dec("0.001"),
                    taker: dec("0.001"),
                    source: "exchange default tier".to_owned(),
                },
                fetched_at: datetime!(2026-12-20 16:19:07 UTC),
                age_seconds: 720,
                stale: false,
            },
            warm_up: WarmUpView {
                complete: false,
                series: vec![
                    WarmUpSeriesView {
                        interval: Interval::H1,
                        closed: 40,
                        remaining: 160,
                    },
                    WarmUpSeriesView {
                        interval: Interval::H4,
                        closed: 10,
                        remaining: 190,
                    },
                ],
                estimate_seconds: Some(2_736_000),
            },
            feed: FeedView {
                state: FeedStateView::ReconnectingPolling,
                attempt: 3,
                next_retry_at: Some(datetime!(2026-12-20 16:31:15 UTC)),
            },
            last_received: LastReceivedView {
                bid_ask: Some(datetime!(2026-12-20 16:31:06.912 UTC)),
                candles: Some(datetime!(2026-12-20 16:31:05 UTC)),
                volume: None,
            },
            book: Some(BookView {
                bid: dec("97012.10"),
                ask: dec("97012.11"),
                spread: dec("0.00000010"),
            }),
            volume: VolumeView {
                current_candle: Some(dec("12.5321")),
                last_24h: Some(dec("18234.01020000")),
            },
            indicators: BTreeMap::from([
                (Interval::H1, indicators(true)),
                (Interval::H4, indicators(false)),
            ]),
            stale: StaleView {
                stale: true,
                reasons: vec![
                    StaleReasonView::BidAskOlderThan10s,
                    StaleReasonView::CandleMissed,
                ],
            },
            clock: ClockView {
                offset_ms: Some(-42),
                checked_at: Some(datetime!(2026-12-20 16:30:00 UTC)),
                blocking: false,
            },
            entries_blocked: true,
            blocking_reasons: vec![
                BlockingReasonView::DataStale,
                BlockingReasonView::InsufficientHistory,
            ],
        }
    }

    /// A view with every optional part absent.
    fn bare_view() -> MarketView {
        MarketView {
            warm_up: WarmUpView {
                complete: true,
                series: vec![WarmUpSeriesView {
                    interval: Interval::H1,
                    closed: 200,
                    remaining: 0,
                }],
                estimate_seconds: None,
            },
            feed: FeedView {
                state: FeedStateView::Live,
                attempt: 0,
                next_retry_at: None,
            },
            last_received: LastReceivedView {
                bid_ask: None,
                candles: None,
                volume: None,
            },
            book: None,
            volume: VolumeView {
                current_candle: None,
                last_24h: None,
            },
            indicators: BTreeMap::from([(Interval::H1, indicators(false))]),
            stale: StaleView {
                stale: true,
                reasons: vec![StaleReasonView::NoDataYet],
            },
            clock: ClockView {
                offset_ms: None,
                checked_at: None,
                blocking: true,
            },
            blocking_reasons: vec![BlockingReasonView::ClockUnknown],
            ..view()
        }
    }

    // ---- a small JSON Schema checker: only the keywords market-status.schema.json uses -------

    fn resolve<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
        match schema.get("$ref").and_then(Value::as_str) {
            Some(r) => {
                let mut node = root;
                for part in r.trim_start_matches("#/").split('/') {
                    node = &node[part];
                }
                assert!(!node.is_null(), "unresolved {r}");
                node
            }
            None => schema,
        }
    }

    fn check(root: &Value, schema: &Value, value: &Value, path: &str) -> Result<(), String> {
        let schema = resolve(root, schema);
        let fail = |why: String| Err(format!("{path}: {why}"));
        if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
            let hits = options
                .iter()
                .filter(|o| check(root, o, value, path).is_ok())
                .count();
            return if hits == 1 {
                Ok(())
            } else {
                fail(format!("matches {hits} of oneOf"))
            };
        }
        if let Some(c) = schema.get("const") {
            return if c == value {
                Ok(())
            } else {
                fail(format!("expected const {c}, got {value}"))
            };
        }
        if let Some(options) = schema.get("enum").and_then(Value::as_array)
            && !options.contains(value)
        {
            return fail(format!("{value} is not one of {options:?}"));
        }
        match schema.get("type").and_then(Value::as_str) {
            Some("string") => {
                let Some(text) = value.as_str() else {
                    return fail("not a string".into());
                };
                if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
                    let ok = match pattern {
                        "^-?[0-9]+(\\.[0-9]+)?$" => {
                            let t = text.strip_prefix('-').unwrap_or(text);
                            let (int, frac) =
                                t.split_once('.').map_or((t, None), |(i, f)| (i, Some(f)));
                            let digits =
                                |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                            digits(int) && frac.is_none_or(digits)
                        }
                        "^[A-Z0-9]+/[A-Z0-9]+$" => text.split_once('/').is_some_and(|(a, b)| {
                            let ok = |s: &str| {
                                !s.is_empty()
                                    && s.bytes()
                                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                            };
                            ok(a) && ok(b)
                        }),
                        other => panic!("test checker does not support pattern {other}"),
                    };
                    if !ok {
                        return fail(format!("\"{text}\" does not match {pattern}"));
                    }
                }
                if schema.get("format").and_then(Value::as_str) == Some("date-time")
                    && crate::clock::parse_rfc3339(text).is_err()
                {
                    return fail(format!("\"{text}\" is not RFC 3339"));
                }
            }
            Some("boolean") if !value.is_boolean() => return fail("not a boolean".into()),
            Some("null") if !value.is_null() => return fail("not null".into()),
            Some("integer") => {
                let Some(n) = value.as_i64() else {
                    return fail("not an integer".into());
                };
                if schema
                    .get("minimum")
                    .and_then(Value::as_i64)
                    .is_some_and(|m| n < m)
                    || schema
                        .get("maximum")
                        .and_then(Value::as_i64)
                        .is_some_and(|m| n > m)
                {
                    return fail(format!("{n} is out of range"));
                }
            }
            Some("array") => {
                let Some(items) = value.as_array() else {
                    return fail("not an array".into());
                };
                let min = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
                let max = schema
                    .get("maxItems")
                    .and_then(Value::as_u64)
                    .map_or(usize::MAX, |m| m as usize);
                if items.len() < min || items.len() > max {
                    return fail(format!("{} items", items.len()));
                }
                if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
                    for (i, a) in items.iter().enumerate() {
                        if items[..i].contains(a) {
                            return fail(format!("duplicate item {a}"));
                        }
                    }
                }
                if let Some(item_schema) = schema.get("items") {
                    for (i, item) in items.iter().enumerate() {
                        check(root, item_schema, item, &format!("{path}[{i}]"))?;
                    }
                }
            }
            Some("object") => {
                let Some(map) = value.as_object() else {
                    return fail("not an object".into());
                };
                for key in schema
                    .get("required")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let key = key.as_str().unwrap();
                    if !map.contains_key(key) {
                        return fail(format!("missing required key \"{key}\""));
                    }
                }
                let props = schema.get("properties").and_then(Value::as_object);
                for (key, v) in map {
                    let sub = format!("{path}.{key}");
                    if let Some(names) = schema.get("propertyNames") {
                        check(
                            root,
                            names,
                            &Value::String(key.clone()),
                            &format!("{sub} (name)"),
                        )?;
                    }
                    match (
                        props.and_then(|p| p.get(key)),
                        schema.get("additionalProperties"),
                    ) {
                        (Some(s), _) => check(root, s, v, &sub)?,
                        (None, Some(Value::Bool(false))) => {
                            return fail(format!("unexpected key \"{key}\""));
                        }
                        (None, Some(s)) if s.is_object() => check(root, s, v, &sub)?,
                        (None, _) => {}
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn assert_matches_schema(value: &Value) {
        let root: Value = serde_json::from_str(SCHEMA).unwrap();
        if let Err(e) = check(&root, &root, value, "$") {
            panic!("{e}\n{}", serde_json::to_string_pretty(value).unwrap());
        }
    }

    #[test]
    fn the_checker_itself_rejects_a_bad_document() {
        let mut v = serde_json::to_value(view()).unwrap();
        assert_matches_schema(&v);
        let root: Value = serde_json::from_str(SCHEMA).unwrap();
        v.as_object_mut().unwrap().remove("clock");
        assert!(check(&root, &root, &v, "$").is_err());
        let mut v = serde_json::to_value(view()).unwrap();
        v["rules"]["price_increment"] = json!(0.01);
        assert!(check(&root, &root, &v, "$").is_err());
        let mut v = serde_json::to_value(view()).unwrap();
        v["surprise"] = json!(1);
        assert!(check(&root, &root, &v, "$").is_err());
    }

    #[test]
    fn serialised_views_satisfy_the_contract_schema() {
        for v in [view(), bare_view()] {
            let value = serde_json::to_value(&v).unwrap();
            assert_matches_schema(&value);
        }
    }

    #[test]
    fn every_top_level_required_key_is_present_with_the_documented_shape() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let value = serde_json::to_value(view()).unwrap();
        for key in schema["required"].as_array().unwrap() {
            assert!(value.get(key.as_str().unwrap()).is_some(), "missing {key}");
        }
        assert_eq!(value["schema_version"], json!(1));
        assert_eq!(value["written_at"], json!("2026-12-20T16:31:07Z"));
        assert_eq!(value["rules"]["price_increment"], json!("0.01"));
        assert_eq!(value["book"]["spread"], json!("0.00000010"));
        assert_eq!(value["volume"]["last_24h"], json!("18234.01020000"));
        assert_eq!(value["feed"]["state"], json!("reconnecting_polling"));
        assert_eq!(value["indicators"]["1h"]["sma20"], json!("97000.12345678"));
        assert_eq!(value["indicators"]["4h"]["sma20"], json!("unavailable"));
        assert_eq!(value["indicators"]["4h"]["as_of"], Value::Null);
        assert_eq!(
            value["stale"]["reasons"],
            json!(["bid/ask older than 10 seconds", "candle missed"])
        );
        assert_eq!(
            value["blocking_reasons"],
            json!(["data stale", "insufficient history"])
        );
        assert_eq!(value["clock"]["offset_ms"], json!(-42));
        assert_eq!(value["last_received"]["volume"], Value::Null);
        assert_eq!(
            value["last_received"]["bid_ask"],
            json!("2026-12-20T16:31:06.912Z")
        );
    }

    #[test]
    fn a_view_round_trips_through_an_atomic_write_and_read() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.market.json");
        assert!(read(&path).unwrap().is_none(), "no snapshot yet");
        for v in [view(), bare_view()] {
            write(&path, &v).unwrap();
            assert_eq!(read(&path).unwrap().unwrap(), v);
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let on_disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_matches_schema(&on_disk);
        assert_eq!(
            std::fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "temporary file left behind"
        );
    }

    #[test]
    fn a_newer_schema_version_or_garbage_is_refused_not_misread() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.market.json");
        let mut v = view();
        v.schema_version = 2;
        write(&path, &v).unwrap();
        assert!(matches!(
            read(&path),
            Err(SnapshotError::UnsupportedVersion { found: 2 })
        ));
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(matches!(read(&path), Err(SnapshotError::Invalid(_))));
    }
}
