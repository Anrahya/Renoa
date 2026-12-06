//! Native GPU-rendered inline visual cards for agent messages: KPI metric strips,
//! interactive charts (`gpui-component::chart`), Pele diagrams (`bezel-mermaid`),
//! and A2UI-style clickable action controls.

pub(crate) mod breakdown;
pub(crate) mod charts;
mod diagram;
pub(crate) mod metrics;
pub(super) mod parse;
pub(crate) mod spec;
#[cfg(test)]
mod tests;

use gpui_kit::{
    AnyElement, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, component::clipboard::Clipboard, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px,
};

use crate::{
    chats::Chats,
    theme::{Palette, u},
};
use breakdown::{render_pie, render_radar, render_sankey};
use charts::{render_area, render_bar, render_candlestick, render_line};
use diagram::{compile_diagram, render_diagram};
use metrics::{is_dark, render_metrics, sage};
use parse::{ControlsSpec, VisualBlock, VisualSpec};

pub(in crate::chats) fn card_element_id(
    row_index: usize,
    block_index: usize,
) -> (&'static str, usize) {
    (
        "visual-card",
        row_index.wrapping_mul(1024).wrapping_add(block_index),
    )
}

pub(in crate::chats) fn action_element_id(
    row_index: usize,
    block_index: usize,
    action_index: usize,
) -> (&'static str, usize) {
    let (_, card) = card_element_id(row_index, block_index);
    (
        "visual-action",
        card.wrapping_mul(16).wrapping_add(action_index),
    )
}

