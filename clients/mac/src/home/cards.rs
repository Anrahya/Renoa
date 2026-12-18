//! Warm Editorial Home components: top date + compact brand-icon apps dock,
//! editorial morning brief hero, and inline agent quick-jump strip.

use chrono::{DateTime, Local, Timelike as _};
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _,
};

use super::{Home, HomeEvent};
use crate::{
    face::{self, Face},
    icons,
    sheets::Page,
    theme::{Palette, u},
};

/// Top quiet utility line: formatted date on the left, compact overlapping
/// brand-icon apps dock on the right (no noisy green dots or boxed chips).
pub(super) fn top_meta(
    now: &DateTime<Local>,
    home: &Home,
    palette: Palette,
    cx: &mut Context<Home>,
) -> impl IntoElement {
    let date = now.format("%A, %-d %B").to_string();
    let apps = home.connected_apps();
    let count = apps.len();
    let shown: Vec<_> = apps
        .iter()
        .enumerate()
        .take(5)
        .map(|(index, app)| {
            let label = app.label();
            div()
                .id(("home-app", index))
                .cursor_pointer()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Apps))))
                .child(icons::service_badge(&label, 20., palette))
        })
        .collect();
    let apps_label = if count == 1 {
        "1 app".to_owned()
    } else {
        format!("{count} apps")
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(u(12.))
        .child(
            div()
                .text_size(u(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.secondary)
                .child(date),
        )
        .when(count > 0, |row| {
            row.child(
                div()
                    .id("home-apps")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .child(div().flex().items_center().gap(u(4.)).children(shown))
                    .child(
                        div()
                            .id("manage-apps")
                            .test_support()
                            .px(u(8.))
                            .py(u(3.))
                            .rounded_full()
                            .text_size(u(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.secondary)
                            .cursor_pointer()
                            .hover(|btn| btn.bg(palette.hover).text_color(palette.text))
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Apps))),
                            )
                            .child(apps_label),
                    ),
            )
        })
}

/// Editorial time-of-day greeting and Renoa's daily brief summary.
pub(super) fn hero(now: &DateTime<Local>, today: &str, palette: Palette) -> impl IntoElement {
    let greeting = match now.hour() {
        5..=11 => "Good morning",
        12..=16 => "Good afternoon",
        _ => "Good evening",
    };
    let subtitle = if today.is_empty() {
        "Your studio is quiet and ready whenever you are.".to_owned()
    } else {
        today.to_owned()
    };
    div()
        .flex()
        .flex_col()
        .gap(u(7.))
        .child(
            div()
                .text_size(u(28.))
                .line_height(u(34.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .child(greeting),
        )
        .child(
            div()
                .max_w(u(540.))
                .text_size(u(14.5))
                .line_height(u(22.5))
                .text_color(palette.text_soft)
                .child(subtitle),
        )
}

/// Featherlight inline agent quick-jump chips (no redundant dashboard boxes).
pub(super) fn agents(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let chips = home.members.iter().enumerate().map(|(index, member)| {
        let chat = member.task_id;
        let waiting = home.ask_for_agent(member.host_id).is_some();
        div()
            .id(("home-agent", index))
            .test_support()
            .pl(u(5.))
            .pr(u(11.))
            .py(u(4.5))
            .rounded_full()
            .bg(palette.card)
            .border_1()
            .border_color(if waiting {
                palette.clay.opacity(0.42)
            } else {
                palette.outline
            })
            .shadow_2xs()
            .cursor_pointer()
            .hover(|chip| chip.border_color(palette.outline_strong))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(chat))))
            .flex()
            .items_center()
            .gap(u(7.))
            .child(Face::new(member.look, member.primary, palette, u(22.)))
            .child(
                div()
                    .text_size(u(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text)
                    .child(member.name.clone()),
            )
            .when(member.primary, |chip| {
                chip.child(face::star(9.5, palette.attention))
            })
            .when(waiting, |chip| {
                chip.child(div().size(u(6.)).rounded_full().bg(palette.clay))
            })
            .into_any_element()
    });

    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(8.))
        .children(chips)
}
