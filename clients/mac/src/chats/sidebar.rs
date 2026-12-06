//! The side of the chats: a slim, minimal list of the owner's agents
//! (icon + name) with a Liquid Glass highlight that springs to the open chat.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, SpringAnimation, SpringConfig,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, assets::IconName,
    div, ease_out_quint, linear_color_stop, linear_gradient, prelude::FluentBuilder as _,
};
use renoa_rcp_wire::{TargetSummary, TaskId};

use super::Chats;
use crate::{
    chat::{Transcript, app_chat_task_id},
    face::{self, Face, Look, Mood, blink},
    glass,
    link::host_agent,
    theme::Palette,
};

use crate::theme::u;

mod chrome;

/// The slim width of the sidebar.
const WIDTH: f32 = 206.;

/// Single-line agent row height (icon + name).
const ROW: f32 = 38.;

/// Space for the thin divider below the pinned main agent row (`my(4) + h(1)`).
const PIN_GAP: f32 = 9.;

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
            .filter(|_| self.on_chat());
        let has_pin_gap = self.agents.len() > 1;
        let home_state = self.home.read(cx);
        let rows = self.agents.iter().enumerate().flat_map(|(index, agent)| {
            let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
            let working = self
                .transcripts
                .get(&task_id)
                .is_some_and(Transcript::working);
            let waiting_ask = host_agent(agent.target.as_str())
                .is_some_and(|host_id| home_state.ask_for_agent(host_id).is_some());
            let (look, primary) = self.face(agent);
            let mood = if working {
                Mood::Working
            } else {
                Mood::Resting
            };
            let is_open = open == Some(index);
            let row = div()
                .id(("agent", index))
                .relative()
                .h(u(ROW))
                .flex()
                .items_center()
                .gap(u(9.))
                .px(u(9.))
                .rounded(u(10.))
                .cursor_pointer()
                .when(!is_open, |row| row.hover(|row| row.bg(palette.hover)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open_agent(index, window, cx)),
                )
                .child(
                    Face::new(look, primary, palette, u(24.))
                        .blinking(self.blinking(task_id))
                        .mood(mood)
                        .alive(format!("side-{task_id}")),
                )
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
                                .text_size(u(13.))
                                .font_weight(if is_open || primary {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if is_open {
                                    palette.text
                                } else {
                                    palette.text_soft
                                })
                                .child(SharedString::from(agent.name.clone())),
                        )
                        .when(primary, |title| {
                            title.child(face::star(9.5, palette.attention))
                        }),
                )
                .when(waiting_ask, |row| {
                    row.child(
                        div()
                            .id(("agent-ask-dot", index))
                            .flex_none()
                            .size(u(7.))
                            .rounded_full()
                            .bg(palette.attention)
                            .test_support(),
                    )
                })
                .when(!waiting_ask && working, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .size(u(6.5))
                            .rounded_full()
                            .bg(palette.clay),
                    )
                })
                .test_support()
                .into_any_element();
            let divider = (index == 0 && has_pin_gap).then(|| {
                div()
                    .my(u(4.))
                    .mx(u(8.))
                    .h(u(1.))
                    .bg(palette.divider)
                    .into_any_element()
            });
            std::iter::once(row).chain(divider)
        });
        let empty = self.agents.is_empty();
        let list = div()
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
                list.child(
                    div()
                        .px(u(10.))
                        .text_size(u(12.))
                        .text_color(palette.secondary)
                        .child(if self.linked {
                            "No agents yet."
                        } else {
                            "Connecting…"
                        }),
                )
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
            .pt(u(42.))
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(glass::rim(palette))
            .when(self.sidebar_open, |panel| {
                panel.child(
                    div()
                        .id("toggle-sidebar")
                        .absolute()
                        .top(u(9.))
                        .right(u(8.))
                        .size(u(26.))
                        .rounded(u(7.))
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
            .child(div().pt(u(2.)).child(self.home_row(palette, cx)))
            .child(div().pt(u(2.)).child(self.library_row(palette, cx)))
            .child(
                div()
                    .px(u(16.))
                    .pt(u(12.))
                    .pb(u(4.))
                    .text_size(u(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.secondary.opacity(0.8))
                    .child("AGENTS"),
            )
            .child(list)
            .when(!self.linked, |panel| {
                panel.child(self.offline_strip(palette))
            })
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

    /// What a chat's last message or agent purpose says (used by Jump & tests).
    #[cfg(test)]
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

    /// Shows or hides the left sidebar and keeps focus in the active view.
    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.sidebar_toggled += 1;
        if self.sheet.is_none() && self.jumping.is_none() {
            self.refocus(window, cx);
        }
        cx.notify();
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
    glass::panel(div(), 10., palette)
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
