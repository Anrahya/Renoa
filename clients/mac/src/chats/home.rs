//! Home's place in the chats: its row at the top of the side, the way to it
//! and back to a chat, and what it asks of the chats.

use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    assets::IconName,
    component::input::{InputEvent, Textarea, TextareaState},
    div,
    prelude::FluentBuilder as _,
};

use super::{Chats, composer::send_arrow};
use crate::{
    chat::app_chat_task_id,
    face::Face,
    glass,
    home::{Home, HomeEvent},
    icons,
    link::Command,
    theme::Palette,
};
use renoa_rcp_wire::TaskId;

use crate::theme::u;

impl Chats {
    /// Creates and subscribes the Quick-Ask composer docked at the bottom of Home.
    pub(super) fn new_home_composer(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask anything…")
                .soft_wrap(true)
                .auto_grow(1, 4)
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &state,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_from_home(window, cx);
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        state
    }

    pub(super) fn home_pane(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let primary = self.agents.first();
        let quick_ask = primary.map(|agent| {
            let (look, is_primary) = self.face(agent);
            let name = agent.name.clone();
            let sendable = self.linked && !self.home_composer.read(cx).value().trim().is_empty();
            let focused = self
                .home_composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let (fill, arrow) = if sendable {
                (palette.text, palette.background)
            } else {
                (palette.chat_agent, palette.secondary.opacity(0.6))
            };
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(u(32.))
                .pt(u(8.))
                .pb(u(20.))
                .child(
                    div()
                        .w_full()
                        .max_w(u(720.))
                        .relative()
                        .overflow_hidden()
                        .flex()
                        .items_end()
                        .gap(u(10.))
                        .pl(u(12.))
                        .pr(u(7.))
                        .py(u(7.))
                        .rounded(u(23.))
                        .bg(glass::surface_fill(palette))
                        .border_1()
                        .border_color(if focused {
                            glass::rim_strong(palette)
                        } else {
                            glass::rim(palette)
                        })
                        .shadow_lg()
                        .child(glass::top_specular(22., palette))
                        .child(div().pb(u(4.)).flex_none().child(Face::new(
                            look,
                            is_primary,
                            palette,
                            u(24.),
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h(u(32.))
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .id("home-composer")
                                        .w_full()
                                        .py(u(3.))
                                        .test_support()
                                        .child(
                                            Textarea::new(&self.home_composer)
                                                .aria_label(format!("Ask {name} anything"))
                                                .appearance(false)
                                                .bordered(false),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("home-send")
                                .size(u(32.))
                                .flex_none()
                                .rounded_full()
                                .bg(fill)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(sendable, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|button| button.opacity(0.84))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.send_from_home(window, cx);
                                        }))
                                })
                                .test_support()
                                .child(send_arrow(arrow)),
                        ),
                )
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .track_focus(&self.home_focus)
            .child(div().flex_1().min_h_0().child(self.home.clone()))
            .children(quick_ask)
    }

