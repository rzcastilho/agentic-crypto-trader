//! The live feed: one combined WebSocket per subscription carrying the kline streams, best
//! bid/ask, and the 24-hour ticker (research M4). Frames become neutral [`MarketEvent`]s here;
//! nothing outside this module sees a stream name or payload. A connection that is silent for 30
//! seconds or ends is reported as `Disconnected`; the adapter then reconnects on the engine's
//! backoff (1, 2, 4 … 60 s) and reports `Connected` again, reporting `Disconnected` for every
//! failed attempt, until the feed is closed. The exchange's forced 24-hour disconnect takes the
//! same path. The adapter never backfills: the engine does (contracts/exchange-adapter.md).

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Url;
use rust_decimal::Decimal;
use serde::Deserialize;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio_tungstenite::tungstenite::Message;

use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::exchange::error::ExchangeError;
use crate::exchange::types::{
    BookTop, Candle, FeedSender, LiveFeed, MarketEvent, RawCandle, reconnect_delay,
};

/// A read with no frame for this long is a dropped connection (research M4).
pub const SILENCE_LIMIT: Duration = Duration::from_secs(30);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const FEED_BUFFER: usize = 1024;

#[derive(Debug, Deserialize)]
struct Envelope {
    data: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct KlineFrame {
    k: Kline,
}

#[derive(Debug, Deserialize)]
struct Kline {
    t: i64,
    i: String,
    o: String,
    h: String,
    l: String,
    c: String,
    v: String,
    x: bool,
}

#[derive(Debug, Deserialize)]
struct BookFrame {
    b: String,
    a: String,
}

#[derive(Debug, Deserialize)]
struct TickerFrame {
    #[serde(rename = "E")]
    event_time: i64,
    v: String,
}

fn millis(ms: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()
}

fn decimal(text: &str) -> Option<Decimal> {
    Decimal::from_str(text).ok()
}

fn kline_event(frame: KlineFrame, intervals: &[Interval]) -> Option<MarketEvent> {
    let k = frame.k;
    let interval = *intervals.iter().find(|i| i.as_str() == k.i)?;
    let open_time = millis(k.t)?;
    let close_time = open_time + TimeDuration::seconds(interval.duration().as_secs() as i64);
    let candle = Candle::new(RawCandle {
        interval,
        open_time,
        close_time,
        open: decimal(&k.o)?,
        high: decimal(&k.h)?,
        low: decimal(&k.l)?,
        close: decimal(&k.c)?,
        volume: decimal(&k.v)?,
        closed: k.x,
    })
    .ok()?;
    Some(MarketEvent::Candle(candle))
}

/// One text frame → at most one event. Anything unreadable or not recognised is dropped, and so
/// is a book that breaks the rules (zero price, bid ≥ ask): it must not count as received.
pub fn map_frame(
    text: &str,
    intervals: &[Interval],
    received_at: OffsetDateTime,
) -> Option<MarketEvent> {
    let envelope: Envelope = serde_json::from_str(text).ok()?;
    let data = envelope.data;
    if data.get("k").is_some() {
        return kline_event(serde_json::from_value(data).ok()?, intervals);
    }
    if data.get("e").and_then(|e| e.as_str()) == Some("24hrTicker") {
        let ticker: TickerFrame = serde_json::from_value(data).ok()?;
        return Some(MarketEvent::Volume24h {
            volume: decimal(&ticker.v)?,
            at: millis(ticker.event_time)?,
        });
    }
    if data.get("b").is_some() && data.get("a").is_some() {
        let book: BookFrame = serde_json::from_value(data).ok()?;
        let top = BookTop::new(decimal(&book.b)?, decimal(&book.a)?, received_at).ok()?;
        return Some(MarketEvent::Book(top));
    }
    None
}

fn stream_url(base: &Url, symbol: &str, intervals: &[Interval]) -> String {
    let symbol = symbol.to_ascii_lowercase();
    let mut streams: Vec<String> = intervals
        .iter()
        .map(|i| format!("{symbol}@kline_{}", i.as_str()))
        .collect();
    streams.push(format!("{symbol}@bookTicker"));
    streams.push(format!("{symbol}@ticker"));
    format!(
        "{}/stream?streams={}",
        base.as_str().trim_end_matches('/'),
        streams.join("/")
    )
}

/// Start the feed. It returns at once: the connection is made (and remade) in the background,
/// reporting `Connected` / `Disconnected` as it goes, so an exchange that cannot be reached at the
/// start is retried like one that dropped later.
pub async fn open(
    base: &Url,
    symbol: &str,
    intervals: &[Interval],
    clock: Arc<dyn Clock>,
) -> Result<LiveFeed, ExchangeError> {
    let url = stream_url(base, symbol, intervals);
    let (feed, sender) = LiveFeed::channel(FEED_BUFFER);
    tokio::spawn(run(url, sender, intervals.to_vec(), clock));
    Ok(feed)
}

async fn connect(url: &str) -> Option<WebSocket> {
    let connecting = tokio_tungstenite::connect_async(url);
    let (socket, _) = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
        .await
        .ok()?
        .ok()?;
    Some(socket)
}

type WebSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connect, read until the connection is lost, wait out the backoff, and go again; ends when the
/// feed is closed or dropped.
async fn run(url: String, mut sender: FeedSender, intervals: Vec<Interval>, clock: Arc<dyn Clock>) {
    let mut failures: u32 = 0;
    loop {
        let socket = tokio::select! {
            () = sender.cancelled() => return,
            socket = connect(&url) => socket,
        };
        if let Some(socket) = socket {
            failures = 0;
            if !sender.send(MarketEvent::Connected).await {
                return;
            }
            if read_loop(socket, &mut sender, &intervals, clock.as_ref()).await == Ended::Cancelled
            {
                return;
            }
        }
        // Lost, or never made: say so, then wait the backoff for the attempt after this one.
        if !sender
            .send(MarketEvent::Disconnected { since: clock.now() })
            .await
        {
            return;
        }
        failures = failures.saturating_add(1);
        tokio::select! {
            () = sender.cancelled() => return,
            () = tokio::time::sleep(reconnect_delay(failures)) => {}
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// The owner closed the feed.
    Cancelled,
    /// The connection is gone.
    Lost,
}

async fn read_loop<S>(
    mut socket: S,
    sender: &mut FeedSender,
    intervals: &[Interval],
    clock: &dyn Clock,
) -> Ended
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let next = tokio::select! {
            () = sender.cancelled() => return Ended::Cancelled,
            next = tokio::time::timeout(SILENCE_LIMIT, socket.next()) => next,
        };
        match next {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Some(event) = map_frame(text.as_str(), intervals, clock.now())
                    && !sender.send(event).await
                {
                    return Ended::Cancelled;
                }
            }
            // Pings are answered by the library; other frames carry nothing for us.
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_)))) => {}
            // A close, an error, the end of the stream, or 30 s of silence all mean the
            // connection is gone.
            Ok(Some(Ok(Message::Close(_) | Message::Frame(_))))
            | Ok(Some(Err(_)) | None)
            | Err(_) => return Ended::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const KLINE: &str = include_str!("../../../tests/fixtures/binance/kline_frame.json");
    const KLINE_CLOSED: &str =
        include_str!("../../../tests/fixtures/binance/kline_closed_frame.json");
    const BOOK: &str = include_str!("../../../tests/fixtures/binance/book_ticker_frame.json");
    const TICKER: &str = include_str!("../../../tests/fixtures/binance/ticker_frame.json");

    const AT: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);
    const BOTH: [Interval; 2] = [Interval::H1, Interval::H4];

    #[test]
    fn a_forming_and_a_closed_kline_map_to_candles() {
        let Some(MarketEvent::Candle(forming)) = map_frame(KLINE, &BOTH, AT) else {
            panic!("expected a candle");
        };
        assert!(!forming.closed);
        assert_eq!(forming.interval, Interval::H1);
        assert_eq!(forming.volume.to_string(), "12.53210000");
        assert_eq!(
            forming.close_time - forming.open_time,
            TimeDuration::hours(1)
        );
        let Some(MarketEvent::Candle(closed)) = map_frame(KLINE_CLOSED, &BOTH, AT) else {
            panic!("expected a candle");
        };
        assert!(closed.closed);
        assert_eq!(closed.close.to_string(), "97020.00000000");
    }

    #[test]
    fn a_kline_for_an_interval_nobody_asked_for_is_dropped() {
        assert!(map_frame(KLINE, &[Interval::H4], AT).is_none());
    }

    #[test]
    fn book_and_ticker_frames_map_to_neutral_events() {
        let Some(MarketEvent::Book(book)) = map_frame(BOOK, &BOTH, AT) else {
            panic!("expected a book");
        };
        assert_eq!(book.bid.to_string(), "97012.10000000");
        assert_eq!(book.ask.to_string(), "97012.11000000");
        assert_eq!(book.received_at, AT);
        let Some(MarketEvent::Volume24h { volume, at }) = map_frame(TICKER, &BOTH, AT) else {
            panic!("expected volume");
        };
        assert_eq!(volume.to_string(), "18234.01020000");
        assert_eq!(at.unix_timestamp(), 1_766_246_402);
    }

    #[test]
    fn invalid_books_and_junk_are_dropped() {
        let crossed = BOOK.replace("97012.10000000", "97012.20000000");
        assert!(map_frame(&crossed, &BOTH, AT).is_none());
        let zero = BOOK.replace("97012.10000000", "0");
        assert!(map_frame(&zero, &BOTH, AT).is_none());
        assert!(map_frame("{", &BOTH, AT).is_none());
        assert!(map_frame(r#"{"data":{"result":null}}"#, &BOTH, AT).is_none());
    }

    #[test]
    fn the_combined_stream_names_every_feed_for_the_symbol() {
        let base: Url = "ws://127.0.0.1:9".parse().unwrap();
        assert_eq!(
            stream_url(&base, "BTCUSDT", &BOTH),
            "ws://127.0.0.1:9/stream?streams=btcusdt@kline_1h/btcusdt@kline_4h/btcusdt@bookTicker/btcusdt@ticker"
        );
    }
}
