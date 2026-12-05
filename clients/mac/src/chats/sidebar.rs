//! The side of the chats: the owner's agents, each with its face, the last
//! thing said and when, and a highlight that springs to the open one.

use std::time::Duration;

use chrono::Local;
use gpui_kit::{
    Animation, AnimationExt as _, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, SpringAnimation, SpringConfig,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, assets::IconName, div,
    ease_out_quint, linear_color_stop, linear_gradient, prelude::FluentBuilder as _, rgb,
};
use renoa_rcp_wire::{TargetSummary, TaskId};

use super::Chats;
use crate::{
    chat::{Transcript, app_chat_task_id},
    face::{self, Face, Look, Mood, blink},
    glass,
    link::host_agent,
    stamp,
    theme::Palette,
};

use crate::theme::u;

mod chrome;

/// The width of the side.
const WIDTH: f32 = 264.;

/// The height of an agent's row.
const ROW: f32 = 56.;

/// Space for the thin divider below the pinned main agent row.
const PIN_GAP: f32 = 13.;

/// How fast the sidebar slides open or closed.
pub(super) const SLIDE: Duration = Duration::from_millis(220);

/// How the highlight moves to the open chat: a little past it and back, in
/// about half a second.
const SPRING: SpringConfig = SpringConfig::new(320., 24., 1.);

