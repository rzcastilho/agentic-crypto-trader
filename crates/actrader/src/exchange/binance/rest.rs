//! REST client, DTOs, and mapping to neutral types (research M5). DTOs declare only the fields
//! this adapter reads and tolerate unknown ones.

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::Url;
use rust_decimal::Decimal;
use serde::Deserialize;
use time::{Duration as TimeDuration, OffsetDateTime};

use super::budget::RequestBudget;
use super::errors;
use crate::domain::interval::Interval;
use crate::domain::pair::Pair;
use crate::exchange::error::ExchangeError;
use crate::exchange::types::{
    Candle, CandleRange, FeeSchedule, FeeSource, RawCandle, TradingRules,
};
use crate::outcomes::OutcomeRecorder;

/// Longest a request may wait for the budget before it fails as rate limited.
const BUDGET_DEADLINE: Duration = Duration::from_secs(65);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The documented spot kline interval set; the exchange exposes no endpoint for it.
const OFFERED_INTERVALS: [&str; 16] = [
    "1s", "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1d", "3d", "1w",
    "1M",
];

/// The exchange's offered intervals restricted to the product's supported set.
pub fn offered_intervals() -> BTreeSet<Interval> {
    Interval::ALL
        .into_iter()
        .filter(|i| OFFERED_INTERVALS.contains(&i.as_str()))
        .collect()
}

