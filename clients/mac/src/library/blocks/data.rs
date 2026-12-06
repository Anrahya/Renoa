//! Read-only structured data block renderers for Renoa Library boards:
//! `entries`, `metrics`, `table`, `chart`, and `markdown`.

use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, prelude::FluentBuilder as _,
};

use super::{card_shell, markdown_view, section_heading, tone_tag};
use crate::{
    chats::thread::visuals::{
        breakdown::render_pie,
        charts::{render_area, render_bar, render_candlestick, render_line},
        metrics::render_metrics,
        spec::{
            BarChartSpec, CandleDatum, CandlestickChartSpec, LabeledDatum, MetricItem, MetricsSpec,
            PieChartSpec, SeriesChartSpec, SeriesSpec, Tone as VisualTone,
        },
    },
    library::{
        Library,
        model::{CandlePoint, ChartSeries, ChartType, LabeledValue, LedgerEntry, MetricCard, Tone},
    },
    theme::{Palette, u},
};

pub(super) fn render_entries(
    slug: &str,
    block_idx: usize,
    block_id: &str,
    title: Option<&str>,
    items: &[LedgerEntry],
    palette: Palette,
    cx: &mut Context<Library>,
) -> AnyElement {
    let cards = items.iter().enumerate().map(|(entry_idx, entry)| {
        let status_tag = entry
            .status_label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|label| tone_tag(entry.status, label, palette));
        let body_el = entry
            .body
            .as_deref()
            .filter(|b| !b.trim().is_empty())
            .map(|body| {
                let id = format!("lib-entry-{slug}-{block_id}-{block_idx}-{entry_idx}");
                markdown_view(id, body, palette, cx)
            });

        div()
            .w_full()
            .p(u(14.))
            .rounded(u(12.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.outline)
            .flex()
            .flex_col()
            .gap(u(8.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(u(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(u(2.))
                            .child(
                                div()
                                    .text_size(u(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text)
                                    .child(SharedString::from(entry.title.clone())),
                            )
                            .when_some(
                                entry.subtitle.as_deref().filter(|s| !s.trim().is_empty()),
                                |col, sub| {
                                    col.child(
                                        div()
                                            .text_size(u(12.))
                                            .text_color(palette.secondary)
                                            .child(SharedString::from(sub.to_owned())),
                                    )
                                },
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(u(8.))
                            .children(status_tag)
                            .when_some(
                                entry.date.as_deref().filter(|d| !d.trim().is_empty()),
                                |row, date| {
                                    row.child(
                                        div()
                                            .text_size(u(11.5))
                                            .text_color(palette.secondary)
                                            .child(SharedString::from(date.to_owned())),
                                    )
                                },
                            ),
                    ),
            )
            .when(!entry.fields.is_empty(), |card| {
                card.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .gap_x(u(16.))
                        .gap_y(u(6.))
                        .pt(u(4.))
                        .border_t_1()
                        .border_color(palette.divider)
                        .children(entry.fields.iter().map(|field| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(u(1.))
                                .child(
                                    div()
                                        .text_size(u(10.5))
                                        .text_color(palette.secondary)
                                        .child(SharedString::from(field.label.clone())),
                                )
                                .child(
                                    div()
                                        .text_size(u(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_soft)
                                        .child(SharedString::from(field.value.clone())),
                                )
                        })),
                )
            })
            .children(body_el)
    });

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(8.))
        .when_some(title, |col, title| {
            col.child(section_heading(title, palette))
        })
        .when(items.is_empty(), |col| {
            col.child(
                card_shell(palette).child(
                    div()
                        .text_size(u(12.5))
                        .text_color(palette.secondary)
                        .child("No entries yet."),
                ),
            )
        })
        .children(cards)
        .into_any_element()
}

pub(super) fn render_metrics_block(
    title: Option<&str>,
    items: &[MetricCard],
    palette: Palette,
) -> AnyElement {
    let spec = MetricsSpec {
        title: title.map(str::to_owned),
        subtitle: None,
        items: items
            .iter()
            .map(|m| MetricItem {
                label: m.label.clone(),
                value: m.value.clone(),
                delta: None,
                note: m.note.clone(),
                tone: match m.status {
                    Tone::Neutral => None,
                    Tone::Success => Some(VisualTone::Sage),
                    Tone::Info => Some(VisualTone::Cobalt),
                    Tone::Warning => Some(VisualTone::Ochre),
                    Tone::Danger => Some(VisualTone::Clay),
                },
                spark: Vec::new(),
            })
            .collect(),
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(8.))
        .when_some(title, |col, title| {
            col.child(section_heading(title, palette))
        })
        .child(render_metrics(&spec, palette))
        .into_any_element()
}

pub(super) fn render_table(
    title: Option<&str>,
    columns: &[String],
    rows: &[Vec<String>],
    palette: Palette,
) -> AnyElement {
    let header = div()
        .w_full()
        .px(u(12.))
        .py(u(8.))
        .bg(palette.surface_raised)
        .border_b_1()
        .border_color(palette.outline)
        .flex()
        .items_center()
        .gap(u(10.))
        .children(columns.iter().map(|col| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(u(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.secondary)
                .child(SharedString::from(col.clone()))
        }));

    let body = rows.iter().enumerate().map(|(r_idx, row)| {
        div()
            .w_full()
            .px(u(12.))
            .py(u(8.))
            .when(r_idx > 0, |el| {
                el.border_t_1().border_color(palette.divider)
            })
            .flex()
            .items_center()
            .gap(u(10.))
            .children(row.iter().map(|cell| {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(u(12.5))
                    .text_color(palette.text_soft)
                    .child(SharedString::from(cell.clone()))
            }))
    });

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(8.))
        .when_some(title, |col, title| {
            col.child(section_heading(title, palette))
        })
        .child(
            div()
                .w_full()
                .rounded(u(12.))
                .bg(palette.card)
                .border_1()
                .border_color(palette.outline)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .children(body),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_chart(
    block_idx: usize,
    title: Option<&str>,
    chart_type: ChartType,
    x: &[String],
    series: &[ChartSeries],
    items: &[LabeledValue],
    candles: &[CandlePoint],
    palette: Palette,
) -> AnyElement {
    let chart_id = 0x5000_usize.wrapping_add(block_idx);
    let to_series = |src: &[ChartSeries]| -> Vec<SeriesSpec> {
        src.iter()
            .map(|s| SeriesSpec {
                name: s.name.clone(),
                color: None,
                values: s.values.clone(),
            })
            .collect()
    };
    let to_labeled = |src: &[LabeledValue]| -> Vec<LabeledDatum> {
        src.iter()
            .map(|i| LabeledDatum {
                label: i.label.clone(),
                value: i.value,
                color: None,
            })
            .collect()
    };
    let body = match chart_type {
        ChartType::Area => render_area(
            chart_id,
            &SeriesChartSpec {
                title: title.map(str::to_owned),
                subtitle: None,
                x: x.to_vec(),
                series: to_series(series),
            },
            false,
            palette,
        ),
        ChartType::Line => render_line(
            chart_id,
            &SeriesChartSpec {
                title: title.map(str::to_owned),
                subtitle: None,
                x: x.to_vec(),
                series: to_series(series),
            },
            false,
            palette,
        ),
        ChartType::Bar => render_bar(
            chart_id,
            &BarChartSpec {
                title: title.map(str::to_owned),
                subtitle: None,
                items: to_labeled(items),
                x: x.to_vec(),
                series: to_series(series),
            },
            false,
            palette,
        ),
        ChartType::Candlestick => render_candlestick(
            chart_id,
            &CandlestickChartSpec {
                title: title.map(str::to_owned),
                subtitle: None,
                candles: candles
                    .iter()
                    .map(|c| CandleDatum {
                        label: c.label.clone(),
                        open: c.open,
                        high: c.high,
                        low: c.low,
                        close: c.close,
                    })
                    .collect(),
            },
            false,
            palette,
        ),
        ChartType::Pie => render_pie(
            chart_id,
            &PieChartSpec {
                title: title.map(str::to_owned),
                subtitle: None,
                items: to_labeled(items),
            },
            false,
            palette,
        ),
    };

    card_shell(palette)
        .when_some(title, |card, title| {
            card.child(
                div()
                    .text_size(u(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(SharedString::from(title.to_owned())),
            )
        })
        .child(body)
        .into_any_element()
}

pub(super) fn render_markdown(
    slug: &str,
    block_idx: usize,
    block_id: &str,
    title: Option<&str>,
    body: &str,
    palette: Palette,
    cx: &mut Context<Library>,
) -> AnyElement {
    let view_id = format!("lib-md-{slug}-{block_id}-{block_idx}");
    card_shell(palette)
        .when_some(title, |card, title| {
            card.child(
                div()
                    .text_size(u(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(SharedString::from(title.to_owned())),
            )
        })
        .child(markdown_view(view_id, body, palette, cx))
        .into_any_element()
}
