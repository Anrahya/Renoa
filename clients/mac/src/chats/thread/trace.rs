//! Quiet, human-readable work-trace pills (tool steps only — no raw args or
//! model thinking dumps), live in-flight step rails, and scheduled run chips.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, ease_out_quint,
    prelude::FluentBuilder as _, relative,
};

use crate::{
    chat::{WorkStep, format_duration, trace_summary_label},
    chats::Chats,
    theme::{Palette, u},
};

const SETTLE: Duration = Duration::from_millis(360);

/// Collapsible work-trace pill + expandable step list rendered directly above
/// an agent's final reply.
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
        .max_w_full()
        .overflow_hidden()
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
        .child(div().size(u(6.)).flex_none().rounded_full().bg(dot_color))
        .child(div().min_w_0().truncate().child(SharedString::from(label)))
        .child(
            div()
                .flex_none()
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
        .when(expanded, |column| {
            column.child(step_list_card(steps, false, palette))
        })
        .into_any_element()
}

/// Live compact step rail shown inside the working row while tools run.
pub(super) fn live_trace(steps: &[WorkStep], palette: Palette) -> impl IntoElement {
    div()
        .id("live-trace")
        .test_support()
        .w_full()
        .child(step_list_card(steps, true, palette))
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
        .max_w_full()
        .overflow_hidden()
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
        .child(
            div()
                .size(u(6.))
                .flex_none()
                .rounded_full()
                .bg(palette.ochre),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(title.to_owned())),
        )
        .when(has_body, |chip| {
            chip.cursor_pointer()
                .hover(|style| style.border_color(palette.outline_strong))
                .child(
                    div()
                        .flex_none()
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
                    .overflow_hidden()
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

fn step_list_card(steps: &[WorkStep], live: bool, palette: Palette) -> impl IntoElement {
    div()
        .w_full()
        .max_w(relative(0.78))
        .overflow_hidden()
        .px(u(12.))
        .py(u(8.))
        .rounded(u(12.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .flex_col()
        .gap(u(6.))
        .children(
            steps
                .iter()
                .filter(|step| step.is_tool())
                .map(|step| step_row(step, live, palette)),
        )
}

fn step_row(step: &WorkStep, live: bool, palette: Palette) -> AnyElement {
    let running = live && step.is_running();
    let failed = step.is_failed();
    let dot_color = if failed {
        palette.danger
    } else if running {
        palette.clay
    } else {
        palette.cobalt
    };
    let right_tag = if failed {
        Some("Failed".to_owned())
    } else {
        step.duration_ms().filter(|&ms| ms > 0).map(format_duration)
    };

    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(u(8.))
        .child(div().size(u(6.)).flex_none().rounded_full().bg(dot_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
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
        .when_some(right_tag, |row, tag| {
            row.child(
                div()
                    .flex_none()
                    .text_size(u(11.))
                    .text_color(if failed {
                        palette.danger
                    } else {
                        palette.secondary.opacity(0.75)
                    })
                    .child(SharedString::from(tag)),
            )
        })
        .into_any_element()
}