    /// Sends the Quick-Ask text from Home straight into the pinned main agent's
    /// chat and opens that conversation.
    pub(super) fn send_from_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.home_composer.read(cx).value().trim().to_owned();
        let Some(agent) = self.agents.first() else {
            return;
        };
        if text.is_empty() || !self.linked {
            return;
        }
        let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
        self.home_composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.open_agent(0, window, cx);
        let _ = self.commands.send(Command::Send {
            task_id,
            text,
            steer: true,
            sent: None,
        });
        self.unsent.remove(&task_id);
        self.stop_notices.remove(&task_id);
        cx.notify();
    }

    /// Shows Home, read afresh.
    pub(super) fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        self.sheet = None;
        self.jumping = None;
        self.on_home = true;
        window.focus(&self.home_focus, cx);
        self.home.update(cx, |home, cx| home.read(cx));
        cx.notify();
    }

    /// Where the agent whose chat is `task` sits in the list.
    pub(super) fn agent_index(&self, task: TaskId) -> Option<usize> {
        self.agents
            .iter()
            .position(|agent| app_chat_task_id(agent.node_id, agent.target.as_str()) == task)
    }

    /// Drops the chats of agents no longer listed from Ctrl+Tab's walk.
    pub(super) fn forget_gone_chats(&mut self) {
        let listed: Vec<TaskId> = self
            .agents
            .iter()
            .map(|agent| app_chat_task_id(agent.node_id, agent.target.as_str()))
            .collect();
        self.recent.keep(|task| listed.contains(&task));
    }

    /// Opens the chat with the agent at `index`, leaving Home, ready to type,
    /// and makes it the most recent chat Ctrl+Tab goes back from.
    pub(super) fn open_agent(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agents.get(index) else {
            return;
        };
        self.recent
            .opened(app_chat_task_id(agent.node_id, agent.target.as_str()));
        self.show_agent(index, window, cx);
    }

    /// Opens the chat with the agent at `index` without touching the order
    /// Ctrl+Tab walks.
    pub(super) fn show_agent(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.agents.len() {
            return;
        }
        self.cancel_dictation(cx);
        self.user_picked = true;
        self.on_home = false;
        self.select(index, window, cx);
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Gives the keys back to whatever shows: Home, or the chat's composer.
    pub(super) fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_home {
            window.focus(&self.home_focus, cx);
        } else {
            self.composer
                .update(cx, |composer, cx| composer.focus(window, cx));
        }
    }

    pub(super) fn on_home(
        &mut self,
        _: &Entity<Home>,
        event: &HomeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *event {
            HomeEvent::Open(task_id) => self.open_chat(task_id, window, cx),
            HomeEvent::Sheet(page) => self.open_sheet(page, window, cx),
        }
    }

    /// Home's row at the top of the side, with how many things wait on the
    /// owner.
    pub(super) fn home_row(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.home.read(cx).needing_you();
        let count = waiting.unwrap_or(0);
        let icon_tint = if count > 0 {
            palette.attention
        } else if self.on_home {
            palette.text
        } else {
            palette.secondary
        };
        div()
            .id("home-row")
            .mx(u(8.))
            .h(u(48.))
            .relative()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(u(10.))
            .px(u(10.))
            .rounded(u(11.))
            .cursor_pointer()
            .when(self.on_home, |row| {
                row.bg(glass::surface_fill(palette))
                    .border_1()
                    .border_color(glass::rim_strong(palette))
                    .shadow_xs()
                    .child(glass::top_specular(11., palette))
            })
            .when(!self.on_home, |row| row.hover(|row| row.bg(palette.hover)))
            .on_click(cx.listener(|this, _, window, cx| this.go_home(window, cx)))
            .child(
                div()
                    .size(u(30.))
                    .flex_none()
                    .rounded(u(9.))
                    .bg(if count > 0 {
                        palette.attention.opacity(0.16)
                    } else {
                        palette.card
                    })
                    .border_1()
                    .border_color(if count > 0 {
                        palette.attention.opacity(0.36)
                    } else {
                        glass::rim(palette)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::svg(IconName::House, 14.5, icon_tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(1.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Home"))
                    .when_some(waiting, |words, waiting| {
                        words.child(
                            div()
                                .text_size(u(12.))
                                .text_color(if waiting > 0 {
                                    palette.attention
                                } else {
                                    palette.secondary
                                })
                                .truncate()
                                .child(match waiting {
                                    0 => "All caught up".to_owned(),
                                    1 => "1 thing needs you".to_owned(),
                                    many => format!("{many} things need you"),
                                }),
                        )
                    }),
            )
            .when(count > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .min_w(u(20.))
                        .h(u(20.))
                        .px(u(6.))
                        .rounded_full()
                        .bg(palette.attention.opacity(0.18))
                        .border_1()
                        .border_color(palette.attention.opacity(0.4))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(u(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.attention)
                        .child(count.to_string()),
                )
            })
            .test_support()
    }
}
