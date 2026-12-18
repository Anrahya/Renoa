//! Warm Editorial Home layout: morning brief, inline agent quick-jump strip,
//! calm priority decisions, borderless editorial notes & schedule timeline,
//! paired seamlessly with Renoa's Full-Body Living Stage when installed.

use chrono::Local;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, assets::IconName, div,
    prelude::FluentBuilder as _,
};

use super::{Home, HomeEvent, cards, feed::Item, feed::Kind};
use crate::{
    face::{Face, stage},
    sheets::{Loaded, Page, pill, schedule},
    stamp,
    theme::{Palette, u},
};

/// Max width of Home's editorial content column.
const SINGLE_COLUMN: f32 = 720.;

/// Extra right-hand open space when Renoa's floating presence shares the studio.
const STAGE_LAYOUT: f32 = 960.;

pub(super) fn render(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let now = Local::now();
    let has_agents = !home.members.is_empty();
    let has_stage = stage::stage_pack().is_some();

    let brief_col = div()
        .flex_1()
        .min_w_0()
        .max_w(u(SINGLE_COLUMN))
        .flex()
        .flex_col()
        .gap(u(22.))
        .child(cards::top_meta(&now, home, palette, cx));

    let brief_col = match &home.feed {
        Loaded::Ready(held) => {
            let asks = held.asks();
            let notes = held.notes();
            let quiet = asks.is_empty() && notes.is_empty();
            brief_col
                .child(cards::hero(&now, &held.today, palette))
                .when(has_agents, |col| {
                    col.child(cards::agents(home, palette, cx))
                })
                .when_some(home.refused.clone(), |col, refused| {
                    col.child(
                        div()
                            .text_size(u(12.))
                            .text_color(palette.attention)
                            .child(refused),
                    )
                })
                .when(!asks.is_empty(), |col| {
                    col.child(needs_you(home, &asks, palette, cx))
                })
                .when(!notes.is_empty(), |col| {
                    col.child(away(home, &notes, palette, cx))
                })
                .when(quiet && !has_agents, |col| {
                    col.child(
                        div()
                            .text_size(u(13.))
                            .text_color(palette.secondary)
                            .child("Nothing new. Your agents leave notes and questions here."),
                    )
                })
                .when(quiet && has_agents && home.coming.is_empty(), |col| {
                    col.child(
                        div()
                            .text_size(u(12.5))
                            .text_color(palette.secondary)
                            .child("All caught up — no pending notes or questions."),
                    )
                })
        }
        Loaded::Waiting => brief_col
            .child(cards::hero(&now, "", palette))
            .when(has_agents, |col| {
                col.child(cards::agents(home, palette, cx))
            })
            .child(
                div()
                    .text_size(u(12.5))
                    .text_color(palette.secondary)
                    .child("Reading your day…"),
            ),
        Loaded::Unread => brief_col
            .child(cards::hero(&now, "", palette))
            .when(has_agents, |col| {
                col.child(cards::agents(home, palette, cx))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .text_size(u(13.))
                    .text_color(palette.secondary)
                    .child("Renoa couldn't be reached just now.")
                    .child(
                        pill("again", "Try again", false, palette)
                            .on_click(cx.listener(|home, _, _, cx| home.read(cx))),
                    ),
            ),
    };

    let brief_col = brief_col.when(!home.coming.is_empty(), |col| {
        col.child(coming(home, palette, cx))
    });

    let max_width = if has_stage {
        STAGE_LAYOUT
    } else {
        SINGLE_COLUMN
    };
    let shell = div()
        .w_full()
        .max_w(u(max_width))
        .px(u(34.))
        .pt(u(32.))
        .pb(u(28.))
        .when(has_stage, |el| el.pr(u(240.)))
        .flex()
        .items_start()
        .child(brief_col);

    div()
        .id("home")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .justify_center()
        .child(shell)
}

fn face(home: &Home, item: &Item, palette: Palette, size: f32) -> Face {
    let member = home.member(item.agent.id);
    Face::new(
        member.and_then(|member| member.look),
        member.is_some_and(|member| member.primary),
        palette,
        u(size),
    )
}

/// Calm, clean priority decision cards — warm hairline accent instead of a loud
/// glowing banner.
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
                    "Answer in chat"
                },
                ask.choices.is_none(),
                palette,
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HomeEvent::Open(chat))))
            .into_any_element()
        });
        div()
            .w_full()
            .px(u(15.))
            .py(u(13.))
            .rounded(u(14.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.clay.opacity(0.32))
            .shadow_xs()
            .flex()
            .flex_col()
            .gap(u(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .child(face(home, ask, palette, 22.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(u(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child(format!("{} asks", ask.agent.name)),
                    )
                    .child(
                        div()
                            .text_size(u(11.5))
                            .text_color(palette.secondary)
                            .child(stamp::short(ask.at_ms, &now)),
                    ),
            )
            .child(
                div()
                    .text_size(u(13.5))
                    .line_height(u(20.5))
                    .text_color(palette.text_soft)
                    .child(ask.body.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.))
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
    div().flex().flex_col().gap(u(10.)).children(cards)
}

/// Borderless hairline-separated editorial activity notes.
fn away(
    home: &Home,
    notes: &[&Item],
    palette: Palette,
    cx: &mut Context<Home>,
) -> impl IntoElement {
    let now = Local::now();
    let rows: Vec<AnyElement> = notes
        .iter()
        .map(|note| {
            let id = note.id;
            let problem = note.kind == Kind::Problem;
            div()
                .flex()
                .items_start()
                .gap(u(11.))
                .px(u(6.))
                .py(u(10.))
                .rounded(u(10.))
                .hover(|row| row.bg(palette.hover))
                .child(face(home, note, palette, 22.))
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
                                        .text_size(u(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text)
                                        .child(note.agent.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(u(11.5))
                                        .text_color(palette.secondary)
                                        .child(stamp::short(note.at_ms, &now)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(u(13.5))
                                .line_height(u(20.))
                                .text_color(if problem {
                                    palette.danger
                                } else {
                                    palette.text_soft
                                })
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
                        .size(u(24.))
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
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .text_size(u(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.secondary)
                .child("Recent notes"),
        )
        .child(hairline_list(rows, palette))
}

/// Quiet minimal schedule list with tabular right-aligned timing and subtle
/// `All →` link.
fn coming(home: &Home, palette: Palette, cx: &mut Context<Home>) -> impl IntoElement {
    let now = Local::now();
    let rows: Vec<AnyElement> = home
        .coming
        .iter()
        .map(|routine| {
            let member = home.member(routine.agent_id);
            let words = schedule::words(&routine.schedule, &Local, home.here_zone.as_deref());
            let next = routine.next(&now);
            div()
                .flex()
                .items_center()
                .gap(u(10.))
                .px(u(4.))
                .py(u(9.))
                .child(Face::new(
                    member.and_then(|member| member.look),
                    member.is_some_and(|member| member.primary),
                    palette,
                    u(19.),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(u(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .child(routine.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(u(12.))
                        .text_color(palette.secondary)
                        .child(format!("{words} · {next}")),
                )
                .into_any_element()
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(u(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.secondary)
                        .child("Up next"),
                )
                .child(
                    div()
                        .id("all-routines")
                        .px(u(8.))
                        .py(u(2.5))
                        .rounded_full()
                        .text_size(u(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.secondary)
                        .cursor_pointer()
                        .hover(|btn| btn.bg(palette.hover).text_color(palette.text))
                        .on_click(
                            cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Sheet(Page::Routines))),
                        )
                        .child("All routines"),
                ),
        )
        .child(hairline_list(rows, palette))
}

/// Editorial list separated by thin warm hairlines instead of a heavy boxed card.
fn hairline_list(rows: Vec<AnyElement>, palette: Palette) -> impl IntoElement {
    let mut list = div()
        .w_full()
        .border_t_1()
        .border_color(palette.divider)
        .flex()
        .flex_col();
    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            list = list.child(div().w_full().h(u(1.)).bg(palette.divider.opacity(0.65)));
        }
        list = list.child(row);
    }
    list
}