/// Renders one validated inline visual block wrapped in Renoa's luminous card shell.
/// Returns `None` if a Pele diagram fails to compile so the caller can fall back to Markdown.
pub(super) fn render_visual(
    row_index: usize,
    block_index: usize,
    block: &VisualBlock,
    live: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> Option<AnyElement> {
    let (_, chart_id) = card_element_id(row_index, block_index);
    let (accent, title, subtitle, body) = match &block.spec {
        VisualSpec::Metrics(spec) => (
            sage(palette),
            spec.title.as_deref().unwrap_or("Metrics"),
            spec.subtitle.as_deref(),
            render_metrics(spec, palette),
        ),
        VisualSpec::Area(spec) => (
            palette.clay,
            spec.title.as_deref().unwrap_or("Trend"),
            spec.subtitle.as_deref(),
            render_area(chart_id, spec, live, palette),
        ),
        VisualSpec::Line(spec) => (
            palette.cobalt,
            spec.title.as_deref().unwrap_or("Series"),
            spec.subtitle.as_deref(),
            render_line(chart_id, spec, live, palette),
        ),
        VisualSpec::Bar(spec) => (
            palette.clay,
            spec.title.as_deref().unwrap_or("Comparison"),
            spec.subtitle.as_deref(),
            render_bar(chart_id, spec, live, palette),
        ),
        VisualSpec::Candlestick(spec) => (
            sage(palette),
            spec.title.as_deref().unwrap_or("Price Action"),
            spec.subtitle.as_deref(),
            render_candlestick(chart_id, spec, live, palette),
        ),
        VisualSpec::Pie(spec) => (
            palette.ochre,
            spec.title.as_deref().unwrap_or("Breakdown"),
            spec.subtitle.as_deref(),
            render_pie(chart_id, spec, live, palette),
        ),
        VisualSpec::Radar(spec) => (
            palette.cobalt,
            spec.title.as_deref().unwrap_or("Profile"),
            spec.subtitle.as_deref(),
            render_radar(chart_id, spec, live, palette),
        ),
        VisualSpec::Sankey(spec) => (
            palette.clay,
            spec.title.as_deref().unwrap_or("Flow"),
            spec.subtitle.as_deref(),
            render_sankey(chart_id, spec, live, palette),
        ),
        VisualSpec::Diagram(spec) => {
            let compiled = compile_diagram(&spec.source, palette)?;
            let fallback_sub = compiled.kind_label();
            let title = spec.title.as_deref().unwrap_or("Diagram");
            let body = render_diagram(&compiled, palette);
            return Some(visual_card(
                chart_id,
                palette.ochre,
                title,
                Some(fallback_sub),
                &block.source,
                body,
                palette,
            ));
        }
        VisualSpec::Controls(spec) => (
            palette.clay,
            spec.title.as_deref().unwrap_or("Actions"),
            spec.subtitle.as_deref(),
            render_controls(row_index, block_index, spec, chats, palette),
        ),
    };

    Some(visual_card(
        chart_id,
        accent,
        title,
        subtitle,
        &block.source,
        body,
        palette,
    ))
}

/// Subtle placeholder pill shown while a visual block is still streaming in.
pub(super) fn render_streaming(label: &'static str, palette: Palette) -> AnyElement {
    div()
        .w_full()
        .px(u(14.))
        .py(u(10.))
        .rounded(u(14.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .items_center()
        .gap(u(8.))
        .child(div().size(u(7.)).rounded_full().bg(palette.clay))
        .child(
            div()
                .text_size(u(12.5))
                .text_color(palette.secondary)
                .child(label),
        )
        .into_any_element()
}

fn visual_card(
    card_id: usize,
    accent: Hsla,
    title: &str,
    subtitle: Option<&str>,
    source: &str,
    body: AnyElement,
    palette: Palette,
) -> AnyElement {
    let dark = is_dark(palette);
    let top_rim = if dark {
        palette.text.opacity(0.16)
    } else {
        palette.text.opacity(0.08)
    };
    let header_sheen = linear_gradient(
        180.,
        linear_color_stop(
            if dark {
                palette.text.opacity(0.055)
            } else {
                accent.opacity(0.045)
            },
            0.0,
        ),
        linear_color_stop(palette.card.opacity(0.0), 1.0),
    );
    div()
        .id(("visual-card", card_id))
        .test_support()
        .w_full()
        .relative()
        .overflow_hidden()
        .rounded(u(16.))
        .bg(palette.card)
        .border_1()
        .border_color(if dark {
            palette.outline_strong.opacity(0.72)
        } else {
            palette.outline
        })
        .shadow_sm()
        // Crisp 1px top specular bevel rim
        .child(
            div()
                .absolute()
                .top_0()
                .left(u(14.))
                .right(u(14.))
                .h(px(1.))
                .bg(top_rim),
        )
        .child(
            div()
                .w_full()
                .px(u(15.))
                .py(u(10.))
                .bg(header_sheen)
                .border_b_1()
                .border_color(palette.outline)
                .flex()
                .items_center()
                .justify_between()
                .gap(u(8.))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .child(
                            div()
                                .size(u(11.))
                                .flex_none()
                                .rounded_full()
                                .bg(accent.opacity(0.22))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(div().size(u(6.)).rounded_full().bg(accent)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(u(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child(SharedString::from(title.to_owned())),
                        )
                        .when_some(subtitle, |row, sub| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_size(u(11.5))
                                    .text_color(palette.secondary)
                                    .child(SharedString::from(format!("· {sub}"))),
                            )
                        }),
                )
                .child(
                    Clipboard::new(("visual-copy", card_id))
                        .value(SharedString::from(source.to_owned()))
                        .tooltip("Copy source"),
                ),
        )
        .child(div().w_full().p(u(14.)).child(body))
        .into_any_element()
}

fn render_controls(
    row_index: usize,
    block_index: usize,
    spec: &ControlsSpec,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(8.))
        .children(spec.actions.iter().enumerate().map(|(idx, action)| {
            let chats = chats.clone();
            let reply = action.send.clone();
            let primary = action.primary;
            let (bg, border, text) = if primary {
                (palette.clay, palette.clay, palette.background)
            } else {
                (palette.surface_raised, palette.outline_strong, palette.text)
            };
            let show_preview = action.send.trim() != action.label.trim();
            let preview_color = if primary {
                palette.background.opacity(0.8)
            } else {
                palette.secondary
            };
            div()
                .id(action_element_id(row_index, block_index, idx))
                .test_support()
                .px(u(13.))
                .py(u(6.5))
                .rounded_full()
                .bg(bg)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .gap(u(6.))
                .text_size(u(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text)
                .cursor_pointer()
                .hover(move |pill| {
                    if primary {
                        pill.opacity(0.88)
                    } else {
                        pill.bg(palette.selected)
                            .border_color(palette.outline_strong)
                    }
                })
                .on_click(move |_, _, cx| {
                    chats.update(cx, |chats, cx| {
                        chats.send_quick_reply(reply.clone(), cx);
                    });
                })
                .child(SharedString::from(action.label.clone()))
                .when(show_preview, |pill| {
                    pill.child(
                        div()
                            .max_w(u(220.))
                            .truncate()
                            .text_size(u(11.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(preview_color)
                            .child(SharedString::from(format!("→ {}", action.send.trim()))),
                    )
                })
        }))
        .into_any_element()
}
