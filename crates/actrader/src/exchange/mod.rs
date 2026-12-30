//! The exchange-neutral contract (contracts/exchange-adapter.md). Everything outside
//! `exchange::binance` reaches an exchange only through [`ExchangeAdapter`]; this feature is
//! read-only, so there is no account, balance, order, or credential method (FR-001, FR-031).

mod binance;
pub mod conformance;
pub mod error;
pub mod fake;
pub mod types;

use std::future::Future;
use std::sync::Arc;

use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;
pub use crate::outcomes::{OutcomeRecorder, RequestSample};

pub use error::{AdapterHealth, ErrorCategory, ErrorReason, ExchangeError};
pub use types::{
    BookTop, Candle, CandlePage, CandleRange, Capabilities, ExchangeTime, FeeSchedule, FeeSource,
    FeedSender, LiveFeed, MarketEvent, NotYetProvided, PairListing, RawCandle, RecentVolume,
    TradingRules,
};

pub trait ExchangeAdapter: Send + Sync + 'static {
    // Identity / capabilities
    fn capabilities(&self) -> &Capabilities;

    // Reference data
    fn list_pairs(&self) -> impl Future<Output = Result<Vec<PairListing>, ExchangeError>> + Send;
    fn trading_rules(
        &self,
        pair: &Pair,
    ) -> impl Future<Output = Result<TradingRules, ExchangeError>> + Send;
    fn pair_trading(&self, pair: &Pair)
    -> impl Future<Output = Result<bool, ExchangeError>> + Send;
    fn exchange_time(&self) -> impl Future<Output = Result<ExchangeTime, ExchangeError>> + Send;

    // Market data (request/response)
    fn candles(
        &self,
        pair: &Pair,
        interval: Interval,
        range: CandleRange,
    ) -> impl Future<Output = Result<CandlePage, ExchangeError>> + Send;
    fn book_top(&self, pair: &Pair) -> impl Future<Output = Result<BookTop, ExchangeError>> + Send;
    fn volume_24h(
        &self,
        pair: &Pair,
    ) -> impl Future<Output = Result<RecentVolume, ExchangeError>> + Send;

    // Market data (live): only when `capabilities().realtime`
    fn subscribe(
        &self,
        pair: &Pair,
        intervals: &[Interval],
    ) -> impl Future<Output = Result<LiveFeed, ExchangeError>> + Send;

    // Health
    fn health(&self) -> AdapterHealth;

    /// The neutral record of recent request outcomes, for the health panel (feature 013). `None`
    /// for an adapter that makes no requests.
    fn outcomes(&self) -> Option<Arc<OutcomeRecorder>> {
        None
    }
}

/// The adapter selected by [`connect`]. Exchange-specific types stay private to `binance`.
#[derive(Debug)]
pub struct Adapter(binance::BinanceAdapter);

/// Why [`connect`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// An endpoint override (environment variable `variable`) cannot be used.
    InvalidOverride {
        variable: &'static str,
        reason: String,
    },
    Exchange(ExchangeError),
}

/// Select the adapter for `exchange`, sharing the injected `clock`. Endpoint overrides are read
/// from the environment; no request is sent until the first adapter call.
pub async fn connect(exchange: Exchange, clock: Arc<dyn Clock>) -> Result<Adapter, ConnectError> {
    connect_with(exchange, clock, |name| std::env::var(name).ok())
}

/// Like [`connect`], pointing the adapter at explicit REST and stream endpoints (a loopback stub
/// in tests) instead of the environment.
pub async fn connect_to(
    exchange: Exchange,
    clock: Arc<dyn Clock>,
    rest: &str,
    stream: &str,
) -> Result<Adapter, ConnectError> {
    connect_with(exchange, clock, |name| match name {
        n if n == binance::REST_URL_VAR => Some(rest.to_owned()),
        n if n == binance::STREAM_URL_VAR => Some(stream.to_owned()),
        _ => None,
    })
}

fn connect_with(
    exchange: Exchange,
    clock: Arc<dyn Clock>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Adapter, ConnectError> {
    match exchange {
        Exchange::Binance => {
            let endpoints = binance::Endpoints::from_lookup(lookup).map_err(|e| {
                ConnectError::InvalidOverride {
                    variable: e.variable,
                    reason: e.reason,
                }
            })?;
            binance::BinanceAdapter::connect(clock, endpoints)
                .map(Adapter)
                .map_err(ConnectError::Exchange)
        }
    }
}

impl ExchangeAdapter for Adapter {
    fn capabilities(&self) -> &Capabilities {
        self.0.capabilities()
    }

    fn list_pairs(&self) -> impl Future<Output = Result<Vec<PairListing>, ExchangeError>> + Send {
        self.0.list_pairs()
    }

    fn trading_rules(
        &self,
        pair: &Pair,
    ) -> impl Future<Output = Result<TradingRules, ExchangeError>> + Send {
        self.0.trading_rules(pair)
    }

    fn pair_trading(
        &self,
        pair: &Pair,
    ) -> impl Future<Output = Result<bool, ExchangeError>> + Send {
        self.0.pair_trading(pair)
    }

    fn exchange_time(&self) -> impl Future<Output = Result<ExchangeTime, ExchangeError>> + Send {
        self.0.exchange_time()
    }

    fn candles(
        &self,
        pair: &Pair,
        interval: Interval,
        range: CandleRange,
    ) -> impl Future<Output = Result<CandlePage, ExchangeError>> + Send {
        self.0.candles(pair, interval, range)
    }

    fn book_top(&self, pair: &Pair) -> impl Future<Output = Result<BookTop, ExchangeError>> + Send {
        self.0.book_top(pair)
    }

    fn volume_24h(
        &self,
        pair: &Pair,
    ) -> impl Future<Output = Result<RecentVolume, ExchangeError>> + Send {
        self.0.volume_24h(pair)
    }

    fn subscribe(
        &self,
        pair: &Pair,
        intervals: &[Interval],
    ) -> impl Future<Output = Result<LiveFeed, ExchangeError>> + Send {
        self.0.subscribe(pair, intervals)
    }

    fn health(&self) -> AdapterHealth {
        self.0.health()
    }

    fn outcomes(&self) -> Option<Arc<OutcomeRecorder>> {
        self.0.outcomes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;

    #[tokio::test]
    async fn connect_builds_the_binance_adapter_without_any_request() {
        // Default endpoints; nothing is sent until the first call.
        let adapter = connect(Exchange::Binance, Arc::new(SystemClock))
            .await
            .unwrap();
        assert_eq!(adapter.capabilities().exchange, Exchange::Binance);
        assert!(adapter.capabilities().intervals.contains(&Interval::H1));
        assert!(adapter.health().reachable);
    }
}
