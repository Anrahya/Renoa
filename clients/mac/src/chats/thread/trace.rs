//! Visual provenance threads (non-expanding Lucide icon medallions + quiet
//! vertical hairline whispers for interim progress notes), GPU-shimmering live
//! activity pills, and Liquid Glass scheduled-run chips.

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

/// Non-expanding visual provenance strip rendered quietly above an agent's
/// final reply: overlapping Lucide glass icon medallions + concise summary,
/// plus any folded intermediate progress note along a delicate vertical thread
/// hairline so the agent's voice is preserved without cluttering the answer.
pub(super) fn provenance_thread(index: usize, steps: &[WorkStep], palette: Palette) -> AnyElement {
    let medallions = unique_tool_medallions(steps);
    let summary = trace_summary_label(steps);
    let any_failed = steps.iter().any(WorkStep::is_failed);
    let latest_note = steps
        .iter()
        .rev()
        .find(|s| s.is_note())
        .map(|s| s.label.clone());

    div()
        .id(("work-trace", index))
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(6.))
        .when(!medallions.is_empty(), |col| {
            col.child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .child(medallion_stack(&medallions, palette))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(u(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if any_failed {
                                palette.danger
                            } else {
                                palette.secondary
                            })
                            .child(SharedString::from(summary)),
                    ),
            )
        })
        .when_some(latest_note, |col, note| {
            col.child(thought_whisper(note, palette))
        })
        .into_any_element()
}

/// Live Liquid-Glass activity pill with GPU `ShimmerText`, overlapping tool
/// medallions, and a quiet wrapped whisper for any interim progress note.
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

    let pill = glass::panel(
        div()
            .max_w(relative(0.92))
            .px(u(11.))
            .py(u(6.))
            .shadow_xs()
            .flex()
            .items_center()
            .gap(u(8.)),
        999.,
        palette,
    )
    .id("live-trace")
    .test_support()
    .child(
        agent
            .face(palette, 20.)
            .mood(Mood::Working)
            .alive("working-face"),
    )
    .when(!medallions.is_empty(), |row| {
        row.child(medallion_stack(&medallions, palette))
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
        .gap(u(8.))
        .child(pill)
        .when_some(latest_note, |col, note| {
            col.child(thought_whisper(note, palette))
        })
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

fn medallion_stack(medallions: &[(String, bool)], palette: Palette) -> impl IntoElement {
    div().flex_none().flex().items_center().children(
        medallions
            .iter()
            .enumerate()
            .map(|(i, (key, failed))| icons::tool_medallion(key, *failed, i > 0, palette)),
    )
}

/// Delicate left-hairline whisper for an agent's intermediate progress thought.
fn thought_whisper(note: String, palette: Palette) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .pl(u(10.))
        .flex()
        .items_stretch()
        .gap(u(10.))
        .child(
            div()
                .w(u(2.))
                .flex_none()
                .rounded_full()
                .bg(palette.outline_strong),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(u(1.))
                .text_size(u(12.5))
                .line_height(u(18.))
                .text_color(palette.secondary.opacity(0.88))
                .child(SharedString::from(note)),
        )
}
