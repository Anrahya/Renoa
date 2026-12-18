//! Floating Liquid Glass chat header: centered agent pill, subtle right-edge
//! companion panel toggle, and offline indicator.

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
    let status_label = match mood {
        Mood::Talking => Some("Speaking"),
        Mood::Working => Some("Working"),
        _ => None,
    };
    let panel_icon = if stage_open {
        IconName::PanelRight
    } else {
        IconName::PanelRightOpen
    };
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
            linear_color_stop(palette.background, 0.56),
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
                            .pl(u(6.))
                            .pr(u(14.))
                            .py(u(5.))
                            .shadow_sm()
                            .flex()
                            .items_center()
                            .gap(u(9.)),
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
                    .child(agent.face(palette, 28.).mood(mood).alive("header-face"))
                    .child(
                        div()
                            .text_size(u(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child(agent.name.clone()),
                    )
                    .when_some(status_label, |pill, label| {
                        pill.child(
                            div()
                                .px(u(7.))
                                .py(u(2.))
                                .rounded_full()
                                .bg(palette.clay.opacity(0.14))
                                .border_1()
                                .border_color(palette.clay.opacity(0.28))
                                .flex()
                                .items_center()
                                .gap(u(5.))
                                .child(div().size(u(5.5)).rounded_full().bg(palette.clay))
                                .child(
                                    div()
                                        .text_size(u(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.clay)
                                        .child(label),
                                ),
                        )
                    }),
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
        .child(
            div()
                .id("companion-toggle")
                .absolute()
                .top(u(14.))
                .right(u(16.))
                .size(u(32.))
                .rounded(u(9.))
                .border_1()
                .border_color(if stage_open {
                    palette.outline_strong
                } else {
                    palette.outline
                })
                .bg(if stage_open {
                    palette.surface_raised
                } else {
                    palette.card
                })
                .shadow_2xs()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|btn| btn.border_color(palette.outline_strong))
                .on_click(toggle_stage)
                .test_support()
                .child(icons::svg(
                    panel_icon,
                    15.,
                    if stage_open {
                        palette.text
                    } else {
                        palette.secondary
                    },
                )),
        )
}