impl Chats {
    pub(super) fn sidebar(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chosen = self.chosen_task();
        let open = self
            .agents
            .iter()
            .position(|agent| {
                Some(app_chat_task_id(agent.node_id, agent.target.as_str())) == chosen
            })
            .filter(|_| !self.on_home);
        let now = Local::now();
        let has_pin_gap = self.agents.len() > 1;
        let online_color: Hsla = if glass::is_dark(palette) {
            rgb(0x34c789).into()
        } else {
            rgb(0x1f8a65).into()
        };
        let home_state = self.home.read(cx);
        let app_count = home_state.connected_apps().len();
        let rows = self.agents.iter().enumerate().flat_map(|(index, agent)| {
            let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
            let transcript = self.transcripts.get(&task_id);
            let working = transcript.is_some_and(Transcript::working);
            let doing = transcript
                .and_then(|transcript| transcript.doing())
                .map(str::to_owned);
            let waiting_ask = host_agent(agent.target.as_str())
                .is_some_and(|host_id| home_state.ask_for_agent(host_id).is_some());
            let at = transcript
                .and_then(|transcript| transcript.lines().iter().rev().find_map(|line| line.at_ms))
                .map(|at_ms| SharedString::from(stamp::short(at_ms, &now)));
            let (look, primary) = self.face(agent);
            let mood = if working {
                Mood::Working
            } else {
                Mood::Resting
            };
            let is_open = open == Some(index);
            let presence = if waiting_ask {
                Some((palette.attention, true))
            } else if working {
                Some((palette.clay, false))
            } else if primary && self.linked {
                Some((online_color, false))
            } else {
                None
            };
            let avatar = div()
                .relative()
                .flex_none()
                .child(
                    Face::new(look, primary, palette, u(30.))
                        .blinking(self.blinking(task_id))
                        .mood(mood)
                        .alive(format!("side-{task_id}")),
                )
                .when_some(presence, |wrap, (dot_color, is_ask)| {
                    let dot = div()
                        .absolute()
                        .bottom(u(-1.))
                        .right(u(-1.))
                        .size(u(if is_ask { 9. } else { 8. }))
                        .rounded_full()
                        .bg(dot_color)
                        .border_1()
                        .border_color(palette.sidebar);
                    if is_ask {
                        wrap.child(dot.id(("agent-ask-dot", index)).test_support())
                    } else {
                        wrap.child(dot)
                    }
                });
            let row = div()
                .id(("agent", index))
                .relative()
                .h(u(ROW))
                .flex()
                .items_center()
                .gap(u(10.))
                .px(u(10.))
                .rounded(u(11.))
                .cursor_pointer()
                .when(primary && !is_open, |row| {
                    row.border_1()
                        .border_color(palette.attention_border)
                        .bg(glass::tinted_fill(palette.attention, palette))
                        .hover(|row| row.border_color(palette.attention))
                })
                .when(!primary && !is_open, |row| {
                    row.hover(|row| row.bg(palette.hover))
                })
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open_agent(index, window, cx)),
                )
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(1.))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(u(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(u(5.))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(SharedString::from(agent.name.clone())),
                                        )
                                        .when(primary, |title| {
                                            title.child(face::star(10.5, palette.attention))
                                        }),
                                )
                                .when_some(at, |line, at| {
                                    line.child(
                                        div()
                                            .flex_none()
                                            .text_size(u(11.))
                                            .text_color(palette.secondary)
                                            .child(at),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(u(12.))
                                .text_color(if waiting_ask {
                                    palette.attention
                                } else if working {
                                    palette.clay
                                } else {
                                    palette.secondary
                                })
                                .truncate()
                                .child(if waiting_ask {
                                    SharedString::from("Waiting on you")
                                } else if working {
                                    doing
                                        .map(SharedString::from)
                                        .unwrap_or_else(|| SharedString::from("Working on it…"))
                                } else {
                                    self.preview(task_id)
                                }),
                        ),
                )
                .test_support()
                .into_any_element();
            let divider = (index == 0 && has_pin_gap).then(|| {
                div()
                    .my(u(6.))
                    .mx(u(8.))
                    .h(u(1.))
                    .bg(palette.divider)
                    .into_any_element()
            });
            std::iter::once(row).chain(divider)
        });
        let empty = self.agents.is_empty();
        let list =
            div()
                .id("agents")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(u(8.))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .when_some(open, |list, index| {
                            list.child(highlight(index, has_pin_gap, palette))
                        })
                        .children(rows),
                )
                .when(empty, |list| {
                    list.child(div().px(u(10.)).text_color(palette.secondary).child(
                        if self.linked {
                            "No agents yet. Make one in Renoa on your phone."
                        } else {
                            "Connecting to Renoa…"
                        },
                    ))
                });
        let sidebar_bg = linear_gradient(
            180.,
            linear_color_stop(palette.sidebar, 0.),
            linear_color_stop(palette.background, 1.),
        );
        let panel = div()
            .w(u(WIDTH))
            .h_full()
            .flex_none()
            .relative()
            .flex()
            .flex_col()
            // Room for the sidebar button, beside macOS's traffic lights.
            .pt(u(44.))
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(glass::rim(palette))
            .when(self.sidebar_open, |panel| {
                panel.child(
                    div()
                        .id("toggle-sidebar")
                        .absolute()
                        .top(u(9.))
                        .right(u(10.))
                        .size(u(28.))
                        .rounded(u(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(palette.secondary)
                        .cursor_pointer()
                        .hover(|button| button.bg(palette.hover).text_color(palette.text))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)),
                        )
                        .child(IconName::PanelLeft)
                        .test_support(),
                )
            })
            .child(div().px(u(8.)).child(self.jump_button(palette, cx)))
            .child(div().pt(u(4.)).child(self.home_row(palette, cx)))
            .child(
                div()
                    .px(u(18.))
                    .pt(u(12.))
                    .pb(u(6.))
                    .text_size(u(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.secondary)
                    .child("AGENTS"),
            )
            .child(list)
            .child(self.status_strip(app_count, online_color, palette, cx))
            .child(self.sheet_buttons(palette, cx));
        let shell = div().h_full().flex_none().overflow_hidden().child(panel);
        let open = self.sidebar_open;
        if self.sidebar_toggled == 0 {
            return shell
                .w(if open { u(WIDTH) } else { u(0.) })
                .into_any_element();
        }
        shell
            .with_animation(
                ("sidebar", self.sidebar_toggled),
                Animation::new(SLIDE).with_easing(ease_out_quint()),
                move |shell, t| {
                    let shown = if open { t } else { 1. - t };
                    shell.w(u(WIDTH * shown)).opacity(shown)
                },
            )
            .into_any_element()
    }

    /// What a chat's row says under its name: the last thing said, or
    /// before anything is, what the agent is for.
    pub(super) fn preview(&self, task_id: TaskId) -> SharedString {
        self.transcripts
            .get(&task_id)
            .and_then(|transcript| transcript.lines().last())
            .map(|line| match &line.speaker {
                crate::chat::Speaker::SystemRun { title } => title.clone().into(),
                _ => line.text.clone().into(),
            })
            .or_else(|| self.purposes.get(&task_id).cloned())
            .unwrap_or_default()
    }

    /// Whether the agent of `task_id`'s chat has its eyes shut just now.
    pub(super) fn blinking(&self, task_id: TaskId) -> bool {
        blink::shut(task_id.as_uuid().as_u128(), self.blink_clock())
    }

    fn blink_clock(&self) -> u64 {
        u64::try_from(self.opened.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// How long until any listed agent's eyes open or shut.
    pub(super) fn next_blink(&self) -> Duration {
        let seeds = self.agents.iter().map(|agent| {
            app_chat_task_id(agent.node_id, agent.target.as_str())
                .as_uuid()
                .as_u128()
        });
        blink::next_change(seeds, self.blink_clock())
    }

    /// How the agent of `agent` looks, and whether it is the main agent: the
    /// one the Host names, or while it names none that is listed, the first
    /// listed, as on the phone (`mainAgent` in the Android app's `Badge.kt`).
    pub(super) fn face(&self, agent: &TargetSummary) -> (Option<Look>, bool) {
        let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
        let named = |agent: &TargetSummary| {
            host_agent(agent.target.as_str()).is_some_and(|id| Some(id) == self.main)
        };
        let main = self
            .agents
            .iter()
            .find(|listed| named(listed))
            .or_else(|| self.agents.first());
        let primary =
            main.is_some_and(|main| main.node_id == agent.node_id && main.target == agent.target);
        let look = self
            .looks
            .get(&task_id)
            .copied()
            .or_else(|| crate::face::look::fallback_for_target(agent.target.as_str()));
        (look, primary)
    }
}

/// The open chat's Liquid Glass highlight pill, behind the row at `index`.
fn highlight(index: usize, has_pin_gap: bool, palette: Palette) -> impl IntoElement {
    let gap = if index > 0 && has_pin_gap {
        PIN_GAP
    } else {
        0.
    };
    let top = u(f32::from(u16::try_from(index).unwrap_or(u16::MAX)) * ROW + gap);
    glass::panel(div(), 11., palette)
        .absolute()
        .left_0()
        .right_0()
        .h(u(ROW))
        .border_color(glass::rim_strong(palette))
        .shadow_xs()
        .with_spring(
            "highlight",
            SpringAnimation::new(SPRING).to(top),
            |highlight, top| highlight.top(top),
        )
}
