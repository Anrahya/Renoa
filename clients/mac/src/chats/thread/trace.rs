//! Quiet visual provenance lines (real service brand icons + muted summary
//! once a reply lands), borderless GPU-shimmering live progress with real-time
//! intermediate notes, and Liquid Glass scheduled-run chips.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, assets::IconName,
    component::shimmer::ShimmerText, div, ease_out_quint, prelude::FluentBuilder as _, relative,
};

use super::Agent;
use crate::{
    chat::{WorkStep, trace_summary_label, unique_tool_medallions},
    chats::Chats,
    face::Mood,
    glass, icons,
    theme::{Palette, u},
};

const SETTLE: Duration = Duration::from_millis(360);

/// Whisper-quiet single-line provenance caption above a settled agent reply:
/// crisp real service icons + concise summary. Intermediate progress notes
/// disappear once the final answer lands so they never compete with the reply.
pub(super) fn provenance_thread(index: usize, steps: &[WorkStep], palette: Palette) -> AnyElement {
    let medallions = unique_tool_medallions(steps);
    let summary = trace_summary_label(steps);
    let any_failed = steps.iter().any(WorkStep::is_failed);

    div()
        .id(("work-trace", index))
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(u(6.))
        .child(icon_row(&medallions, 14., palette))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(u(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if any_failed {
                    palette.danger
                } else {
                    palette.secondary.opacity(0.84)
                })
                .child(SharedString::from(summary)),
        )
        .into_any_element()
}

/// Clean, borderless live progress row while the agent is working: shows any
/// in-flight progress note cleanly in muted prose above a smooth GPU-shimmering
/// status line with real service brand icons (no heavy boxed capsule).
pub(super) fn live_progress(
    agent: &Agent,
    active_label: String,
    steps: &[WorkStep],
    palette: Palette,
) -> impl IntoElement {
    let medallions = unique_tool_medallions(steps);
    let latest_note = steps
        .iter()
        .rev()
        .find(|s| s.is_note())
        .map(|s| s.label.clone());

    let status_row = div()
        .id("live-trace")
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .py(u(2.))
        .flex()
        .items_center()
        .gap(u(7.))
        .when(medallions.is_empty(), |row| {
            row.child(
                agent
                    .face(palette, 18.)
                    .mood(Mood::Working)
                    .alive("working-face"),
            )
        })
        .when(!medallions.is_empty(), |row| {
            row.child(icon_row(&medallions, 15., palette))
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_size(u(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.secondary)
                .child(
                    ShimmerText::new(SharedString::from(active_label))
                        .id("live-shimmer")
                        .duration(Duration::from_millis(1800))
                        .highlight_color(palette.text),
                ),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(5.))
        .when_some(latest_note, |col, note| {
            col.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(u(13.))
                    .line_height(u(19.))
                    .text_color(palette.secondary)
                    .child(SharedString::from(note)),
            )
        })
        .child(status_row)
}

/// Compact Liquid-Glass chip for Host-scheduled routines and internal follow-ups (#307).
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

    let chip = glass::panel(
        div()
            .max_w_full()
            .px(u(10.))
            .py(u(4.5))
            .flex()
            .items_center()
            .gap(u(6.))
            .text_size(u(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.secondary),
        999.,
        palette,
    )
    .id(("system-run", index))
    .test_support()
    .child(icons::svg(IconName::Clock, 12., palette.ochre))
    .child(
        div()
            .min_w_0()
            .truncate()
            .child(SharedString::from(title.to_owned())),
    )
    .when(has_body, |chip| {
        chip.cursor_pointer()
            .hover(|style| style.border_color(glass::rim_strong(palette)))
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
                glass::panel(
                    div()
                        .max_w(relative(0.86))
                        .w_full()
                        .px(u(13.))
                        .py(u(9.))
                        .text_size(u(12.5))
                        .line_height(u(18.5))
                        .text_color(palette.secondary),
                    12.,
                    palette,
                )
                .id(("system-run-body", index))
                .test_support()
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

fn icon_row(medallions: &[(String, bool)], size: f32, palette: Palette) -> impl IntoElement {
    div().flex_none().flex().items_center().gap(u(5.)).children(
        medallions
            .iter()
            .map(|(key, failed)| icons::step_icon(key, *failed, size, palette)),
    )
}
