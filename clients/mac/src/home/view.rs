//! How Home looks: the date and the day in a line, then what needs the
//! owner, the notes left while they were away, and what runs next.

use chrono::Local;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, assets::IconName, div,
    prelude::FluentBuilder as _,
};

use super::{Home, HomeEvent, cards, feed::Item, feed::Kind};
use crate::{
    face::Face,
    glass, icons,
    sheets::{Loaded, Page, group, pill, schedule, section},
    stamp,
    theme::Palette,
};

use crate::theme::u;

/// The widest Home's column grows.
const COLUMN: f32 = 720.;

pub(super) fn render(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let now = Local::now();
    let column = div()
        .w_full()
        .max_w(u(COLUMN))
        .px(u(32.))
        .pt(u(40.))
        .pb(u(28.))
        .flex()
        .flex_col()
        .gap(u(22.));
    let has_agents = !home.members.is_empty();
    let has_apps = !home.apps.is_empty();
    let column = match &home.feed {
        Loaded::Ready(held) => {
            let asks = held.asks();
            let notes = held.notes();
            let quiet = asks.is_empty() && notes.is_empty();
            column
                .child(cards::hero(&now, &held.today, palette))
                .when_some(home.refused.clone(), |column, refused| {
                    column.child(
                        div()
                            .text_size(u(12.))
                            .text_color(palette.attention)
                            .child(refused),
                    )
                })
                .when(!asks.is_empty(), |column| {
                    column.child(needs_you(home, &asks, palette, cx))
                })
                .when(has_agents, |column| {
                    column.child(cards::agents(home, palette, cx))
                })
                .when(has_apps, |column| {
                    column.child(cards::connected_apps(home, palette, cx))
                })
                .when(!notes.is_empty(), |column| {
                    column.child(away(home, &notes, palette, cx))
                })
                .when(quiet && !has_agents && !has_apps, |column| {
                    column.child(
                        div()
                            .text_color(palette.secondary)
                            .child("Nothing new. Your agents leave notes and questions here."),
                    )
                })
                .when(quiet && (has_agents || has_apps), |column| {
                    column.child(
                        div()
                            .text_size(u(12.))
                            .text_color(palette.secondary)
                            .child("All caught up — no pending notes or questions."),
                    )
                })
        }
        Loaded::Waiting => column
            .child(cards::hero(&now, "", palette))
            .when(has_agents, |column| {
                column.child(cards::agents(home, palette, cx))
            })
            .when(has_apps, |column| {
                column.child(cards::connected_apps(home, palette, cx))
            })
            .child(
                div()
                    .text_size(u(12.5))
                    .text_color(palette.secondary)
                    .child("Reading your day…"),
            ),
        Loaded::Unread => column
            .child(cards::hero(&now, "", palette))
            .when(has_agents, |column| {
                column.child(cards::agents(home, palette, cx))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .text_color(palette.secondary)
                    .child("Renoa couldn't be reached just now.")
                    .child(
                        pill("again", "Try again", false, palette)
                            .on_click(cx.listener(|home, _, _, cx| home.read(cx))),
                    ),
            ),
    };
    let column = column.when(!home.coming.is_empty(), |column| {
        column.child(coming(home, palette, cx))
    });
    div()
        .id("home")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .justify_center()
        .child(column)
}

/// A small face for an item's agent: its own, or a plain one for an agent
/// this Mac does not list.
fn face(home: &Home, item: &Item, palette: Palette, size: f32) -> Face {
    let member = home.member(item.agent.id);
    Face::new(
        member.and_then(|member| member.look),
        member.is_some_and(|member| member.primary),
        palette,
        u(size),
    )
}

fn needs_you(
    home: &Home,
    asks: &[&Item],
    palette: Palette,
    cx: &mut Context<Home>,
) -> impl IntoElement {
    let now = Local::now();
    let cards = asks.iter().map(|ask| {
        let id = ask.id;
        let chat = home.member(ask.agent.id).map(|member| member.task_id);
        let choices = ask.choices.clone().unwrap_or_default();
        let answers = choices.into_iter().enumerate().map(|(index, choice)| {
            let said = choice.clone();
            pill(
                SharedString::from(format!("answer-{id}-{index}")),
                choice,
                index == 0,
                palette,
            )
            .on_click(cx.listener(move |home, _, _, cx| home.answer(id, said.clone(), cx)))
            .into_any_element()
        });
        let open = chat.map(|chat| {
            pill(
                SharedString::from(format!("open-{id}")),
                if ask.choices.is_some() {
                    "Open chat"
                } else {
                    "Answer in the chat"
                },
                ask.choices.is_none(),
                palette,
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(chat))))
            .into_any_element()
        });
        div()
            .relative()
            .overflow_hidden()
            .p(u(15.))
            .rounded(u(18.))
            .bg(glass::tinted_fill(palette.attention, palette))
            .border_1()
            .border_color(palette.attention_border)
            .shadow_md()
            .flex()
            .flex_col()
            .gap(u(10.))
            .child(glass::top_specular(18., palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .child(face(home, ask, palette, 22.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} asks", ask.agent.name)),
                    )
                    .child(
                        div()
                            .text_size(u(11.))
                            .text_color(palette.secondary)
                            .child(stamp::short(ask.at_ms, &now)),
                    ),
            )
            .child(
                div()
                    .text_size(u(13.5))
                    .line_height(u(20.))
                    .text_color(palette.text_soft)
                    .child(ask.body.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.))
                    // Answering needs the agent's chat on this Mac.
                    .when(chat.is_some(), |row| row.children(answers))
                    .children(open)
                    .when(chat.is_none(), |row| {
                        row.child(div().text_size(u(12.)).text_color(palette.secondary).child(
                            format!(
                                "{} isn't online, so its chat can't open here yet.",
                                ask.agent.name
                            ),
                        ))
                    }),
            )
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
                .gap(u(6.))
                .text_size(u(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.attention)
                .child(icons::svg(IconName::Sparkles, 12., palette.attention))
                .child("NEEDS YOU"),
        )
        .child(
            div()
                .grid()
                .grid_cols(if asks.len() == 1 { 1 } else { 2 })
                .gap(u(12.))
                .children(cards),
        )
}

fn away(
    home: &Home,
    notes: &[&Item],
    palette: Palette,
    cx: &mut Context<Home>,
) -> impl IntoElement {
    let now = Local::now();
    let rows = notes.iter().map(|note| {
        let id = note.id;
        let problem = note.kind == Kind::Problem;
        div()
            .flex()
            .items_start()
            .gap(u(12.))
            .px(u(14.))
            .py(u(11.))
            .hover(|row| row.bg(palette.hover))
            .child(face(home, note, palette, 24.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(u(8.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(note.agent.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(u(11.))
                                    .text_color(palette.secondary)
                                    .child(stamp::short(note.at_ms, &now)),
                            ),
                    )
                    .child(
                        div()
                            .line_height(u(19.))
                            .when(problem, |words| words.text_color(palette.danger))
                            .child(note.words().to_owned()),
                    ),
            )
            .when(note.can_retry(), |row| {
                row.child(
                    pill(
                        SharedString::from(format!("again-{id}")),
                        "Run again",
                        false,
                        palette,
                    )
                    .on_click(cx.listener(move |home, _, _, cx| home.run_again(id, cx))),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("dismiss-{id}")))
                    .size(u(26.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.secondary)
                    .cursor_pointer()
                    .hover(|close| close.bg(palette.chat_agent).text_color(palette.text))
                    .on_click(cx.listener(move |home, _, _, cx| home.dismiss(id, cx)))
                    .child(IconName::Close),
            )
            .into_any_element()
    });
    let rows: Vec<AnyElement> = rows.collect();
    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(section("While you were away", palette))
        .child(group(rows, palette))
}

fn coming(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let now = Local::now();
    let rows = home.coming.iter().map(|routine| {
        let member = home.member(routine.agent_id);
        let words = schedule::words(&routine.schedule, &Local, home.here_zone.as_deref());
        let next = routine.next(&now);
        div()
            .flex()
            .items_center()
            .gap(u(12.))
            .px(u(12.))
            .py(u(9.))
            .child(Face::new(
                member.and_then(|member| member.look),
                member.is_some_and(|member| member.primary),
                palette,
                u(20.),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(1.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(routine.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(u(12.))
                            .text_color(palette.secondary)
                            .truncate()
                            .child(format!("{words} · {next}")),
                    ),
            )
            .into_any_element()
    });
    let rows: Vec<AnyElement> = rows.collect();
    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .flex()
                .items_center()
                .child(div().flex_1().child(section("Coming up", palette)))
                .child(
                    pill("all-routines", "All routines", false, palette).on_click(
                        cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Routines))),
                    ),
                ),
        )
        .child(group(rows, palette))
}
