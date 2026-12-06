//! Native GPU-rendered Cartesian charts (`AreaChart`, `LineChart`, `BarChart`,
//! `CandlestickChart`) powered by `gpui-component::chart`, styled in Renoa's
//! Graphite & Paper pigments.

use gpui_kit::{
    AnyElement, Corners, Hsla, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    component::chart::{AreaChart, BarChart, CandlestickChart, LineChart},
    div, linear_color_stop, linear_gradient, px, transparent_black,
};

use super::{
    metrics::{sage, tone_color},
    parse::{BarChartSpec, CandlestickChartSpec, SeriesChartSpec},
    spec::SeriesSpec,
};
use crate::theme::{Palette, u};

#[derive(Clone)]
pub(super) struct SeriesPoint {
    pub(super) label: SharedString,
    pub(super) values: Vec<f64>,
}

pub(super) fn build_series_rows(
    labels: &[String],
    series_count: usize,
    values_fn: impl Fn(usize, usize) -> f64,
) -> Vec<SeriesPoint> {
    labels
        .iter()
        .enumerate()
        .map(|(x_idx, label)| SeriesPoint {
            label: SharedString::from(label.clone()),
            values: (0..series_count).map(|s| values_fn(s, x_idx)).collect(),
        })
        .collect()
}

/// Computes a tight `(min, max)` Y-axis domain when all positive series sit in
/// a narrow band well above zero (e.g. stock prices), preventing flat lines
/// crushed against the top edge while keeping a zero baseline for low-origin
/// or signed datasets.
pub(super) fn tight_y_domain(series: &[SeriesSpec]) -> Option<(f64, f64)> {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for s in series {
        for &v in &s.values {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() || max_v <= min_v {
        return None;
    }
    if min_v > 0.0 && min_v > max_v * 0.55 {
        let pad = (max_v - min_v) * 0.12;
        Some(((min_v - pad).max(0.0), max_v + pad))
    } else {
        None
    }
}

/// Formats numeric chart values cleanly for axis ticks and hover tooltips,
/// avoiding trailing `.00` noise while preserving fractional precision.
pub(super) fn format_chart_number(v: f64) -> SharedString {
    if !v.is_finite() {
        return SharedString::from("—");
    }
    let abs = v.abs();
    let raw = if abs >= 1_000_000_000.0 {
        format!("{:.2}B", v / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if (v - v.round()).abs() < 1e-6 {
        format_grouped_int(v.round())
    } else if abs >= 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    };
    let trimmed = if raw.contains('.') && !raw.ends_with('M') && !raw.ends_with('B') {
        raw.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        raw
    };
    SharedString::from(trimmed)
}

fn format_grouped_int(rounded: f64) -> String {
    let sign = if rounded < 0.0 { "-" } else { "" };
    let digits = format!("{:.0}", rounded.abs());
    if digits.len() <= 3 {
        return format!("{sign}{digits}");
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    out.push_str(sign);
    let rem = digits.len() % 3;
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (i == rem || (i > rem && (i - rem) % 3 == 0)) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(super) fn legend_row(
    entries: &[(String, Hsla)],
    palette: Palette,
) -> impl gpui_kit::IntoElement + use<> {
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(u(14.))
        .gap_y(u(4.))
        .pb(u(6.))
        .children(entries.iter().map(|(name, color)| {
            div()
                .flex()
                .items_center()
                .gap(u(6.))
                .child(div().size(u(7.)).rounded_full().bg(*color))
                .child(
                    div()
                        .text_size(u(11.5))
                        .text_color(palette.text_soft)
                        .child(SharedString::from(name.clone())),
                )
        }))
}

/// Renders a multi-series smooth AreaChart with vertical top-down gradient fills,
/// smart Y-axis domain framing, and formatted hover tooltips.
pub(crate) fn render_area(
    chart_id: usize,
    spec: &SeriesChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let rows = build_series_rows(&spec.x, spec.series.len(), |s, i| spec.series[s].values[i]);
    let legend: Vec<(String, Hsla)> = spec
        .series
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.clone(), tone_color(s.color, i, palette)))
        .collect();

    let mut chart = AreaChart::new(rows)
        .id(("visual-area", chart_id))
        .x(|row: &SeriesPoint| row.label.clone())
        .y_axis(true)
        .y_tick_format(format_chart_number)
        .tooltip_value(|_, _, v| format_chart_number(v))
        .grid(true)
        .appear(live);
    if let Some((lo, hi)) = tight_y_domain(&spec.series) {
        chart = chart.y_domain(lo, hi);
    }
    if spec.x.len() > 8 {
        chart = chart.x_tick_count(6);
    }

    for (idx, s) in spec.series.iter().enumerate() {
        let color = tone_color(s.color, idx, palette);
        chart = chart
            .y(move |row: &SeriesPoint| row.values[idx])
            .stroke(color)
            .fill(linear_gradient(
                180.,
                linear_color_stop(color.opacity(0.30), 0.0),
                linear_color_stop(color.opacity(0.01), 1.0),
            ))
            .natural()
            .name(s.name.clone());
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(legend_row(&legend, palette))
        .child(div().w_full().h(u(210.)).child(chart))
        .into_any_element()
}

/// Renders a crisp single- or multi-series line chart with natural cubic curves,
/// smart Y-axis framing, and unified hover tooltips.
///
/// `gpui_component::chart::LineChart` holds one series, so multi-series specs
/// render via `AreaChart` with transparent fills to preserve every series and
/// its multi-row crosshair tooltip.
pub(crate) fn render_line(
    chart_id: usize,
    spec: &SeriesChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let rows = build_series_rows(&spec.x, spec.series.len(), |s, i| spec.series[s].values[i]);
    let legend: Vec<(String, Hsla)> = spec
        .series
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.clone(), tone_color(s.color, i, palette)))
        .collect();

    let body = if spec.series.len() == 1 {
        let s = &spec.series[0];
        let color = tone_color(s.color, 0, palette);
        let mut chart = LineChart::new(rows)
            .id(("visual-line", chart_id))
            .x(|row: &SeriesPoint| row.label.clone())
            .y(|row: &SeriesPoint| row.values[0])
            .stroke(color)
            .natural()
            .dot()
            .name(s.name.clone())
            .y_axis(true)
            .y_tick_format(format_chart_number)
            .tooltip_value(|_, v| format_chart_number(v))
            .grid(true)
            .appear(live);
        if let Some((lo, hi)) = tight_y_domain(&spec.series) {
            chart = chart.y_domain(lo, hi);
        }
        if spec.x.len() > 8 {
            chart = chart.x_tick_count(6);
        }
        div().w_full().h(u(210.)).child(chart).into_any_element()
    } else {
        let mut chart = AreaChart::new(rows)
            .id(("visual-line-multi", chart_id))
            .x(|row: &SeriesPoint| row.label.clone())
            .y_axis(true)
            .y_tick_format(format_chart_number)
            .tooltip_value(|_, _, v| format_chart_number(v))
            .grid(true)
            .appear(live);
        if let Some((lo, hi)) = tight_y_domain(&spec.series) {
            chart = chart.y_domain(lo, hi);
        }
        if spec.x.len() > 8 {
            chart = chart.x_tick_count(6);
        }
        for (idx, s) in spec.series.iter().enumerate() {
            let color = tone_color(s.color, idx, palette);
            chart = chart
                .y(move |row: &SeriesPoint| row.values[idx])
                .stroke(color)
                .fill(transparent_black())
                .natural()
                .name(s.name.clone());
        }
        div().w_full().h(u(210.)).child(chart).into_any_element()
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(legend_row(&legend, palette))
        .child(body)
        .into_any_element()
}

#[derive(Clone)]
struct BarPoint {
    label: SharedString,
    value: f64,
    color: Hsla,
}

/// Renders a rounded, gradient-lit native BarChart with hover dimming and tooltips.
pub(crate) fn render_bar(
    chart_id: usize,
    spec: &BarChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let bars: Vec<BarPoint> = if !spec.items.is_empty() {
        spec.items
            .iter()
            .enumerate()
            .map(|(idx, item)| BarPoint {
                label: SharedString::from(item.label.clone()),
                value: item.value,
                color: tone_color(item.color, idx, palette),
            })
            .collect()
    } else if let Some(first) = spec.series.first() {
        let color = tone_color(first.color, 0, palette);
        spec.x
            .iter()
            .zip(&first.values)
            .map(|(label, &value)| BarPoint {
                label: SharedString::from(label.clone()),
                value,
                color,
            })
            .collect()
    } else {
        Vec::new()
    };

    let dense = bars.len() > 8;
    let mut chart = BarChart::new(bars)
        .id(("visual-bar", chart_id))
        .band(|d: &BarPoint| d.label.clone())
        .value(|d: &BarPoint| d.value)
        .fill_gradient(|d: &BarPoint, _, _| {
            [
                linear_color_stop(d.color.opacity(0.42), 0.0),
                linear_color_stop(d.color, 1.0),
            ]
        })
        .corner_radii(Corners {
            top_left: px(5.),
            top_right: px(5.),
            bottom_left: px(2.),
            bottom_right: px(2.),
        })
        .value_axis(true)
        .value_tick_format(format_chart_number)
        .tooltip_value(|_, v| format_chart_number(v))
        .grid(true)
        .appear(live);
    if dense {
        chart = chart.band_tick_count(6);
    }

    div().w_full().h(u(210.)).child(chart).into_any_element()
}

#[derive(Clone)]
struct CandlePoint {
    label: SharedString,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
}

/// Renders an interactive OHLC CandlestickChart with hover highlight band and OHLC tooltips.
pub(crate) fn render_candlestick(
    chart_id: usize,
    spec: &CandlestickChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let candles: Vec<CandlePoint> = spec
        .candles
        .iter()
        .map(|c| CandlePoint {
            label: SharedString::from(c.label.clone()),
            open: c.open,
            high: c.high,
            low: c.low,
            close: c.close,
        })
        .collect();
    let tick_margin = (candles.len() / 6).max(1);

    let chart = CandlestickChart::new(candles)
        .id(("visual-candle", chart_id))
        .x(|c: &CandlePoint| c.label.clone())
        .open(|c: &CandlePoint| c.open)
        .high(|c: &CandlePoint| c.high)
        .low(|c: &CandlePoint| c.low)
        .close(|c: &CandlePoint| c.close)
        .tick_margin(tick_margin)
        .tooltip_value(|_, _, v| format_chart_number(v))
        .bullish(sage(palette))
        .bearish(palette.clay)
        .grid(true)
        .appear(live);

    div().w_full().h(u(220.)).child(chart).into_any_element()
}
