//! Inline `ask_owner` decision card floating right above the composer when the
//! open agent is waiting on the owner's choice.

use gpui_kit::{
    ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    assets::IconName, div, prelude::FluentBuilder as _,
};

use super::Agent;
use crate::{
    chats::Chats,
    home::feed::Item,
    sheets::pill,
    theme::{Palette, u},
};

/// Floating question/decision card above the composer with clickable choice chips.
pub(super) fn ask_card(
    ask: Item,
    agent: &Agent,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    let ask_id = ask.id;
    let choices = ask.choices.unwrap_or_default();
    let has_choices = !choices.is_empty();

    let chips = choices.into_iter().enumerate().map(|(idx, choice)| {
        let answer = choice.clone();
        pill(
            SharedString::from(format!("chat-ask-choice-{idx}")),
            choice,
            idx == 0,
            palette,
        )
        .test_support()
        .on_click(cx.listener(move |this: &mut Chats, _: &ClickEvent, _, cx| {
            let answer = answer.clone();
            this.home
                .update(cx, |home, cx| home.answer(ask_id, answer, cx));
        }))
    });

    div()
        .id("chat-ask-card")
        .test_support()
        .w_full()
        .mb(u(6.))
        .px(u(15.))
        .py(u(12.))
        .rounded(u(16.))
        .bg(palette.attention_wash)
        .border_1()
        .border_color(palette.attention_border)
        .shadow_xs()
        .flex()
        .flex_col()
        .gap(u(9.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .child(agent.face(palette, 20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(u(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.attention)
                        .child(SharedString::from(format!("{} asks", ask.agent.name))),
                )
                .child(
                    div()
                        .id("chat-ask-dismiss")
                        .test_support()
                        .size(u(24.))
                        .flex_none()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(palette.secondary)
                        .cursor_pointer()
                        .hover(|close| close.bg(palette.chat_agent).text_color(palette.text))
                        .on_click(cx.listener(move |this: &mut Chats, _: &ClickEvent, _, cx| {
                            this.home.update(cx, |home, cx| home.dismiss(ask_id, cx));
                        }))
                        .child(IconName::Close),
                ),
        )
        .child(
            div()
                .text_size(u(13.5))
                .line_height(u(19.5))
                .text_color(palette.text)
                .child(SharedString::from(ask.body)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(7.))
                .when(has_choices, |row| row.children(chips))
                .when(!has_choices, |row| {
                    row.child(
                        div()
                            .text_size(u(11.5))
                            .text_color(palette.secondary)
                            .child("Reply below to answer"),
                    )
                }),
        )
}
