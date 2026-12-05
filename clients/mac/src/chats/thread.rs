//! The open conversation: its agent's name over a fade, the lines with the
//! time between those far apart, the agent at work, and the composer.

mod ask;
mod exchange;
pub(super) mod links;
mod prose;
mod trace;
mod visuals;
#[cfg(test)]
pub(super) use visuals::{action_element_id, card_element_id};

use chrono::Local;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled as _, TestSupportExt as _, Window, component::message_scroller::MessageScroller, div,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _,
};
use renoa_rcp_wire::TaskId;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{Chats, Row};
use crate::{
    chat::{Speaker, Transcript, app_chat_task_id},
    face::{Face, Look, Mood},
    link::{Command, host_agent},
    stamp,
    theme::{Palette, u},
};

/// The widest the conversation runs.
const COLUMN: f32 = 680.;

/// Shown over the composer while the agent works and something is typed.
const STEER_HINT: &str = "Enter tells it now · Ctrl+Enter sends it once it's done";

/// The height of the name over the conversation, which the lines scroll under.
const HEADER: f32 = 76.;

/// Who is talking in the open chat, as each row draws them.
#[derive(Clone)]
pub(super) struct Agent {
    pub(super) name: SharedString,
    look: Option<Look>,
    primary: bool,
    /// Whether its eyes are shut just now.
    blinking: bool,
}

impl Agent {
    pub(super) fn face(&self, palette: Palette, size: f32) -> Face {
        Face::new(self.look, self.primary, palette, u(size)).blinking(self.blinking)
    }
}

