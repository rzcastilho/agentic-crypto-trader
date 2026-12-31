//! The Binance adapter over public endpoints (no credential). The only place in the crate that
//! names exchange symbols, URLs, or numeric codes (Constitution IV, SC-008).

mod budget;
mod errors;
mod rest;
mod stream;
mod symbols;

use std::sync::{Arc, Mutex, MutexGuard};

use reqwest::Url;
use rust_decimal::Decimal;
use time::OffsetDateTime;

use self::budget::RequestBudget;
use self::rest::RestClient;
use self::symbols::SymbolMap;
use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
use crate::exchange::ExchangeAdapter;
use crate::exchange::error::{AdapterHealth, ErrorCategory, ErrorReason, ExchangeError};
use crate::exchange::types::{
    BookTop, CandlePage, CandleRange, Capabilities, ExchangeTime, LiveFeed, NotYetProvided,
    PairListing, RecentVolume, TradingRules,
};
use crate::outcomes::OutcomeRecorder;

pub const REST_URL_VAR: &str = "ACTRADER_BINANCE_REST_URL";
pub const STREAM_URL_VAR: &str = "ACTRADER_BINANCE_STREAM_URL";

const DEFAULT_REST_URL: &str = "https://api.binance.com";
const DEFAULT_STREAM_URL: &str = "wss://stream.binance.com:9443";

/// An endpoint override that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointError {
    pub variable: &'static str,
    pub reason: String,
}

/// Where the adapter talks to. Cleartext (`http://`, `ws://`) is accepted only for loopback hosts.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub rest: Url,
    pub stream: Url,
}

fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn parse_endpoint(
    variable: &'static str,
    value: &str,
    secure: &str,
    cleartext: &str,
) -> Result<Url, EndpointError> {
    let fail = |reason: String| EndpointError { variable, reason };
    if value.trim().is_empty() {
        return Err(fail("it is empty".to_owned()));
    }
    let url: Url = value
        .trim()
        .parse()
        .map_err(|_| fail("it is not a valid address".to_owned()))?;
    if url.host_str().is_none() {
        return Err(fail("it is not a valid address".to_owned()));
    }
    let scheme = url.scheme();
    if scheme == secure {
        Ok(url)
    } else if scheme == cleartext {
        if is_loopback(&url) {
            Ok(url)
        } else {
            Err(fail(format!(
                "cleartext {cleartext}:// is only allowed for loopback hosts"
            )))
        }
    } else {
        Err(fail(format!("it must start with {secure}://")))
    }
}

impl Endpoints {
    /// Defaults with overrides from `lookup` (the process environment in production, explicit
    /// endpoints in tests).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, EndpointError> {
        let rest = parse_endpoint(
            REST_URL_VAR,
            &lookup(REST_URL_VAR).unwrap_or_else(|| DEFAULT_REST_URL.to_owned()),
            "https",
            "http",
        )?;
        let stream = parse_endpoint(
            STREAM_URL_VAR,
            &lookup(STREAM_URL_VAR).unwrap_or_else(|| DEFAULT_STREAM_URL.to_owned()),
            "wss",
            "ws",
        )?;
        Ok(Self { rest, stream })
    }
}

pub struct BinanceAdapter {
    clock: Arc<dyn Clock>,
    capabilities: Capabilities,
    rest: RestClient,
    stream: Url,
    budget: Arc<RequestBudget>,
    symbols: Mutex<SymbolMap>,
}

impl std::fmt::Debug for BinanceAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BinanceAdapter").finish_non_exhaustive()
    }
}

impl BinanceAdapter {
    /// Build the adapter; no request is sent until the first call.
    pub fn connect(clock: Arc<dyn Clock>, endpoints: Endpoints) -> Result<Self, ExchangeError> {
        let budget = Arc::new(RequestBudget::new(Arc::clone(&clock)));
        let rest = RestClient::new(
            endpoints.rest,
            Arc::clone(&budget),
            Arc::new(OutcomeRecorder::new(Arc::clone(&clock))),
        )?;
        Ok(Self {
            clock,
            capabilities: Capabilities {
                exchange: Exchange::Binance,
                intervals: rest::offered_intervals(),
                realtime: true,
                test_environment: false,
                order_types: NotYetProvided,
                stop_semantics: NotYetProvided,
            },
            rest,
            stream: endpoints.stream,
            budget,
            symbols: Mutex::new(SymbolMap::default()),
        })
    }

    fn symbols(&self) -> MutexGuard<'_, SymbolMap> {
        self.symbols.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The exchange symbol for `pair`, loading the pair list once if the map is still empty.
    async fn symbol_for(&self, pair: &Pair) -> Result<String, ExchangeError> {
        let known = |this: &Self| this.symbols().symbol(pair).map(str::to_owned);
        if let Some(symbol) = known(self) {
            return Ok(symbol);
        }
        self.list_pairs().await?;
        known(self)
            .ok_or_else(|| ExchangeError::pair_not_trading("the exchange does not list this pair"))
    }
}

impl ExchangeAdapter for BinanceAdapter {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn list_pairs(&self) -> Result<Vec<PairListing>, ExchangeError> {
        let info = self.rest.exchange_info(None).await?;
        let mut map = SymbolMap::default();
        let mut listings = Vec::with_capacity(info.symbols.len());
        for s in &info.symbols {
            if map.insert(&s.symbol, &s.base_asset, &s.quote_asset)
                && let Some(pair) = map.pair(&s.symbol)
            {
                listings.push(PairListing {
                    pair,
                    tradable_spot: s.tradable_spot(),
                });
            }
        }
        *self.symbols() = map;
        Ok(listings)
    }

