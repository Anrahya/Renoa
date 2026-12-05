//! Command-Center Home cards: time-of-day hero header, live agent status
//! cards, and connected MCP/app badges.

use chrono::{DateTime, Local, Timelike as _};
use gpui_kit::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _, rgb,
};

use super::{Home, HomeEvent};
use crate::{
    face::{self, Face},
    glass, icons,
    sheets::{Page, pill},
    theme::{Palette, u},
};

/// Time-of-day greeting, date overline, and Renoa's one-line summary.
pub(super) fn hero(now: &DateTime<Local>, today: &str, palette: Palette) -> impl IntoElement {
    let greeting = match now.hour() {
        5..=11 => "Good morning",
        12..=16 => "Good afternoon",
        _ => "Good evening",
    };
    let date = now.format("%A, %-d %B").to_string();
    let subtitle = if today.is_empty() {
        "Your personal agents are ready whenever you are.".to_owned()
    } else {
        today.to_owned()
    };
    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .text_size(u(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.secondary)
                .child(date),
        )
        .child(
            div()
                .text_size(u(24.))
                .line_height(u(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .child(greeting),
        )
        .child(
            div()
                .text_size(u(14.))
                .line_height(u(21.))
                .text_color(palette.text_soft)
                .child(subtitle),
        )
}

/// Live Liquid Glass agent status cards grid — clicking opens the agent's chat.
pub(super) fn agents(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let online: Hsla = if glass::is_dark(palette) {
        rgb(0x34c789).into()
    } else {
        rgb(0x1f8a65).into()
    };
    let cols = if home.members.len() <= 1 { 1 } else { 2 };
    let cards = home.members.iter().enumerate().map(|(index, member)| {
        let chat = member.task_id;
        let ask = home.ask_for_agent(member.host_id);
        let waiting = ask.is_some();
        let caption = ask
            .map(|item| item.body)
            .unwrap_or_else(|| "Open conversation".to_owned());
        let badge_color = if waiting {
            palette.attention
        } else if home.linked {
            online
        } else {
            palette.secondary
        };
        let badge_label = if waiting {
            "Waiting on you"
        } else if home.linked {
            "Ready"
        } else {
            "Offline"
        };
        let base = if waiting {
            div()
                .relative()
                .overflow_hidden()
                .rounded(u(16.))
                .bg(glass::tinted_fill(palette.attention, palette))
                .border_1()
                .border_color(palette.attention_border)
                .child(glass::top_specular(16., palette))
        } else {
            glass::panel(div(), 16., palette)
        };
        base.id(("home-agent", index))
            .p(u(14.))
            .shadow_xs()
            .cursor_pointer()
            .hover(|card| card.border_color(glass::rim_strong(palette)).shadow_sm())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(chat))))
            .flex()
            .items_center()
            .gap(u(12.))
            .child(div().relative().flex_none().child(Face::new(
                member.look,
                member.primary,
                palette,
                u(36.),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(u(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(5.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child(member.name.clone()),
                                    )
                                    .when(member.primary, |title| {
                                        title.child(face::star(10.5, palette.attention))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px(u(7.))
                                    .py(u(2.))
                                    .rounded_full()
                                    .bg(badge_color.opacity(0.14))
                                    .border_1()
                                    .border_color(badge_color.opacity(0.32))
                                    .flex()
                                    .items_center()
                                    .gap(u(4.))
                                    .text_size(u(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(badge_color)
                                    .child(div().size(u(5.5)).rounded_full().bg(badge_color))
                                    .child(badge_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(u(12.))
                            .text_color(if waiting {
                                palette.text_soft
                            } else {
                                palette.secondary
                            })
                            .truncate()
                            .child(caption),
                    ),
            )
            .test_support()
            .into_any_element()
    });
    div()
        .flex()
        .flex_col()
        .gap(u(8.))
        .child(
            div()
                .text_size(u(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.secondary)
                .child("YOUR AGENTS"),
        )
        .child(div().grid().grid_cols(cols).gap(u(12.)).children(cards))
}

/// Connected MCP/app chips strip — each renders its Lucide service badge and
/// opens the Apps sheet when clicked.
pub(super) fn connected_apps(
    home: &Home,
    palette: Palette,
    cx: &mut Context<Home>,
) -> impl IntoElement {
    let online: Hsla = if glass::is_dark(palette) {
        rgb(0x34c789).into()
    } else {
        rgb(0x1f8a65).into()
    };
    let chips = home
        .connected_apps()
        .iter()
        .enumerate()
        .map(|(index, app)| {
            let label = app.label();
            glass::panel(div(), 12., palette)
                .id(("home-app", index))
                .px(u(10.))
                .py(u(7.))
                .shadow_2xs()
                .cursor_pointer()
                .hover(|chip| chip.border_color(glass::rim_strong(palette)).shadow_xs())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Apps))))
                .flex()
                .items_center()
                .gap(u(8.))
                .child(icons::service_badge(&label, 24., palette))
                .child(
                    div()
                        .text_size(u(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .child(SharedString::from(label)),
                )
                .child(div().size(u(5.5)).rounded_full().bg(online))
                .into_any_element()
        });
    div()
        .flex()
        .flex_col()
        .gap(u(8.))
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(u(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.secondary)
                        .child("CONNECTED APPS"),
                )
                .child(
                    pill("manage-apps", "Manage", false, palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Apps)))),
                ),
        )
        .child(
            div()
                .id("home-apps")
                .flex()
                .flex_wrap()
                .gap(u(8.))
                .children(chips)
                .test_support(),
        )
}
