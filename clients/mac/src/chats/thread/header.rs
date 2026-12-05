//! Floating Liquid Glass chat header: agent face + name + presence glow,
//! Stage toggle, and reconnecting pill.

use gpui_kit::{
    App, ClickEvent, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, assets::IconName, div,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _,
};

use super::{Agent, HEADER};
use crate::{
    face::Mood,
    glass, icons,
    theme::{Palette, u},
};

/// Floating Liquid Glass header over a soft top fade so messages glide cleanly underneath.
pub(super) fn header(
    agent: &Agent,
    mood: Mood,
    linked: bool,
    stage_open: bool,
    about: Option<impl Fn(&ClickEvent, &mut gpui_kit::Window, &mut App) + 'static>,
    toggle_stage: impl Fn(&ClickEvent, &mut gpui_kit::Window, &mut App) + 'static,
    palette: Palette,
) -> impl IntoElement {
    let mut clear = palette.background;
    clear.a = 0.;
    let active = matches!(mood, Mood::Working | Mood::Talking);
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(u(HEADER))
        .pt(u(14.))
        .flex()
        .items_start()
        .justify_center()
        .bg(linear_gradient(
            180.,
            linear_color_stop(palette.background, 0.48),
            linear_color_stop(clear, 1.),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .child(
                    glass::panel(
                        div()
                            .pl(u(5.))
                            .pr(u(13.))
                            .py(u(4.))
                            .shadow_sm()
                            .flex()
                            .items_center()
                            .gap(u(8.)),
                        999.,
                        palette,
                    )
                    .id("about")
                    .when_some(about, |pill, about| {
                        pill.cursor_pointer()
                            .hover(|pill| pill.border_color(glass::rim_strong(palette)))
                            .on_click(about)
                    })
                    .test_support()
                    .child(agent.face(palette, 26.).mood(mood).alive("header-face"))
                    .child(
                        div()
                            .text_size(u(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child(agent.name.clone()),
                    )
                    .when(active, |pill| {
                        pill.child(div().size(u(6.)).rounded_full().bg(palette.clay))
                    }),
                )
                .child(
                    glass::panel(
                        div()
                            .px(u(11.))
                            .py(u(6.5))
                            .shadow_sm()
                            .flex()
                            .items_center()
                            .gap(u(5.))
                            .text_size(u(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if stage_open {
                                palette.text
                            } else {
                                palette.secondary
                            }),
                        999.,
                        palette,
                    )
                    .id("companion-toggle")
                    .test_support()
                    .when(stage_open, |pill| {
                        pill.border_color(glass::rim_strong(palette))
                    })
                    .cursor_pointer()
                    .hover(|pill| {
                        pill.border_color(glass::rim_strong(palette))
                            .text_color(palette.text)
                    })
                    .on_click(toggle_stage)
                    .child(icons::svg(
                        IconName::Sparkles,
                        12.,
                        if stage_open {
                            palette.attention
                        } else {
                            palette.secondary
                        },
                    ))
                    .child("Stage"),
                )
                .when(!linked, |row| {
                    row.child(
                        div()
                            .px(u(10.))
                            .py(u(5.5))
                            .rounded_full()
                            .bg(glass::tinted_fill(palette.attention, palette))
                            .border_1()
                            .border_color(palette.attention.opacity(0.4))
                            .text_color(palette.attention)
                            .text_size(u(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Reconnecting…"),
                    )
                }),
        )
}