    async fn trading_rules(&self, pair: &Pair) -> Result<TradingRules, ExchangeError> {
        let symbol = self.symbol_for(pair).await?;
        let info = self.rest.exchange_info(Some(&symbol)).await?;
        let found = info
            .symbols
            .iter()
            .find(|s| s.symbol.eq_ignore_ascii_case(&symbol))
            .ok_or_else(|| {
                ExchangeError::pair_not_trading("the exchange does not list this pair")
            })?;
        found.rules(pair, self.clock.now())
    }

    async fn pair_trading(&self, pair: &Pair) -> Result<bool, ExchangeError> {
        let symbol = self.symbol_for(pair).await?;
        let info = self.rest.exchange_info(Some(&symbol)).await?;
        Ok(info
            .symbols
            .iter()
            .any(|s| s.symbol.eq_ignore_ascii_case(&symbol) && s.tradable_spot()))
    }

    async fn exchange_time(&self) -> Result<ExchangeTime, ExchangeError> {
        let sent_at = self.clock.now();
        let exchange_time = self.rest.server_time().await?;
        let received_at: OffsetDateTime = self.clock.now();
        Ok(ExchangeTime {
            exchange_time,
            sent_at,
            received_at,
        })
    }

    async fn candles(
        &self,
        pair: &Pair,
        interval: Interval,
        range: CandleRange,
    ) -> Result<CandlePage, ExchangeError> {
        if !self.capabilities.intervals.contains(&interval) {
            return Err(ExchangeError::new(
                ErrorCategory::RejectedByRule,
                format!("interval {interval} is not offered"),
            )
            .with_reason(ErrorReason::InvalidInterval));
        }
        let symbol = self.symbol_for(pair).await?;
        // Closed or still forming is decided against the exchange's own clock.
        let exchange_now = self.rest.server_time().await?;
        let rows = self.rest.klines(&symbol, interval, range).await?;
        let candles = rest::map_klines(interval, &rows, exchange_now)?;
        Ok(CandlePage {
            candles,
            exchange_now,
        })
    }

    async fn book_top(&self, pair: &Pair) -> Result<BookTop, ExchangeError> {
        let symbol = self.symbol_for(pair).await?;
        let (bid, ask) = self.rest.book_ticker(&symbol).await?;
        BookTop::new(bid, ask, self.clock.now())
    }

    /// `current_candle` is zero: the 24-hour answer says nothing about the forming candle, whose
    /// volume the candle data carries.
    async fn volume_24h(&self, pair: &Pair) -> Result<RecentVolume, ExchangeError> {
        let symbol = self.symbol_for(pair).await?;
        let last_24h = self.rest.volume_24h(&symbol).await?;
        Ok(RecentVolume {
            current_candle: Decimal::ZERO,
            last_24h,
            received_at: self.clock.now(),
        })
    }

    async fn subscribe(
        &self,
        pair: &Pair,
        intervals: &[Interval],
    ) -> Result<LiveFeed, ExchangeError> {
        let symbol = self.symbol_for(pair).await?;
        stream::open(&self.stream, &symbol, intervals, Arc::clone(&self.clock)).await
    }

    fn health(&self) -> AdapterHealth {
        self.budget.health(self.rest.reachable())
    }

    fn outcomes(&self) -> Option<Arc<OutcomeRecorder>> {
        Some(self.rest.outcomes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(
        rest: Option<&'static str>,
        stream: Option<&'static str>,
    ) -> impl Fn(&str) -> Option<String> {
        move |name| match name {
            REST_URL_VAR => rest.map(str::to_owned),
            STREAM_URL_VAR => stream.map(str::to_owned),
            _ => None,
        }
    }

    #[test]
    fn defaults_are_the_secure_public_endpoints() {
        let e = Endpoints::from_lookup(lookup(None, None)).unwrap();
        assert_eq!(e.rest.scheme(), "https");
        assert_eq!(e.stream.scheme(), "wss");
    }

    #[test]
    fn cleartext_is_accepted_for_loopback_hosts_only() {
        for url in [
            "http://127.0.0.1:8080",
            "http://localhost:9",
            "http://[::1]:1",
        ] {
            assert!(
                Endpoints::from_lookup(lookup(Some(url), None)).is_ok(),
                "{url}"
            );
        }
        for url in [
            "http://example.com",
            "http://10.0.0.5:80",
            "http://192.168.1.2",
        ] {
            let err = Endpoints::from_lookup(lookup(Some(url), None)).unwrap_err();
            assert_eq!(err.variable, REST_URL_VAR);
            assert_eq!(
                err.reason,
                "cleartext http:// is only allowed for loopback hosts"
            );
        }
        let err = Endpoints::from_lookup(lookup(None, Some("ws://example.com"))).unwrap_err();
        assert_eq!(err.variable, STREAM_URL_VAR);
        assert_eq!(
            err.reason,
            "cleartext ws:// is only allowed for loopback hosts"
        );
        assert!(Endpoints::from_lookup(lookup(None, Some("ws://127.0.0.1:3"))).is_ok());
    }

    #[test]
    fn unusable_overrides_are_refused() {
        for (value, why) in [
            ("", "it is empty"),
            ("not a url", "it is not a valid address"),
            ("ftp://127.0.0.1", "it must start with https://"),
            ("wss://127.0.0.1", "it must start with https://"),
        ] {
            let err = Endpoints::from_lookup(lookup(Some(value), None)).unwrap_err();
            assert_eq!(err.reason, why, "{value:?}");
        }
    }
}
