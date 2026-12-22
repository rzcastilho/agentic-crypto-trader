//! The candle chart as data and as inline SVG (data-model.md §3, research D5). `layout` is pure:
//! candles, price lines and markers in, integer pixel positions out. Prices are scaled in exact
//! `Decimal`; a missing stretch of candles becomes a labelled gap, never an interpolated line.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use time::OffsetDateTime;

use super::html::esc;
use crate::audit::market_store::CandleLine;
use crate::clock::format_rfc3339;
use crate::domain::interval::Interval;
use crate::exchange::Candle;
use crate::output::money_text;

pub const WIDTH: i64 = 960;
pub const HEIGHT: i64 = 360;
pub const MAX_CANDLES: i64 = 200;
const MARGIN_LEFT: i64 = 4;
const MARGIN_RIGHT: i64 = 64;
const MARGIN_TOP: i64 = 12;
const MARGIN_BOTTOM: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Entry,
    Stop,
    Target,
}

impl LineKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Stop => "stop",
            Self::Target => "target",
        }
    }
}

/// A horizontal line the caller wants drawn (only for an open position).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIn {
    pub kind: LineKind,
    pub price: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    Entry,
    Exit,
}

/// A fill to mark. `record` is the Decision Record it opens (research D6); `rule` is set for an
/// exit decided by a system rule, whose record is the entry record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerIn {
    pub kind: MarkerKind,
    pub position_id: String,
    pub time: OffsetDateTime,
    pub price: Decimal,
    pub record: Option<String>,
    pub rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Window {
    pub from: String,
    pub to: String,
    pub interval: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CandleGlyph {
    pub x: i64,
    pub w: i64,
    pub open_y: i64,
    pub close_y: i64,
    pub high_y: i64,
    pub low_y: i64,
    pub up: bool,
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub x0: i64,
    pub x1: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PriceLine {
    pub kind: LineKind,
    pub y: i64,
    pub price: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChartMarker {
    pub kind: MarkerKind,
    pub position_id: String,
    pub fill_time: String,
    pub price: String,
    pub record: Option<String>,
    pub highlight_rule: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkerGroup {
    pub x: i64,
    pub y: i64,
    pub items: Vec<ChartMarker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tick {
    pub pos: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Axis {
    pub prices: Vec<Tick>,
    pub times: Vec<Tick>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChartModel {
    pub width: i64,
    pub height: i64,
    pub window: Option<Window>,
    pub candles: Vec<CandleGlyph>,
    pub gaps: Vec<Gap>,
    pub lines: Vec<PriceLine>,
    pub markers: Vec<MarkerGroup>,
    pub outside_window: u32,
    pub axis: Axis,
}

impl ChartModel {
    fn empty() -> Self {
        Self {
            width: WIDTH,
            height: HEIGHT,
            window: None,
            candles: Vec::new(),
            gaps: Vec::new(),
            lines: Vec::new(),
            markers: Vec::new(),
            outside_window: 0,
            axis: Axis {
                prices: Vec::new(),
                times: Vec::new(),
            },
        }
    }
}

fn hhmm(at: OffsetDateTime) -> String {
    format!("{:02}:{:02}", at.hour(), at.minute())
}

/// Candles read with a plain read-only `File::open` of `candles-<interval>.jsonl` (research D5;
/// never `MarketStore::open`, which creates files). A missing or unreadable file has no candles;
/// a line that does not decode is skipped.
pub fn read_candles(market_dir: &Path, interval: Interval) -> Vec<Candle> {
    let path = market_dir.join(format!("candles-{}.jsonl", interval.as_str()));
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut candles: BTreeMap<OffsetDateTime, Candle> = BTreeMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(row) = serde_json::from_str::<CandleLine>(&line) else {
            continue;
        };
        let parse_time =
            |t: &str| OffsetDateTime::parse(t, &time::format_description::well_known::Rfc3339).ok();
        let (Some(open_time), Some(close_time)) =
            (parse_time(&row.open_time), parse_time(&row.close_time))
        else {
            continue;
        };
        let num = |t: &str| t.parse::<Decimal>().ok();
        let (Some(open), Some(high), Some(low), Some(close), Some(volume)) = (
            num(&row.open),
            num(&row.high),
            num(&row.low),
            num(&row.close),
            num(&row.volume),
        ) else {
            continue;
        };
        candles.insert(
            open_time,
            Candle {
                interval,
                open_time,
                close_time,
                open,
                high,
                low,
                close,
                volume,
                closed: true,
            },
        );
    }
    candles.into_values().collect()
}

/// Lay the chart out. `candles` may include the forming candle last; at most [`MAX_CANDLES`]
/// interval slots ending at the last candle are drawn.
pub fn layout(
    candles: &[Candle],
    interval: Interval,
    lines: &[LineIn],
    markers: &[MarkerIn],
) -> ChartModel {
    let mut sorted: Vec<&Candle> = candles.iter().collect();
    sorted.sort_by_key(|c| c.open_time);
    let (Some(&first), Some(&last)) = (sorted.first(), sorted.last()) else {
        return ChartModel::empty();
    };
    let step = i64::try_from(interval.duration().as_secs())
        .unwrap_or(60)
        .max(1);
    let slot_of =
        |t: OffsetDateTime, from: OffsetDateTime| (t - from).whole_seconds().div_euclid(step);
    let span = slot_of(last.open_time, first.open_time) + 1;
    let slots = span.min(MAX_CANDLES);
    let from = last.open_time - time::Duration::seconds(step * (slots - 1));
    let visible: Vec<&Candle> = sorted.into_iter().filter(|c| c.open_time >= from).collect();

    let plot_w = WIDTH - MARGIN_LEFT - MARGIN_RIGHT;
    let plot_h = HEIGHT - MARGIN_TOP - MARGIN_BOTTOM;
    let slot_w = (plot_w / slots).max(1);
    let body_w = (slot_w - 1).max(1);

    let mut lo = visible.iter().map(|c| c.low).min().unwrap_or(Decimal::ZERO);
    let mut hi = visible
        .iter()
        .map(|c| c.high)
        .max()
        .unwrap_or(Decimal::ZERO);
    for line in lines {
        lo = lo.min(line.price);
        hi = hi.max(line.price);
    }
    if hi == lo {
        hi += Decimal::ONE;
        lo -= Decimal::ONE;
    }
    let pad = (hi - lo) / Decimal::from(20);
    let (lo, hi) = (lo - pad, hi + pad);
    let y_of = |price: Decimal| -> i64 {
        let frac = (hi - price) / (hi - lo);
        MARGIN_TOP
            + (frac * Decimal::from(plot_h))
                .round()
                .to_i64()
                .unwrap_or(0)
                .clamp(0, plot_h)
    };
    let x_of_slot = |slot: i64| MARGIN_LEFT + slot * slot_w;

    let mut glyphs = Vec::new();
    let mut gaps = Vec::new();
    let mut previous_slot: Option<i64> = None;
    for c in &visible {
        let slot = slot_of(c.open_time, from);
        if let Some(prev) = previous_slot
            && slot > prev + 1
        {
            let gap_from = from + time::Duration::seconds(step * (prev + 1));
            let gap_to = from + time::Duration::seconds(step * slot);
            gaps.push(Gap {
                x0: x_of_slot(prev + 1),
                x1: x_of_slot(slot),
                text: format!(
                    "no candles stored from {} to {} UTC",
                    hhmm(gap_from),
                    hhmm(gap_to)
                ),
            });
        }
        previous_slot = Some(slot);
        glyphs.push(CandleGlyph {
            x: x_of_slot(slot),
            w: body_w,
            open_y: y_of(c.open),
            close_y: y_of(c.close),
            high_y: y_of(c.high),
            low_y: y_of(c.low),
            up: c.close >= c.open,
            time: format_rfc3339(c.open_time),
        });
    }

    let price_lines = lines
        .iter()
        .map(|l| PriceLine {
            kind: l.kind,
            y: y_of(l.price),
            price: money_text(l.price),
            label: format!("{} {}", l.kind.as_str(), money_text(l.price)),
        })
        .collect();

    let mut outside = 0_u32;
    let mut groups: BTreeMap<i64, MarkerGroup> = BTreeMap::new();
    for m in markers {
        let slot = slot_of(m.time, from);
        if slot < 0 {
            outside += 1;
            continue;
        }
        let slot = slot.min(slots - 1);
        let kind = match m.kind {
            MarkerKind::Entry => "entry",
            MarkerKind::Exit => "exit",
        };
        let item = ChartMarker {
            kind: m.kind,
            position_id: m.position_id.clone(),
            fill_time: format_rfc3339(m.time),
            price: money_text(m.price),
            record: m.record.clone(),
            highlight_rule: m.rule.clone(),
            label: format!("{kind} at {}", money_text(m.price)),
        };
        groups
            .entry(slot)
            .or_insert_with(|| MarkerGroup {
                x: x_of_slot(slot) + body_w / 2,
                y: y_of(m.price),
                items: Vec::new(),
            })
            .items
            .push(item);
    }

    let price_ticks = (0..=4)
        .map(|i| {
            let price = hi - (hi - lo) * Decimal::from(i) / Decimal::from(4);
            Tick {
                pos: y_of(price),
                text: price.round_dp(0).to_string(),
            }
        })
        .collect();
    let every = (slots / 4).max(1);
    let time_ticks = (0..slots)
        .step_by(usize::try_from(every).unwrap_or(1))
        .map(|slot| Tick {
            pos: x_of_slot(slot),
            text: hhmm(from + time::Duration::seconds(step * slot)),
        })
        .collect();

    ChartModel {
        width: WIDTH,
        height: HEIGHT,
        window: Some(Window {
            from: format_rfc3339(from),
            to: format_rfc3339(last.open_time),
            interval: interval.as_str().to_owned(),
            count: glyphs.len(),
        }),
        candles: glyphs,
        gaps,
        lines: price_lines,
        markers: groups.into_values().collect(),
        outside_window: outside,
        axis: Axis {
            prices: price_ticks,
            times: time_ticks,
        },
    }
}

/// The marker link: `/records/<id>`, plus `?highlight=exit&rule=<rule>` for a system-rule exit.
pub fn marker_href(marker: &ChartMarker) -> Option<String> {
    let record = marker.record.as_ref()?;
    Some(match &marker.highlight_rule {
        Some(rule) => format!("/records/{record}?highlight=exit&rule={rule}"),
        None => format!("/records/{record}"),
    })
}

/// The inline `<svg>` for the model. Every dynamic string is escaped.
pub fn render_svg(model: &ChartModel) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<svg id=\"chart-svg\" role=\"img\" aria-labelledby=\"chart-title\" viewBox=\"0 0 {} {}\" \
         width=\"{}\" height=\"{}\">\n<title id=\"chart-title\">Price chart: candles with entry, \
         stop and target lines and fill markers</title>\n",
        model.width, model.height, model.width, model.height
    );
    out.push_str("<g class=\"axis\">");
    for t in &model.axis.prices {
        let _ = write!(
            out,
            "<text x=\"{}\" y=\"{}\" class=\"tick\">{}</text>",
            model.width - 60,
            t.pos + 4,
            esc(&t.text)
        );
    }
    for t in &model.axis.times {
        let _ = write!(
            out,
            "<text x=\"{}\" y=\"{}\" class=\"tick\">{}</text>",
            t.pos,
            model.height - 6,
            esc(&t.text)
        );
    }
    out.push_str("</g>\n<g class=\"candles\">");
    for c in &model.candles {
        let mid = c.x + c.w / 2;
        let (top, height) = if c.open_y <= c.close_y {
            (c.open_y, c.close_y - c.open_y)
        } else {
            (c.close_y, c.open_y - c.close_y)
        };
        let _ = write!(
            out,
            "<g class=\"candle {}\"><line x1=\"{mid}\" x2=\"{mid}\" y1=\"{}\" y2=\"{}\"/>\
             <rect x=\"{}\" y=\"{top}\" width=\"{}\" height=\"{}\"/></g>",
            if c.up { "up" } else { "down" },
            c.high_y,
            c.low_y,
            c.x,
            c.w,
            height.max(1)
        );
    }
    out.push_str("</g>\n<g class=\"gaps\">");
    for g in &model.gaps {
        let _ = write!(
            out,
            "<rect class=\"gap\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"><title>{}</title></rect>",
            g.x0,
            MARGIN_TOP,
            (g.x1 - g.x0).max(1),
            HEIGHT - MARGIN_TOP - MARGIN_BOTTOM,
            esc(&g.text)
        );
    }
    out.push_str("</g>\n<g class=\"lines\">");
    for l in &model.lines {
        let _ = write!(
            out,
            "<g class=\"price-line {}\"><line x1=\"{}\" x2=\"{}\" y1=\"{}\" y2=\"{}\"/>\
             <text x=\"{}\" y=\"{}\">{}</text></g>",
            l.kind.as_str(),
            MARGIN_LEFT,
            model.width - MARGIN_RIGHT,
            l.y,
            l.y,
            MARGIN_LEFT + 2,
            l.y - 3,
            esc(&l.label)
        );
    }
    out.push_str("</g>\n<g class=\"markers\">");
    for group in &model.markers {
        for (i, item) in group.items.iter().enumerate() {
            let kind = match item.kind {
                MarkerKind::Entry => "entry",
                MarkerKind::Exit => "exit",
            };
            let cy = group.y + i64::try_from(i).unwrap_or(0) * 12;
            let shape = format!(
                "<circle cx=\"{}\" cy=\"{cy}\" r=\"5\"/><title>{}</title>",
                group.x,
                esc(&item.label)
            );
            match marker_href(item) {
                Some(href) => {
                    let _ = write!(
                        out,
                        "<a class=\"marker\" data-kind=\"{kind}\" href=\"{}\" tabindex=\"0\">{shape}</a>",
                        esc(&href)
                    );
                }
                None => {
                    let _ = write!(out, "<g class=\"marker\" data-kind=\"{kind}\">{shape}</g>");
                }
            }
        }
    }
    out.push_str("</g>\n</svg>\n");
    for g in &model.gaps {
        let _ = writeln!(out, "<p class=\"chart-gap\">{}</p>", esc(&g.text));
    }
    if model.outside_window > 0 {
        let _ = writeln!(
            out,
            "<p class=\"chart-note\">{} earlier fill(s) are outside this window; see the trades list.</p>",
            model.outside_window
        );
    }
    if model.window.is_none() {
        out.push_str("<p class=\"chart-note\">No candles yet.</p>\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn candle(minute_offset: i64, open: &str, close: &str) -> Candle {
        let open_time =
            datetime!(2026-12-21 09:00:00 UTC) + time::Duration::minutes(minute_offset * 15);
        let d = |t: &str| t.parse::<Decimal>().unwrap();
        Candle {
            interval: Interval::M15,
            open_time,
            close_time: open_time + time::Duration::minutes(15),
            open: d(open),
            high: d(open).max(d(close)) + Decimal::ONE,
            low: d(open).min(d(close)) - Decimal::ONE,
            close: d(close),
            volume: Decimal::ONE,
            closed: true,
        }
    }

    fn series(n: i64) -> Vec<Candle> {
        (0..n).map(|i| candle(i, "100", "101")).collect()
    }

    #[test]
    fn window_is_at_most_200_candles_ending_at_the_last() {
        let model = layout(&series(300), Interval::M15, &[], &[]);
        assert_eq!(model.candles.len(), 200);
        let window = model.window.unwrap();
        assert_eq!(window.count, 200);
        assert_eq!(
            window.to,
            format_rfc3339(series(300).last().unwrap().open_time)
        );
    }

    #[test]
    fn pixels_are_integers_and_scaling_is_monotonic() {
        let candles = vec![candle(0, "100", "110"), candle(1, "110", "90")];
        let model = layout(&candles, Interval::M15, &[], &[]);
        let up = &model.candles[0];
        assert!(
            up.up && up.close_y < up.open_y,
            "higher price is higher on screen"
        );
        let down = &model.candles[1];
        assert!(!down.up && down.close_y > down.open_y);
        assert!(up.high_y <= up.close_y && up.low_y >= up.open_y);
        assert!(
            model
                .candles
                .iter()
                .all(|c| (0..=HEIGHT).contains(&c.low_y))
        );
    }

    #[test]
    fn lines_only_for_given_prices_and_labelled() {
        let none = layout(&series(3), Interval::M15, &[], &[]);
        assert!(none.lines.is_empty());
        let lines = [LineIn {
            kind: LineKind::Stop,
            price: "95".parse().unwrap(),
        }];
        let model = layout(&series(3), Interval::M15, &lines, &[]);
        assert_eq!(model.lines.len(), 1);
        assert_eq!(model.lines[0].label, "stop 95.00");
        assert!(
            model.lines[0].y > model.candles[0].low_y,
            "stop below the candles is lower on screen"
        );
    }

    #[test]
    fn missing_candles_become_a_gap_not_an_interpolation() {
        let candles = vec![
            candle(0, "100", "101"),
            candle(1, "100", "101"),
            candle(5, "100", "101"),
        ];
        let model = layout(&candles, Interval::M15, &[], &[]);
        assert_eq!(model.candles.len(), 3);
        assert_eq!(model.gaps.len(), 1);
        assert_eq!(
            model.gaps[0].text,
            "no candles stored from 09:30 to 10:15 UTC"
        );
        assert!(model.gaps[0].x1 > model.gaps[0].x0);
    }

    fn marker(
        kind: MarkerKind,
        minutes: i64,
        record: Option<&str>,
        rule: Option<&str>,
    ) -> MarkerIn {
        MarkerIn {
            kind,
            position_id: "p1".into(),
            time: datetime!(2026-12-21 09:00:00 UTC) + time::Duration::minutes(minutes),
            price: "100".parse().unwrap(),
            record: record.map(str::to_owned),
            rule: rule.map(str::to_owned),
        }
    }

    #[test]
    fn markers_group_per_candle_and_count_those_outside_the_window() {
        let candles = series(300);
        let from_last = 299 * 15;
        let markers = vec![
            marker(MarkerKind::Entry, from_last, Some("rec-a"), None),
            marker(MarkerKind::Exit, from_last + 3, Some("rec-a"), Some("stop")),
            marker(MarkerKind::Entry, 0, Some("rec-old"), None),
        ];
        let model = layout(&candles, Interval::M15, &[], &markers);
        assert_eq!(model.outside_window, 1);
        assert_eq!(model.markers.len(), 1);
        assert_eq!(model.markers[0].items.len(), 2);
        assert_eq!(
            model.markers[0].items[1].highlight_rule.as_deref(),
            Some("stop")
        );
    }

    #[test]
    fn svg_has_titles_and_focusable_marker_links() {
        let markers = vec![
            marker(MarkerKind::Entry, 15, Some("rec-a"), None),
            marker(MarkerKind::Exit, 30, Some("rec-a"), Some("stop")),
        ];
        let model = layout(&series(4), Interval::M15, &[], &markers);
        let svg = render_svg(&model);
        assert!(svg.contains("<title>entry at 100.00</title>"));
        assert!(svg.contains(
            "<a class=\"marker\" data-kind=\"entry\" href=\"/records/rec-a\" tabindex=\"0\">"
        ));
        assert!(svg.contains("href=\"/records/rec-a?highlight=exit&amp;rule=stop\""));
        assert!(svg.contains("role=\"img\""));
    }

    #[test]
    fn gap_text_is_shown_below_the_svg() {
        let candles = vec![candle(0, "100", "101"), candle(4, "100", "101")];
        let svg = render_svg(&layout(&candles, Interval::M15, &[], &[]));
        assert!(
            svg.contains("<p class=\"chart-gap\">no candles stored from 09:15 to 10:00 UTC</p>")
        );
    }

    #[test]
    fn no_candles_is_an_empty_model_with_a_note() {
        let model = layout(&[], Interval::M15, &[], &[]);
        assert!(model.window.is_none());
        assert!(render_svg(&model).contains("No candles yet."));
    }
}
