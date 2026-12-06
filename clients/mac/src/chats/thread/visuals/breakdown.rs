//! Categorical breakdown, profile, and flow charts (`PieChart`, `RadarChart`,
//! `SankeyChart`) powered by `gpui-component::chart`.

use std::collections::HashMap;

use gpui_kit::{
    AnyElement, Hsla, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    component::{
        chart::{PieChart, RadarChart, SankeyChart},
        plot::shape::SankeyLink,
    },
    div, px,
};

use super::{
    charts::{SeriesPoint, build_series_rows, format_chart_number, legend_row},
    metrics::tone_color,
    parse::{PieChartSpec, RadarChartSpec, SankeyChartSpec},
};
use crate::theme::{Palette, u};

#[derive(Clone)]
struct SlicePoint {
    label: SharedString,
    value: f32,
    color: Hsla,
}

/// Renders a crisp donut PieChart with legend and hover tooltips.
pub(crate) fn render_pie(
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
        .tooltip_value(|_, _, v| format_chart_number(v))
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
        .tooltip_value(|_, v| format_chart_number(v))
        .appear(live);

    div().w_full().h(u(height)).child(chart).into_any_element()
}