/// Constant standard-tier fees (spec Clarifications): 0.1 % maker and taker.
pub fn default_fees() -> FeeSchedule {
    FeeSchedule {
        maker: Decimal::new(1, 3),
        taker: Decimal::new(1, 3),
        source: FeeSource::ExchangeDefaultTier,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeInfo {
    #[serde(default)]
    pub rate_limits: Vec<RateLimit>,
    #[serde(default)]
    pub symbols: Vec<SymbolInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub rate_limit_type: String,
    pub interval: String,
    pub interval_num: u32,
    pub limit: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolInfo {
    pub symbol: String,
    pub status: String,
    pub base_asset: String,
    pub quote_asset: String,
    #[serde(default)]
    pub is_spot_trading_allowed: bool,
    #[serde(default)]
    pub filters: Vec<Filter>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    pub filter_type: String,
    pub tick_size: Option<String>,
    pub step_size: Option<String>,
    pub min_qty: Option<String>,
    pub max_qty: Option<String>,
    pub min_notional: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerTime {
    server_time: i64,
}

impl ExchangeInfo {
    /// The per-minute request-weight limit, when reported.
    pub fn weight_limit(&self) -> Option<u32> {
        self.rate_limits
            .iter()
            .find(|l| {
                l.rate_limit_type == "REQUEST_WEIGHT"
                    && l.interval == "MINUTE"
                    && l.interval_num == 1
            })
            .map(|l| l.limit)
    }
}

fn decimal(text: Option<&String>, what: &str) -> Result<Decimal, ExchangeError> {
    let text =
        text.ok_or_else(|| ExchangeError::malformed(format!("trading rule {what} is missing")))?;
    Decimal::from_str(text)
        .map(|d| d.normalize())
        .map_err(|_| ExchangeError::malformed(format!("trading rule {what} is not a number")))
}

impl SymbolInfo {
    /// Tradable on spot ⇔ trading status and spot trading allowed.
    pub fn tradable_spot(&self) -> bool {
        self.status == "TRADING" && self.is_spot_trading_allowed
    }

    fn filter(&self, kinds: &[&str]) -> Option<&Filter> {
        self.filters
            .iter()
            .find(|f| kinds.contains(&f.filter_type.as_str()))
    }

    /// Trading rules for `pair`, parsed from the exchange's strings into exact decimals.
    pub fn rules(
        &self,
        pair: &Pair,
        fetched_at: OffsetDateTime,
    ) -> Result<TradingRules, ExchangeError> {
        let price = self
            .filter(&["PRICE_FILTER"])
            .ok_or_else(|| ExchangeError::malformed("trading rule price step is missing"))?;
        let lot = self
            .filter(&["LOT_SIZE"])
            .ok_or_else(|| ExchangeError::malformed("trading rule order size is missing"))?;
        let min_order_value = match self.filter(&["NOTIONAL", "MIN_NOTIONAL"]) {
            Some(f) => decimal(f.min_notional.as_ref(), "minimum order value")?,
            None => Decimal::ZERO,
        };
        Ok(TradingRules {
            pair: pair.clone(),
            price_increment: decimal(price.tick_size.as_ref(), "price step")?,
            quantity_increment: decimal(lot.step_size.as_ref(), "quantity step")?,
            min_order_size: decimal(lot.min_qty.as_ref(), "minimum order size")?,
            max_order_size: decimal(lot.max_qty.as_ref(), "maximum order size")?,
            min_order_value,
            fees: default_fees(),
            fetched_at,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BookTicker {
    bid_price: String,
    ask_price: String,
}

#[derive(Debug, Deserialize)]
struct Ticker24h {
    /// Base asset traded over the rolling 24 hours.
    volume: String,
}

fn parse_decimal(text: &str) -> Result<Decimal, ExchangeError> {
    Decimal::from_str(text).map_err(|_| errors::unreadable_body())
}

/// Public REST access with budget pacing and neutral error mapping.
pub struct RestClient {
    http: reqwest::Client,
    base: Url,
    budget: Arc<RequestBudget>,
    reachable: AtomicBool,
    outcomes: Arc<OutcomeRecorder>,
}

impl RestClient {
    pub fn new(
        base: Url,
        budget: Arc<RequestBudget>,
        outcomes: Arc<OutcomeRecorder>,
    ) -> Result<Self, ExchangeError> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("actrader/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| ExchangeError::unreachable("cannot set up a secure connection"))?;
        Ok(Self {
            http,
            base,
            budget,
            reachable: AtomicBool::new(true),
            outcomes,
        })
    }

    pub fn reachable(&self) -> bool {
        self.reachable.load(Ordering::Relaxed)
    }

    pub fn outcomes(&self) -> Arc<OutcomeRecorder> {
        Arc::clone(&self.outcomes)
    }

    /// One request, its outcome recorded for the health panel. Time spent waiting for the
    /// request budget is not the exchange's latency and is left out.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<String, ExchangeError> {
        self.budget.acquire(BUDGET_DEADLINE).await?;
        let started = std::time::Instant::now();
        let result = self.send(path, query).await;
        let served = result.as_ref().err().is_none_or(|e| !e.is_outage());
        self.outcomes.record(served, started.elapsed());
        result
    }

    async fn send(&self, path: &str, query: &[(&str, &str)]) -> Result<String, ExchangeError> {
        let url = format!("{}/{path}", self.base.as_str().trim_end_matches('/'));
        let response = match self.http.get(url).query(query).send().await {
            Ok(r) => r,
            Err(e) => {
                self.reachable.store(false, Ordering::Relaxed);
                return Err(errors::transport(e.is_timeout()));
            }
        };
        self.reachable.store(true, Ordering::Relaxed);
        let status = response.status().as_u16();
        tracing::debug!(path, status, "exchange request answered");
        tracing::trace!(?query, "exchange request parameters");
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        if let Some(used) = header("x-mbx-used-weight-1m") {
            self.budget
                .record_used(u32::try_from(used).unwrap_or(u32::MAX));
        }
        let retry_after = header("retry-after");
        if let Some(seconds) = retry_after {
            self.budget.record_retry_after(seconds);
        }
        let body = response
            .text()
            .await
            .map_err(|e| errors::transport(e.is_timeout()))?;
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            Err(errors::from_response(status, &body))
        }
    }

    /// `symbol = None` fetches the full list.
    pub async fn exchange_info(&self, symbol: Option<&str>) -> Result<ExchangeInfo, ExchangeError> {
        let body = match symbol {
            Some(symbol) => {
                self.get("api/v3/exchangeInfo", &[("symbol", symbol)])
                    .await?
            }
            None => self.get("api/v3/exchangeInfo", &[]).await?,
        };
        let info: ExchangeInfo =
            serde_json::from_str(&body).map_err(|_| errors::unreadable_body())?;
        if let Some(limit) = info.weight_limit() {
            self.budget.set_limit(limit);
        }
        Ok(info)
    }

    pub async fn server_time(&self) -> Result<OffsetDateTime, ExchangeError> {
        let body = self.get("api/v3/time", &[]).await?;
        let parsed: ServerTime =
            serde_json::from_str(&body).map_err(|_| errors::unreadable_body())?;
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(parsed.server_time) * 1_000_000)
            .map_err(|_| errors::unreadable_body())
    }

    /// Best bid and ask for `symbol` as exact decimals (weight 2).
    pub async fn book_ticker(&self, symbol: &str) -> Result<(Decimal, Decimal), ExchangeError> {
        let body = self
            .get("api/v3/ticker/bookTicker", &[("symbol", symbol)])
            .await?;
        let parsed: BookTicker =
            serde_json::from_str(&body).map_err(|_| errors::unreadable_body())?;
        Ok((
            parse_decimal(&parsed.bid_price)?,
            parse_decimal(&parsed.ask_price)?,
        ))
    }

    /// Base-asset volume over the rolling 24 hours for `symbol` (weight 2).
    pub async fn volume_24h(&self, symbol: &str) -> Result<Decimal, ExchangeError> {
        let body = self
            .get("api/v3/ticker/24hr", &[("symbol", symbol)])
            .await?;
        let parsed: Ticker24h =
            serde_json::from_str(&body).map_err(|_| errors::unreadable_body())?;
        parse_decimal(&parsed.volume)
    }

    /// Raw kline rows for `symbol` (weight 2 per request).
    pub async fn klines(
        &self,
        symbol: &str,
        interval: Interval,
        range: CandleRange,
    ) -> Result<Vec<Vec<serde_json::Value>>, ExchangeError> {
        let limit = range.count().to_string();
        let start;
        let mut query = vec![
            ("symbol", symbol),
            ("interval", interval.as_str()),
            ("limit", limit.as_str()),
        ];
        if let CandleRange::From { start: from, .. } = range {
            start = (from.unix_timestamp_nanos() / 1_000_000).to_string();
            query.push(("startTime", start.as_str()));
        }
        let body = self.get("api/v3/klines", &query).await?;
        serde_json::from_str(&body).map_err(|_| errors::unreadable_body())
    }
}

fn kline_text(row: &[serde_json::Value], at: usize) -> Option<Decimal> {
    Decimal::from_str(row.get(at)?.as_str()?).ok()
}

/// One kline row → a validated candle. A row that is unreadable or breaks the candle rules is
/// `Malformed`. `closed` holds when the candle's end is not after the exchange time.
fn kline_candle(
    interval: Interval,
    row: &[serde_json::Value],
    exchange_now: OffsetDateTime,
) -> Result<Candle, ExchangeError> {
    let unreadable = || ExchangeError::malformed("a candle row could not be read");
    let open_ms = row
        .first()
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(unreadable)?;
    let open_time = OffsetDateTime::from_unix_timestamp_nanos(i128::from(open_ms) * 1_000_000)
        .map_err(|_| unreadable())?;
    let close_time = open_time + TimeDuration::seconds(interval.duration().as_secs() as i64);
    Candle::new(RawCandle {
        interval,
        open_time,
        close_time,
        open: kline_text(row, 1).ok_or_else(unreadable)?,
        high: kline_text(row, 2).ok_or_else(unreadable)?,
        low: kline_text(row, 3).ok_or_else(unreadable)?,
        close: kline_text(row, 4).ok_or_else(unreadable)?,
        volume: kline_text(row, 5).ok_or_else(unreadable)?,
        closed: close_time <= exchange_now,
    })
}

/// Map kline rows to candles ordered by open time, one per open time (the later row wins).
/// Invalid rows are dropped; if rows came back and none was usable the page is `Malformed`
/// (contracts/exchange-adapter.md rule 6).
pub fn map_klines(
    interval: Interval,
    rows: &[Vec<serde_json::Value>],
    exchange_now: OffsetDateTime,
) -> Result<Vec<Candle>, ExchangeError> {
    let mut by_open = std::collections::BTreeMap::new();
    let mut failure = None;
    for row in rows {
        match kline_candle(interval, row, exchange_now) {
            Ok(candle) => {
                by_open.insert(candle.open_time, candle);
            }
            Err(error) => {
                tracing::warn!(%error, "dropping an invalid candle");
                failure = Some(error);
            }
        }
    }
    match failure {
        Some(error) if by_open.is_empty() => Err(error),
        _ => Ok(by_open.into_values().collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const INFO: &str = r#"{
      "timezone": "UTC",
      "rateLimits": [
        {"rateLimitType":"REQUEST_WEIGHT","interval":"MINUTE","intervalNum":1,"limit":6000},
        {"rateLimitType":"ORDERS","interval":"SECOND","intervalNum":10,"limit":100}
      ],
      "symbols": [{
        "symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT",
        "isSpotTradingAllowed":true,"somethingNew":1,
        "filters":[
          {"filterType":"PRICE_FILTER","minPrice":"0.01","maxPrice":"1000000.00","tickSize":"0.01000000"},
          {"filterType":"LOT_SIZE","minQty":"0.00001000","maxQty":"9000.00000000","stepSize":"0.00001000"},
          {"filterType":"NOTIONAL","minNotional":"5.00000000","applyMinToMarket":true}
        ]
      },{
        "symbol":"XYZUSDT","status":"BREAK","baseAsset":"XYZ","quoteAsset":"USDT",
        "isSpotTradingAllowed":true,"filters":[]
      }]
    }"#;

    fn info() -> ExchangeInfo {
        serde_json::from_str(INFO).unwrap()
    }

    #[test]
    fn unknown_fields_are_tolerated_and_the_weight_limit_is_read() {
        assert_eq!(info().weight_limit(), Some(6000));
        assert_eq!(info().symbols.len(), 2);
    }

    #[test]
    fn tradable_means_trading_status_and_spot_allowed() {
        let info = info();
        assert!(info.symbols[0].tradable_spot());
        assert!(!info.symbols[1].tradable_spot());
        let mut no_spot = info.symbols.into_iter().next().unwrap();
        no_spot.is_spot_trading_allowed = false;
        assert!(!no_spot.tradable_spot());
    }

    #[test]
    fn rules_parse_exact_decimals_without_trailing_zeros() {
        let at = datetime!(2026-12-20 12:00:00 UTC);
        let pair: Pair = "BTC/USDT".parse().unwrap();
        let rules = info().symbols[0].rules(&pair, at).unwrap();
        assert_eq!(rules.price_increment.to_string(), "0.01");
        assert_eq!(rules.quantity_increment.to_string(), "0.00001");
        assert_eq!(rules.min_order_size.to_string(), "0.00001");
        assert_eq!(rules.max_order_size.to_string(), "9000");
        assert_eq!(rules.min_order_value.to_string(), "5");
        assert_eq!(rules.fetched_at, at);
        assert_eq!(rules.fees, default_fees());
    }

    #[test]
    fn missing_filters_are_malformed() {
        let pair: Pair = "XYZ/USDT".parse().unwrap();
        let err = info().symbols[1]
            .rules(&pair, datetime!(2026-12-20 12:00:00 UTC))
            .unwrap_err();
        assert_eq!(err.reason, Some(crate::exchange::ErrorReason::Malformed));
    }

    #[test]
    fn fees_are_the_constant_default_tier() {
        let fees = default_fees();
        assert_eq!(fees.maker.to_string(), "0.001");
        assert_eq!(fees.taker.to_string(), "0.001");
        assert_eq!(fees.source, FeeSource::ExchangeDefaultTier);
    }

    #[test]
    fn recorded_ticker_answers_parse_to_exact_decimals() {
        let book: BookTicker = serde_json::from_str(include_str!(
            "../../../tests/fixtures/binance/book_ticker.json"
        ))
        .unwrap();
        assert_eq!(
            parse_decimal(&book.bid_price).unwrap().to_string(),
            "97012.10000000"
        );
        let day: Ticker24h = serde_json::from_str(include_str!(
            "../../../tests/fixtures/binance/ticker_24hr.json"
        ))
        .unwrap();
        assert_eq!(
            parse_decimal(&day.volume).unwrap().to_string(),
            "18234.01020000"
        );
        assert!(parse_decimal("abc").is_err());
    }

    #[test]
    fn offered_intervals_are_the_product_set() {
        assert_eq!(offered_intervals().len(), Interval::ALL.len());
    }

    fn row(open_ms: i64, o: &str, h: &str, l: &str, c: &str, v: &str) -> Vec<serde_json::Value> {
        serde_json::from_str(&format!(
            r#"[{open_ms},"{o}","{h}","{l}","{c}","{v}",{},"0",1,"0","0","0"]"#,
            open_ms + 3_599_999
        ))
        .unwrap()
    }

    const H: i64 = 3_600_000;
    const T: i64 = 1_766_232_000_000; // 2025-12-20T12:00:00Z

    fn at(ms: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).unwrap()
    }

    #[test]
    fn klines_are_ordered_unique_and_only_finished_candles_are_closed() {
        let rows = vec![
            row(T + H, "10", "12", "9", "11", "5"),
            row(T, "10", "11", "9", "10.5", "4"),
            row(T + H, "10", "12", "9", "11", "5"),
            row(T + 2 * H, "11", "12", "10", "11.5", "1"),
        ];
        // Exchange time is half way through the third candle.
        let candles = map_klines(Interval::H1, &rows, at(T + 2 * H + H / 2)).unwrap();
        let opens: Vec<_> = candles.iter().map(|c| c.open_time).collect();
        assert_eq!(opens, vec![at(T), at(T + H), at(T + 2 * H)]);
        let closed: Vec<_> = candles.iter().map(|c| c.closed).collect();
        assert_eq!(closed, vec![true, true, false]);
        assert_eq!(candles[0].close.to_string(), "10.5");
        assert_eq!(candles[0].close_time, at(T + H));
    }

    #[test]
    fn a_candle_ending_exactly_at_exchange_time_is_closed() {
        let rows = vec![row(T, "10", "11", "9", "10.5", "4")];
        let candles = map_klines(Interval::H1, &rows, at(T + H)).unwrap();
        assert!(candles[0].closed);
        let candles = map_klines(Interval::H1, &rows, at(T + H - 1)).unwrap();
        assert!(!candles[0].closed);
    }

    #[test]
    fn invalid_rows_are_dropped_and_an_all_invalid_page_is_malformed() {
        let rows = vec![
            row(T, "10", "11", "9", "10.5", "4"),
            row(T + H, "10", "9", "9", "11", "5"),
            row(T + 2 * H, "x", "12", "10", "11.5", "1"),
        ];
        let candles = map_klines(Interval::H1, &rows, at(T + 5 * H)).unwrap();
        assert_eq!(candles.len(), 1);
        let err = map_klines(Interval::H1, &rows[1..], at(T + 5 * H)).unwrap_err();
        assert_eq!(err.reason, Some(crate::exchange::ErrorReason::Malformed));
        assert!(map_klines(Interval::H1, &[], at(T)).unwrap().is_empty());
    }

    #[test]
    fn a_misaligned_open_time_is_dropped() {
        let rows = vec![row(T + 1_000, "10", "11", "9", "10.5", "4")];
        assert!(map_klines(Interval::H1, &rows, at(T + 5 * H)).is_err());
    }
}
