//! KPI metric cards, native `PathBuilder` sparklines, and Renoa tone pigment helpers.

use gpui_kit::{
    AnyElement, FontWeight, Hsla, IntoElement as _, ParentElement as _, PathBuilder, PathStyle,
    SharedString, StrokeOptions, Styled as _, canvas, div, point, prelude::FluentBuilder as _, px,
    rgb,
};
use lyon_tessellation::{LineCap, LineJoin};

use super::parse::{MetricItem, MetricsSpec, Tone};
use crate::theme::{Palette, u};

/// Whether `palette` is Renoa's dark Graphite surface.
pub(super) fn is_dark(palette: Palette) -> bool {
    palette.background.l < 0.5
}

/// Curated Renoa sage accent matching Graphite and Paper luminance.
pub(super) fn sage(palette: Palette) -> Hsla {
    if is_dark(palette) {
        rgb(0x62d49b).into()
    } else {
        rgb(0x248a57).into()
    }
}

/// Maps an optional semantic tone (or fallback series index) to Renoa's pigments.
pub(super) fn tone_color(tone: Option<Tone>, index: usize, palette: Palette) -> Hsla {
    match tone {
        Some(Tone::Clay) => palette.clay,
        Some(Tone::Cobalt) => palette.cobalt,
        Some(Tone::Ochre) => palette.ochre,
        Some(Tone::Sage) => sage(palette),
        None => match index % 4 {
            0 => palette.clay,
            1 => palette.cobalt,
            2 => palette.ochre,
            _ => sage(palette),
        },
    }
}

/// Renders a responsive row of glossy KPI metric cards with native vector sparklines.
pub(super) fn render_metrics(spec: &MetricsSpec, palette: Palette) -> AnyElement {
    let rim = if is_dark(palette) {
        palette.text.opacity(0.08)
    } else {
        palette.text.opacity(0.06)
    };
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(u(10.))
        .children(spec.items.iter().enumerate().map(|(idx, item)| {
            let accent = tone_color(item.tone, idx, palette);
            metric_tile(item, accent, rim, palette)
        }))
        .into_any_element()
}

