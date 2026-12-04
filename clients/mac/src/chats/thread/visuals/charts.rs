//! Native GPU-rendered charts powered by `gpui-component::chart`, styled
//! exclusively in Renoa's Graphite & Paper pigments.

use std::collections::HashMap;

use gpui_kit::{
    AnyElement, Corners, Hsla, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    component::{
        chart::{AreaChart, BarChart, LineChart, PieChart, RadarChart, SankeyChart},
        plot::shape::SankeyLink,
    },
    div, linear_color_stop, linear_gradient, px,
};

use super::{
    metrics::tone_color,
    parse::{BarChartSpec, PieChartSpec, RadarChartSpec, SankeyChartSpec, SeriesChartSpec},
};
use crate::theme::{Palette, u};

#[derive(Clone)]
struct SeriesPoint {
    label: SharedString,
    values: Vec<f64>,
}

fn build_series_rows(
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

fn legend_row(entries: &[(String, Hsla)], palette: Palette) -> impl gpui_kit::IntoElement + use<> {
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

/// Renders a multi-series smooth AreaChart with vertical gradient fills and hover tooltips.
pub(super) fn render_area(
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
        .grid(true)
        .appear(live);

    for (idx, s) in spec.series.iter().enumerate() {
        let color = tone_color(s.color, idx, palette);
        chart = chart
            .y(move |row: &SeriesPoint| row.values[idx])
            .stroke(color)
            .fill(linear_gradient(
                0.,
                linear_color_stop(color.opacity(0.32), 1.),
                linear_color_stop(color.opacity(0.01), 0.),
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

/// Renders a crisp multi-series LineChart with natural curves, dots, and hover tooltips.
pub(super) fn render_line(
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

    let mut chart = LineChart::new(rows)
        .id(("visual-line", chart_id))
        .x(|row: &SeriesPoint| row.label.clone())
        .y_axis(true)
        .grid(true)
        .appear(live);

    for (idx, s) in spec.series.iter().enumerate() {
        let color = tone_color(s.color, idx, palette);
        chart = chart
            .y(move |row: &SeriesPoint| row.values[idx])
            .stroke(color)
            .natural()
            .dot()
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

#[derive(Clone)]
struct BarPoint {
    label: SharedString,
    value: f64,
    color: Hsla,
}

/// Renders a rounded, gradient-lit native BarChart with hover dimming and tooltips.
pub(super) fn render_bar(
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

    let chart = BarChart::new(bars)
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
        .grid(true)
        .appear(live);

    div().w_full().h(u(210.)).child(chart).into_any_element()
}

#[derive(Clone)]
struct SlicePoint {
    label: SharedString,
    value: f32,
    color: Hsla,
}

/// Renders a crisp donut PieChart with legend and hover tooltips.
pub(super) fn render_pie(
    chart_id: usize,
    spec: &PieChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let slices: Vec<SlicePoint> = spec
        .items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "PieChart slice weights are finite display proportions"
            )]
            let value = item.value as f32;
            SlicePoint {
                label: SharedString::from(item.label.clone()),
                value,
                color: tone_color(item.color, idx, palette),
            }
        })
        .collect();
    let legend: Vec<(String, Hsla)> = slices
        .iter()
        .map(|s| (s.label.to_string(), s.color))
        .collect();

    let total: f64 = spec.items.iter().map(|i| i.value).sum();
    let min_share = if total > 0.0 {
        spec.items
            .iter()
            .map(|i| i.value / total)
            .fold(1.0_f64, f64::min)
    } else {
        1.0
    };
    let pad_angle = if min_share < 0.015 { 0.0 } else { 0.03 };

    let chart = PieChart::new(slices)
        .id(("visual-pie", chart_id))
        .value(|s: &SlicePoint| s.value)
        .color(|s: &SlicePoint| s.color)
        .tooltip_name(|s: &SlicePoint| s.label.clone())
        .inner_radius(48.)
        .outer_radius(82.)
        .pad_angle(pad_angle)
        .appear(live);

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(legend_row(&legend, palette))
        .child(div().w_full().h(u(200.)).child(chart))
        .into_any_element()
}

/// Renders a multi-series RadarChart with crisp polygons and hover dots.
pub(super) fn render_radar(
    chart_id: usize,
    spec: &RadarChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let rows = build_series_rows(&spec.axes, spec.series.len(), |s, i| {
        spec.series[s].values[i]
    });
    let legend: Vec<(String, Hsla)> = spec
        .series
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.clone(), tone_color(s.color, i, palette)))
        .collect();

    let mut chart = RadarChart::new(rows)
        .id(("visual-radar", chart_id))
        .label(|row: &SeriesPoint| row.label.clone())
        .label_color(palette.secondary)
        .outer_radius(80.)
        .grid(true)
        .grid_levels(4)
        .dot()
        .appear(live);

    for (idx, s) in spec.series.iter().enumerate() {
        let color = tone_color(s.color, idx, palette);
        chart = chart
            .value(move |row: &SeriesPoint| row.values[idx])
            .stroke(color)
            .fill(color.opacity(0.18))
            .name(s.name.clone());
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(legend_row(&legend, palette))
        .child(div().w_full().h(u(225.)).child(chart))
        .into_any_element()
}

#[derive(Clone)]
struct FlowNode {
    name: SharedString,
    color: Hsla,
}

/// Renders a SankeyChart with rounded nodes, tinted flows, and hover focus.
pub(super) fn render_sankey(
    chart_id: usize,
    spec: &SankeyChartSpec,
    live: bool,
    palette: Palette,
) -> AnyElement {
    let mut node_index: HashMap<String, usize> = HashMap::new();
    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut links: Vec<SankeyLink> = Vec::with_capacity(spec.flows.len());

    for flow in &spec.flows {
        let from = flow.from.trim();
        let to = flow.to.trim();
        let src = *node_index.entry(from.to_owned()).or_insert_with(|| {
            let i = nodes.len();
            nodes.push(FlowNode {
                name: SharedString::from(from.to_owned()),
                color: tone_color(flow.color, i, palette),
            });
            i
        });
        let dst = *node_index.entry(to.to_owned()).or_insert_with(|| {
            let i = nodes.len();
            nodes.push(FlowNode {
                name: SharedString::from(to.to_owned()),
                color: tone_color(None, i, palette),
            });
            i
        });
        links.push(SankeyLink::new(src, dst, flow.value));
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "bounded node count (<= 2 * MAX_FLOWS) fits losslessly in f32"
    )]
    let height = (nodes.len() as f32 * 26.0).clamp(200.0, 420.0);
    let chart = SankeyChart::new(nodes, links)
        .id(("visual-sankey", chart_id))
        .node_width(10.)
        .node_padding(14.)
        .node_corner_radius(px(4.))
        .node_color(|node: &FlowNode| node.color)
        .node_label(|node: &FlowNode| node.name.clone())
        .appear(live);

    div().w_full().h(u(height)).child(chart).into_any_element()
}