impl Chats {
    pub(super) fn conversation(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let chosen = self.chosen.as_ref();
        let task_id = self.chosen_task();
        let listed = task_id.and_then(|task_id| {
            self.agents
                .iter()
                .find(|agent| app_chat_task_id(agent.node_id, agent.target.as_str()) == task_id)
        });
        let (look, primary) = listed.map_or((None, false), |agent| self.face(agent));
        let agent = Agent {
            name: chosen.map_or_else(SharedString::default, |chosen| chosen.name.clone()),
            look,
            primary,
            blinking: task_id.is_some_and(|task_id| self.blinking(task_id)),
        };
        let purpose = task_id.and_then(|task_id| self.purposes.get(&task_id).cloned());
        let transcript = self.transcript();
        let working = transcript.is_some_and(Transcript::working);
        let talking = transcript.is_some_and(Transcript::speaking);
        let empty = chosen.is_some() && self.rows() == 0 && !working;
        let typing = !self.composer.read(cx).value().trim().is_empty();
        let sendable = self.linked && typing;
        let failed = task_id
            .and_then(|task_id| {
                self.unsent
                    .contains(&task_id)
                    .then_some("Your message didn't send. Try again.".to_owned())
                    .or_else(|| self.stop_notices.get(&task_id).map(|s| (*s).to_owned()))
            })
            .or_else(|| self.dictation.notice.clone());
        let active_ask = listed
            .and_then(|listed| host_agent(listed.target.as_str()))
            .and_then(|host_id| self.home.read(cx).ask_for_agent(host_id));
        let notice = failed
            .map(|failed| (failed, palette.danger))
            .or_else(|| {
                self.dictation
                    .status_hint()
                    .map(|hint| (hint, palette.secondary))
            })
            .or_else(|| {
                (working && sendable).then_some((STEER_HINT.to_owned(), palette.secondary))
            });
        // Rows read the chat as they are drawn; only the visible ones are.
        let chats = cx.entity().downgrade();
        let speaking = agent.clone();
        let card_bg = palette.card;
        let card_border = palette.outline;
        let card_text = palette.text;
        let thread = MessageScroller::new("thread", self.scroller.clone(), move |index, _, cx| {
            chats.upgrade().map_or_else(
                || div().into_any_element(),
                |chats| {
                    let data = chats.read(cx).row(index);
                    row(index, data, &speaking, chats, palette)
                },
            )
        })
        .with_list_style(padded(StyleRefinement::default()))
        // Each row owns the space above it.
        .with_row_style(StyleRefinement::default().pb_0().px_0())
        .with_bottom_fade(palette.background)
        .with_jump_button_renderer(move |button| {
            button
                .bg(card_bg)
                .border_color(card_border)
                .text_color(card_text)
                .shadow_md()
        })
        .flex_1();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .child(thread)
            .when(empty, |column| {
                column.child(empty_chat(&agent, purpose, palette))
            })
            .when(chosen.is_some(), |column| {
                let about = self.profile_task().map(|task_id| {
                    cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                        this.open_profile(task_id, window, cx);
                    })
                });
                let toggle_stage = cx.listener(|this: &mut Self, _: &ClickEvent, window, cx| {
                    this.toggle_companion(window, cx);
                });
                let header_mood = if talking {
                    Mood::Talking
                } else if working {
                    Mood::Working
                } else if typing || self.dictation.active() {
                    Mood::Listening
                } else {
                    Mood::Resting
                };
                column.child(header(
                    &agent,
                    header_mood,
                    self.linked,
                    self.companion.is_open(),
                    about,
                    toggle_stage,
                    palette,
                ))
            })
            .when_some(notice, |column, (notice, colour)| {
                column.child(centred(
                    div()
                        .px(u(20.))
                        .pb(u(4.))
                        .text_color(colour)
                        .text_size(u(12.))
                        .child(notice),
                ))
            })
            .when_some(active_ask, |column, item| {
                column.child(centred(ask::ask_card(item, &agent, palette, cx)))
            })
            .child(centred(self.composer_bar(working, palette, window, cx)))
    }

    /// Asks the coordinator for a one-time link to `share_id` and opens it in
    /// the browser, or shows an inline error in row `index` if it fails.
    pub(super) fn open_shared_file(
        &mut self,
        index: usize,
        share_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        let (answered, rx) = oneshot::channel();
        if self
            .commands
            .send(Command::ShareLink { share_id, answered })
            .is_err()
        {
            self.mark_share_failed(task_id, index, share_id, cx);
            return;
        }
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Some(url)) => {
                let _ = this.update(cx, |_, cx| cx.open_url(&url));
            }
            Ok(None) | Err(_) => {
                let _ = this.update(cx, |this, cx| {
                    this.mark_share_failed(task_id, index, share_id, cx);
                });
            }
        })
        .detach();
    }

    fn mark_share_failed(
        &mut self,
        task_id: TaskId,
        index: usize,
        share_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        self.failed_shares
            .entry((task_id, index))
            .or_default()
            .insert(share_id);
        if self.chosen_task() == Some(task_id) {
            self.scroller.update(cx, |scroller, cx| {
                scroller.remeasure_items(index..index + 1, cx)
            });
            cx.notify();
        }
    }
}

