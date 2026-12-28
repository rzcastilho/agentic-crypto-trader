//! A closed-candle series as the agents are shown it (feature 004, data-model.md §3): the most
//! recent candles and the last twenty values of every indicator, as strings. Built on the market
//! side so nothing under `agents` ever touches the exchange types.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::clock::format_rfc3339;
use crate::exchange::types::Candle;
use crate::market::indicators::{IndicatorSet, IndicatorValue};

/// Closed candles shown per series.
pub const SHOWN_CANDLES: usize = 100;
/// Indicator values shown per indicator (the latest included).
pub const INDICATOR_HISTORY: usize = 20;
/// Closed candles read per series: those shown plus the history the oldest shown indicator needs.
const READ_CANDLES: usize = 220;
const UNAVAILABLE: &str = "unavailable";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentSeries {
    /// Up to [`SHOWN_CANDLES`] closed candles, oldest first.
    pub candles: Vec<Value>,
    /// `{name: {latest, last_20}}`.
    pub indicators: Map<String, Value>,
    /// Close price of the newest closed candle.
    pub last_close: Option<String>,
    /// When the newest closed candle closed.
    pub last_close_time: Option<OffsetDateTime>,
}

fn indicator_pairs(set: &IndicatorSet) -> [(&'static str, IndicatorValue); 14] {
    [
        ("sma_20", set.sma20),
        ("sma_50", set.sma50),
        ("sma_200", set.sma200),
        ("ema_12", set.ema12),
        ("ema_26", set.ema26),
        ("rsi_14", set.rsi14),
        ("macd_line", set.macd.line),
        ("macd_signal", set.macd.signal),
        ("macd_histogram", set.macd.histogram),
        ("atr_14", set.atr14),
        ("bollinger_middle", set.bollinger.middle),
        ("bollinger_upper", set.bollinger.upper),
        ("bollinger_lower", set.bollinger.lower),
        ("avg_volume_20", set.avg_volume20),
    ]
}

fn candle_json(candle: &Candle) -> Value {
    json!({
        "open_time": format_rfc3339(candle.open_time),
        "close_time": format_rfc3339(candle.close_time),
        "open": candle.open.to_string(),
        "high": candle.high.to_string(),
        "low": candle.low.to_string(),
        "close": candle.close.to_string(),
        "volume": candle.volume.to_string(),
    })
}

impl AgentSeries {
    /// From the closed candles of one series, oldest first.
    pub fn of<'a>(closed: impl ExactSizeIterator<Item = &'a Candle>) -> Self {
        let skip = closed.len().saturating_sub(READ_CANDLES);
        let owned: Vec<Candle> = closed.skip(skip).cloned().collect();
        let mut history: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        for end in owned.len().saturating_sub(INDICATOR_HISTORY)..owned.len() {
            let set = IndicatorSet::compute(&owned[..=end]);
            for (name, value) in indicator_pairs(&set) {
                history.entry(name).or_default().push(value.to_string());
            }
        }
        let indicators = history
            .into_iter()
            .map(|(name, values)| {
                let latest = values
                    .last()
                    .cloned()
                    .unwrap_or_else(|| UNAVAILABLE.to_owned());
                (
                    name.to_owned(),
                    json!({"latest": latest, "last_20": values}),
                )
            })
            .collect();
        let shown = owned.len().saturating_sub(SHOWN_CANDLES);
        Self {
            candles: owned[shown..].iter().map(candle_json).collect(),
            indicators,
            last_close: owned.last().map(|c| c.close.to_string()),
            last_close_time: owned.last().map(|c| c.close_time),
        }
    }
}