fn metric_tile(
    item: &MetricItem,
    accent: Hsla,
    rim: Hsla,
    palette: Palette,
) -> impl gpui_kit::IntoElement + use<> {
    let spark = item.spark.clone();
    let has_spark = spark.len() >= 2;
    div()
        .flex_1()
        .min_w(u(158.))
        .relative()
        .overflow_hidden()
        .rounded(u(13.))
        .bg(palette.surface_raised)
        .border_1()
        .border_color(palette.outline)
        .px(u(13.))
        .py(u(11.))
        .flex()
        .flex_col()
        .gap(u(6.))
        // Subtle 1px top specular catch inside each tile
        .child(
            div()
                .absolute()
                .top_0()
                .left(u(10.))
                .right(u(10.))
                .h(px(1.))
                .bg(rim),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(u(6.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(u(11.5))
                        .text_color(palette.secondary)
                        .child(SharedString::from(item.label.clone())),
                )
                .when_some(item.delta.clone(), |row, delta| {
                    row.child(
                        div()
                            .flex_none()
                            .px(u(6.))
                            .py(u(1.5))
                            .rounded_full()
                            .bg(accent.opacity(0.14))
                            .text_size(u(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(SharedString::from(delta)),
                    )
                }),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_end()
                .justify_between()
                .gap(u(8.))
                .child(
                    div()
                        .text_size(u(22.))
                        .line_height(u(25.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .child(SharedString::from(item.value.clone())),
                )
                .when(has_spark, |row| {
                    row.child(sparkline_canvas(spark, accent, palette))
                }),
        )
        .when_some(item.note.clone(), |tile, note| {
            tile.child(
                div()
                    .text_size(u(11.))
                    .text_color(palette.secondary)
                    .truncate()
                    .child(SharedString::from(note)),
            )
        })
}

fn sparkline_canvas(
    points: Vec<f64>,
    accent: Hsla,
    palette: Palette,
) -> impl gpui_kit::IntoElement + use<> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if points.len() < 2 {
                return;
            }
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            if width <= 4.0 || height <= 4.0 {
                return;
            }
            let mut min_v = f64::INFINITY;
            let mut max_v = f64::NEG_INFINITY;
            for &v in &points {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
            let span = (max_v - min_v).max(1e-9);
            let pad = 3.5_f32;
            let usable_w = (width - pad * 2.0).max(1.0);
            let usable_h = (height - pad * 2.0).max(1.0);
            let last_idx = (points.len() - 1) as f32;

            let coords: Vec<gpui_kit::Point<gpui_kit::Pixels>> = points
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let x = f32::from(bounds.origin.x) + pad + (i as f32 / last_idx) * usable_w;
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "normalized sparkline coordinate in [0.0, 1.0]"
                    )]
                    let norm = ((v - min_v) / span) as f32;
                    let y = f32::from(bounds.origin.y) + pad + (1.0 - norm) * usable_h;
                    point(px(x), px(y))
                })
                .collect();

            // Subtle satin under-stroke (smooth Catmull-Rom cubic curve)
            let halo_style = StrokeOptions {
                line_width: 4.5,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            let mut halo = PathBuilder::fill().with_style(PathStyle::Stroke(halo_style));
            trace_smooth_curve(&mut halo, &coords);
            if let Ok(built) = halo.build() {
                window.paint_path(built, accent.opacity(0.14));
            }

            // Crisp core vector line
            let line_style = StrokeOptions {
                line_width: 1.8,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            let mut line = PathBuilder::fill().with_style(PathStyle::Stroke(line_style));
            trace_smooth_curve(&mut line, &coords);
            if let Ok(built) = line.build() {
                window.paint_path(built, accent);
            }

            // Crisp jewel-like endpoint dot
            if let Some(&tip) = coords.last() {
                let outer = StrokeOptions {
                    line_width: 5.6,
                    line_cap: LineCap::Round,
                    ..Default::default()
                };
                let mut ring = PathBuilder::fill().with_style(PathStyle::Stroke(outer));
                ring.move_to(tip);
                ring.line_to(point(tip.x + px(0.1), tip.y));
                if let Ok(built) = ring.build() {
                    window.paint_path(built, accent);
                }
                let inner = StrokeOptions {
                    line_width: 2.4,
                    line_cap: LineCap::Round,
                    ..Default::default()
                };
                let mut core = PathBuilder::fill().with_style(PathStyle::Stroke(inner));
                core.move_to(tip);
                core.line_to(point(tip.x + px(0.1), tip.y));
                if let Ok(built) = core.build() {
                    window.paint_path(built, palette.card);
                }
            }
        },
    )
    .w(u(76.))
    .h(u(28.))
    .flex_none()
}

/// Traces a smooth Catmull-Rom cubic spline through `coords` using GPUI's
/// native `cubic_bezier_to`, matching the natural curves of `gpui-component` charts.
fn trace_smooth_curve(builder: &mut PathBuilder, coords: &[gpui_kit::Point<gpui_kit::Pixels>]) {
    let Some(&first) = coords.first() else {
        return;
    };
    builder.move_to(first);
    if coords.len() == 2 {
        builder.line_to(coords[1]);
        return;
    }
    for i in 0..coords.len() - 1 {
        let p0 = if i == 0 { coords[0] } else { coords[i - 1] };
        let p1 = coords[i];
        let p2 = coords[i + 1];
        let p3 = if i + 2 < coords.len() {
            coords[i + 2]
        } else {
            coords[coords.len() - 1]
        };
        let c1 = point(
            px(f32::from(p1.x) + (f32::from(p2.x) - f32::from(p0.x)) / 6.0),
            px(f32::from(p1.y) + (f32::from(p2.y) - f32::from(p0.y)) / 6.0),
        );
        let c2 = point(
            px(f32::from(p2.x) - (f32::from(p3.x) - f32::from(p1.x)) / 6.0),
            px(f32::from(p2.y) - (f32::from(p3.y) - f32::from(p1.y)) / 6.0),
        );
        builder.cubic_bezier_to(c1, c2, p2);
    }
}