/// Shown when a chat has no messages yet so a fresh agent feels welcoming.
fn empty_chat(agent: &Agent, purpose: Option<SharedString>, palette: Palette) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .pb(u(64.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(u(10.))
        .px(u(24.))
        .child(agent.face(palette, 48.).alive("empty-face"))
        .child(
            div()
                .text_size(u(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .child(agent.name.clone()),
        )
        .when_some(purpose, |box_, purpose| {
            box_.child(
                div()
                    .max_w(u(380.))
                    .text_center()
                    .text_size(u(13.5))
                    .line_height(u(20.))
                    .text_color(palette.secondary)
                    .child(purpose),
            )
        })
}

/// Room at the top for the name the lines scroll under, and breathing space above
/// the composer at the bottom.
fn padded(mut style: StyleRefinement) -> StyleRefinement {
    style.padding.top = Some(u(HEADER).into());
    style.padding.bottom = Some(u(20.).into());
    style
}

/// `content` in the middle of the conversation, no wider than [`COLUMN`].
fn centred(content: impl IntoElement) -> gpui_kit::Div {
    div().w_full().flex().justify_center().px(u(24.)).child(
        div()
            .w_full()
            .max_w(u(COLUMN))
            .flex()
            .justify_center()
            .child(content),
    )
}

/// The agent's avatar button over a fade the lines go under; clicking it opens
/// `about`, the agent's page, and clicking Stage toggles the interactive
/// Companion panel.
fn header(
    agent: &Agent,
    mood: Mood,
    linked: bool,
    stage_open: bool,
    about: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    toggle_stage: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    palette: Palette,
) -> impl IntoElement {
    let mut clear = palette.background;
    clear.a = 0.;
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
            linear_color_stop(palette.background, 0.5),
            linear_color_stop(clear, 1.),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .child(
                    div()
                        .id("about")
                        .p(u(4.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(palette.frosted)
                        .border_1()
                        .border_color(palette.outline)
                        .shadow_xs()
                        .when_some(about, |pill, about| {
                            pill.cursor_pointer()
                                .hover(|pill| {
                                    pill.bg(palette.selected)
                                        .border_color(palette.outline_strong)
                                })
                                .on_click(about)
                        })
                        .test_support()
                        .child(agent.face(palette, 26.).mood(mood).alive("header-face")),
                )
                .child(
                    div()
                        .id("companion-toggle")
                        .test_support()
                        .px(u(11.))
                        .py(u(6.))
                        .rounded_full()
                        .bg(if stage_open {
                            palette.selected
                        } else {
                            palette.frosted
                        })
                        .border_1()
                        .border_color(if stage_open {
                            palette.outline_strong
                        } else {
                            palette.outline
                        })
                        .shadow_xs()
                        .text_size(u(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if stage_open {
                            palette.text
                        } else {
                            palette.secondary
                        })
                        .cursor_pointer()
                        .hover(|pill| {
                            pill.bg(palette.selected)
                                .border_color(palette.outline_strong)
                                .text_color(palette.text)
                        })
                        .on_click(toggle_stage)
                        .child("Stage"),
                )
                .when(!linked, |row| {
                    row.child(
                        div()
                            .px(u(10.))
                            .py(u(5.))
                            .rounded_full()
                            .bg(palette.attention_wash)
                            .border_1()
                            .border_color(palette.attention_border)
                            .text_color(palette.attention)
                            .text_size(u(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Reconnecting…"),
                    )
                }),
        )
}

/// One row of the conversation: a line, with the time before it when one
/// goes there; past the last line, the agent at work.
fn row(
    index: usize,
    row: Row,
    agent: &Agent,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let Some(line) = row.line else {
        return centred(prose::working(
            index,
            agent,
            row.doing.as_deref(),
            &row.live_steps,
            row.streaming_text.as_deref(),
            chats,
            palette,
        ))
        .into_any_element();
    };
    let now = Local::now();
    let at = line.at_ms;
    let time = stamp::separates(
        row.before.as_ref().and_then(|before| before.at_ms),
        at,
        &Local,
    )
    .then(|| at.map(|at_ms| stamp::long(at_ms, &now)))
    .flatten();
    let reply_stamp = matches!(line.speaker, Speaker::Agent)
        .then(|| at.map(|at_ms| stamp::ago(at_ms, &now)))
        .flatten()
        .filter(|text| !text.is_empty());
    let top_pad = prose::row_top_padding(row.before.as_ref().map(|b| &b.speaker), &line.speaker);
    let said = match &line.speaker {
        Speaker::Owner => prose::owner(index, &line, row.live, palette),
        Speaker::Agent => prose::agent_line(
            index,
            &line,
            &row.failed_shares,
            reply_stamp,
            row.expanded,
            row.live,
            chats,
            palette,
        ),
        Speaker::AgentExchange(exchange) => exchange::agent_exchange(
            index,
            &line,
            exchange,
            agent.name.as_ref(),
            &row.failed_shares,
            row.expanded,
            row.live,
            chats,
            palette,
        ),
        Speaker::SystemRun { title } => trace::system_run(
            index,
            title,
            &line.text,
            row.expanded,
            row.live,
            chats,
            palette,
        ),
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .pt(u(top_pad))
        .when_some(time, |column, time| {
            column.child(centred(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .py(u(10.))
                    .child(div().flex_1().h(u(1.)).bg(palette.divider))
                    .child(
                        div()
                            .text_size(u(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.secondary)
                            .child(time),
                    )
                    .child(div().flex_1().h(u(1.)).bg(palette.divider)),
            ))
        })
        .child(centred(said))
        .into_any_element()
}
