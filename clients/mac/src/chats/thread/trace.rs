//! Collapsible work-trace timelines (tool calls + folded interim notes),
//! live in-flight step rails, and scheduled/follow-up system chips.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, ease_out_quint,
    prelude::FluentBuilder as _, relative,
};

use crate::{
    chat::{WorkStep, WorkStepKind, format_duration, trace_summary_label},
    chats::Chats,
    theme::{Palette, u},
};

const SETTLE: Duration = Duration::from_millis(360);

/// Collapsible work trace pill + expandable step timeline rendered directly
/// above an agent's final reply.
pub(super) fn work_trace(
    index: usize,
    steps: &[WorkStep],
    expanded: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let label = trace_summary_label(steps);
    let any_failed = steps.iter().any(WorkStep::is_failed);
    let chevron = if expanded { "⌄" } else { "›" };
    let dot_color = if any_failed {
        palette.danger
    } else {
        palette.cobalt
    };
    let toggle_chats = chats.clone();

    let pill = div()
        .id(("work-trace", index))
        .test_support()
        .px(u(10.))
        .py(u(4.))
        .rounded_full()
        .bg(if any_failed {
            palette.danger.opacity(0.08)
        } else {
            palette.card
        })
        .border_1()
        .border_color(if any_failed {
            palette.danger.opacity(0.32)
        } else {
            palette.outline
        })
        .flex()
        .items_center()
        .gap(u(6.))
        .text_size(u(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if any_failed {
            palette.danger
        } else {
            palette.secondary
        })
        .cursor_pointer()
        .hover(|style| style.border_color(palette.outline_strong))
        .on_click(move |_: &ClickEvent, _, cx| {
            toggle_chats.update(cx, |chats, cx| chats.toggle_exchange(index, cx));
        })
        .child(div().size(u(6.)).rounded_full().bg(dot_color))
        .child(SharedString::from(label))
        .child(
            div()
                .text_size(u(11.5))
                .text_color(palette.secondary)
                .child(chevron),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(6.))
        .child(pill)
        .when(expanded, |column| column.child(step_drawer(steps, palette)))
        .into_any_element()
}

/// Live compact step rail shown inside the working row while tools run.
pub(super) fn live_trace(steps: &[WorkStep], palette: Palette) -> impl IntoElement {
    div()
        .id("live-trace")
        .test_support()
        .w_full()
        .max_w(relative(0.88))
        .px(u(12.))
        .py(u(8.))
        .rounded(u(12.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .flex_col()
        .gap(u(6.))
        .children(steps.iter().map(|step| live_step_row(step, palette)))
}

/// Compact, expandable chip for Host-scheduled routines and internal follow-ups (#307).
pub(super) fn system_run(
    index: usize,
    title: &str,
    body: &str,
    expanded: bool,
    live: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let has_body = !body.trim().is_empty();
    let chevron = if expanded { "⌄" } else { "›" };
    let toggle_chats = chats.clone();

    let chip = div()
        .id(("system-run", index))
        .test_support()
        .px(u(10.))
        .py(u(4.))
        .rounded_full()
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .items_center()
        .gap(u(6.))
        .text_size(u(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.secondary)
        .child(div().size(u(6.)).rounded_full().bg(palette.ochre))
        .child(SharedString::from(title.to_owned()))
        .when(has_body, |chip| {
            chip.cursor_pointer()
                .hover(|style| style.border_color(palette.outline_strong))
                .child(
                    div()
                        .text_size(u(11.5))
                        .text_color(palette.secondary)
                        .child(chevron),
                )
                .on_click(move |_: &ClickEvent, _, cx| {
                    toggle_chats.update(cx, |chats, cx| chats.toggle_exchange(index, cx));
                })
        });

    let column = div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(6.))
        .child(chip)
        .when(expanded && has_body, |col| {
            col.child(
                div()
                    .id(("system-run-body", index))
                    .test_support()
                    .max_w(relative(0.86))
                    .w_full()
                    .px(u(13.))
                    .py(u(9.))
                    .rounded(u(12.))
                    .bg(palette.card)
                    .border_1()
                    .border_color(palette.outline)
                    .text_size(u(12.5))
                    .line_height(u(18.5))
                    .text_color(palette.secondary)
                    .child(SharedString::from(body.to_owned())),
            )
        });

    if !live {
        return column.into_any_element();
    }
    column
        .relative()
        .with_animation(
            ("sys-arrive", index),
            Animation::new(SETTLE).with_easing(ease_out_quint()),
            |placed, t| placed.top(u(6. * (1. - t))).opacity(t),
        )
        .into_any_element()
}

fn step_drawer(steps: &[WorkStep], palette: Palette) -> impl IntoElement {
    div()
        .w_full()
        .max_w(relative(0.92))
        .px(u(13.))
        .py(u(10.))
        .rounded(u(12.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .flex_col()
        .gap(u(8.))
        .children(steps.iter().map(|step| drawer_step_row(step, palette)))
}

fn live_step_row(step: &WorkStep, palette: Palette) -> AnyElement {
    let running = step.is_running();
    let failed = step.is_failed();
    let dot_color = if failed {
        palette.danger
    } else if running {
        palette.clay
    } else {
        palette.cobalt
    };
    let duration = step.duration_ms().filter(|&ms| ms > 0).map(format_duration);
    let summary = match &step.kind {
        WorkStepKind::Tool { summary, .. } => summary.clone(),
        WorkStepKind::Note => None,
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(u(8.))
        .child(div().size(u(6.)).flex_none().rounded_full().bg(dot_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(u(6.))
                .child(
                    div()
                        .flex_none()
                        .text_size(u(12.))
                        .font_weight(if running {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if failed {
                            palette.danger
                        } else if running {
                            palette.text
                        } else {
                            palette.secondary
                        })
                        .child(SharedString::from(step.label.clone())),
                )
                .when_some(summary, |row, summary| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(u(11.5))
                            .text_color(palette.secondary.opacity(0.75))
                            .child(SharedString::from(summary)),
                    )
                }),
        )
        .when_some(duration, |row, dur| {
            row.child(
                div()
                    .flex_none()
                    .text_size(u(11.))
                    .text_color(palette.secondary.opacity(0.75))
                    .child(SharedString::from(dur)),
            )
        })
        .into_any_element()
}

fn drawer_step_row(step: &WorkStep, palette: Palette) -> AnyElement {
    match &step.kind {
        WorkStepKind::Note => div()
            .w_full()
            .flex()
            .items_start()
            .gap(u(8.))
            .child(
                div()
                    .mt(u(6.))
                    .size(u(5.))
                    .flex_none()
                    .rounded_full()
                    .bg(palette.secondary.opacity(0.5)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(u(12.5))
                    .line_height(u(18.))
                    .text_color(palette.text_soft)
                    .child(SharedString::from(step.label.clone())),
            )
            .into_any_element(),
        WorkStepKind::Tool {
            summary,
            output,
            failed,
            ..
        } => {
            let dot_color = if *failed {
                palette.danger
            } else {
                palette.cobalt
            };
            let duration = step.duration_ms().filter(|&ms| ms > 0).map(format_duration);
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(u(4.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .child(div().size(u(6.)).flex_none().rounded_full().bg(dot_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_baseline()
                                .gap(u(6.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(u(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if *failed {
                                            palette.danger
                                        } else {
                                            palette.text
                                        })
                                        .child(SharedString::from(step.label.clone())),
                                )
                                .when_some(summary.clone(), |row, summary| {
                                    row.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(u(11.5))
                                            .text_color(palette.secondary)
                                            .child(SharedString::from(summary)),
                                    )
                                }),
                        )
                        .when_some(duration, |row, dur| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_size(u(11.))
                                    .text_color(palette.secondary)
                                    .child(SharedString::from(dur)),
                            )
                        }),
                )
                .when_some(output.clone(), |col, out| {
                    col.child(
                        div()
                            .ml(u(14.))
                            .px(u(9.))
                            .py(u(6.))
                            .rounded(u(8.))
                            .bg(if *failed {
                                palette.danger.opacity(0.08)
                            } else {
                                palette.chat_agent
                            })
                            .border_1()
                            .border_color(if *failed {
                                palette.danger.opacity(0.28)
                            } else {
                                palette.outline
                            })
                            .text_size(u(11.5))
                            .line_height(u(16.5))
                            .text_color(if *failed {
                                palette.danger
                            } else {
                                palette.secondary
                            })
                            .child(SharedString::from(out)),
                    )
                })
                .into_any_element()
        }
    }
}
