//! The chat composer: message input, send button, and stop control for an active turn.

use gpui_kit::{
    ClickEvent, Context, Focusable as _, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathBuilder, PathStyle, StatefulInteractiveElement as _, StrokeOptions,
    Styled as _, TestSupportExt as _, Window, canvas, component::input::Textarea, div, point,
    prelude::FluentBuilder as _,
};
use lyon_tessellation::{LineCap, LineJoin};
use renoa_protocol::CommandId;
use renoa_rcp_wire::TaskId;
use tokio::sync::oneshot;

use super::{
    Chats,
    dictate::{DictatePhase, paint_dictation_halo, paint_dictation_sheen},
};
use crate::{
    chat::Transcript,
    glass,
    link::{Command, StopOutcome, StopProblem},
    theme::{Palette, u},
};

impl Chats {
    pub(super) fn composer_bar(
        &self,
        working: bool,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let sendable = self.linked && !self.composer.read(cx).value().trim().is_empty();
        let running = if working {
            self.transcript().and_then(Transcript::running_command)
        } else {
            None
        };
        let stopping = running.is_some_and(|id| self.stopping.contains(&id));
        let stoppable = self.linked && running.is_some() && !stopping;
        let focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let dictate_phase = self.dictation.phase();
        let dictate_active = self.dictation.active();
        let dictate_listening = dictate_phase == DictatePhase::Listening;
        let dictate_level = self.dictation.smooth_level();
        let dictate_elapsed = self.dictation.elapsed_secs();
        let dictatable = self.linked && self.chosen_task().is_some();

        div()
            .w_full()
            .mt(u(6.))
            .mb(u(16.))
            .relative()
            .when(dictate_active, |wrapper| {
                wrapper.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            paint_dictation_halo(
                                bounds,
                                dictate_elapsed,
                                dictate_level,
                                dictate_listening,
                                palette,
                                window,
                            );
                        },
                    )
                    .absolute()
                    .inset(u(-3.)),
                )
            })
            .child(
                div()
                    .w_full()
                    .relative()
                    .flex()
                    .items_end()
                    .gap(u(10.))
                    .pl(u(18.))
                    .pr(u(7.))
                    .py(u(7.))
                    .rounded(u(23.))
                    .overflow_hidden()
                    .bg(glass::surface_fill(palette))
                    .border_1()
                    .border_color(if dictate_listening {
                        palette.clay.opacity(0.55)
                    } else if dictate_active {
                        palette.clay.opacity(0.35)
                    } else if focused {
                        glass::rim_strong(palette)
                    } else {
                        glass::rim(palette)
                    })
                    .shadow_lg()
                    .child(glass::top_specular(22., palette))
                    .when(dictate_active, |bar| {
                        bar.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    paint_dictation_sheen(
                                        bounds,
                                        dictate_elapsed,
                                        dictate_level,
                                        dictate_listening,
                                        palette,
                                        window,
                                    );
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(u(32.))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .id("composer")
                                    .w_full()
                                    .py(u(3.))
                                    .test_support()
                                    .child(
                                        Textarea::new(&self.composer)
                                            .aria_label("Message")
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .child(mic_button(
                                dictate_phase,
                                dictate_level,
                                dictatable,
                                palette,
                                cx,
                            ))
                            .child(if running.is_some() {
                                stop_button(stoppable, stopping, palette, cx).into_any_element()
                            } else {
                                send_button(sendable, palette, cx).into_any_element()
                            }),
                    ),
            )
    }

    /// Sends what the composer holds: with `steer` (Enter), into the agent's
    /// running turn, if any; without (Ctrl+Enter), as a turn of its own.
    pub(super) fn send(&mut self, steer: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        // Offline, the text stays in the composer until Renoa is back.
        if text.is_empty() || !self.linked {
            return;
        }
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        let _ = self.commands.send(Command::Send {
            task_id,
            text,
            context: None,
            steer,
            sent: None,
        });
        self.unsent.remove(&task_id);
        self.stop_notices.remove(&task_id);
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        cx.notify();
    }

    /// Sends an inline visual action reply directly into the open chat without
    /// clobbering any unsent draft currently in the composer.
    pub(super) fn send_quick_reply(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        if text.is_empty() || !self.linked {
            return;
        }
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        let _ = self.commands.send(Command::Send {
            task_id,
            text,
            context: None,
            steer: true,
            sent: None,
        });
        self.unsent.remove(&task_id);
        self.stop_notices.remove(&task_id);
        cx.notify();
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(task_id) = self.chosen_task() else {
            return;
        };
        let Some(command_id) = self.transcript().and_then(Transcript::running_command) else {
            return;
        };
        if !self.linked || self.stopping.contains(&command_id) {
            return;
        }
        self.stopping.insert(command_id);
        self.stop_notices.remove(&task_id);
        let (answered, rx) = oneshot::channel();
        if self
            .commands
            .send(Command::Stop {
                task_id,
                command_id,
                answered,
            })
            .is_err()
        {
            self.finish_stop(task_id, command_id, Err(StopProblem::Uncertain), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let outcome = rx.await.unwrap_or(Err(StopProblem::Uncertain));
            let _ = this.update(cx, |this, cx| {
                this.finish_stop(task_id, command_id, outcome, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_stop(
        &mut self,
        task_id: TaskId,
        command_id: CommandId,
        outcome: Result<StopOutcome, StopProblem>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(StopOutcome::Requested) => {
                self.stop_notices.remove(&task_id);
            }
            Ok(StopOutcome::AlreadyEnded) => {
                self.stopping.remove(&command_id);
                self.stop_notices.remove(&task_id);
            }
            Err(StopProblem::Refused) => {
                self.stopping.remove(&command_id);
                self.stop_notices
                    .insert(task_id, "Couldn't stop that turn. Try again.");
            }
            Err(StopProblem::Uncertain) => {
                self.stopping.remove(&command_id);
                self.stop_notices.insert(
                    task_id,
                    "Renoa couldn't confirm the stop. It may still have gone through.",
                );
            }
        }
        cx.notify();
    }
}

/// The round stop button that replaces Send while a turn is running.
fn stop_button(
    stoppable: bool,
    stopping: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    let (fill, glyph) = if stoppable {
        (palette.danger.opacity(0.16), palette.danger)
    } else if stopping {
        (palette.chat_agent, palette.danger.opacity(0.45))
    } else {
        (palette.chat_agent, palette.secondary.opacity(0.6))
    };
    div()
        .id("stop")
        .size(u(32.))
        .flex_none()
        .rounded_full()
        .bg(fill)
        .when(stoppable, |button| {
            button.border_1().border_color(palette.danger.opacity(0.38))
        })
        .flex()
        .items_center()
        .justify_center()
        .when(stoppable, |button| {
            button
                .cursor_pointer()
                .hover(|button| button.bg(palette.danger.opacity(0.24)))
                .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, _, cx| this.stop(cx)))
        })
        .test_support()
        .child(div().size(u(10.)).rounded(u(2.5)).bg(glyph))
}

/// The round microphone button beside Send for live Vertex dictation (`⌘D` / `Ctrl+D`).
fn mic_button(
    phase: DictatePhase,
    level: f32,
    enabled: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    let active = phase != DictatePhase::Idle;
    let listening = phase == DictatePhase::Listening;
    let (fill, stroke) = if listening {
        (palette.clay, palette.background)
    } else if active {
        (palette.clay.opacity(0.45), palette.background)
    } else if enabled {
        (palette.chat_agent, palette.text)
    } else {
        (palette.chat_agent, palette.secondary.opacity(0.6))
    };
    let ring_alpha = if listening {
        0.22 + (level.clamp(0.0, 1.0) * 0.45)
    } else {
        0.0
    };
    div()
        .id("dictate")
        .size(u(32.))
        .flex_none()
        .rounded_full()
        .bg(fill)
        .when(listening, |button| {
            button
                .border_2()
                .border_color(palette.clay.opacity(ring_alpha))
        })
        .flex()
        .items_center()
        .justify_center()
        .when(enabled || active, |button| {
            button
                .cursor_pointer()
                .hover(|button| button.opacity(0.84))
                .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, window, cx| {
                    this.toggle_dictation(window, cx);
                }))
        })
        .test_support()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let rem = window.rem_size();
                    let at = |x: f32, y: f32| {
                        point(
                            bounds.origin.x + u(x).to_pixels(rem),
                            bounds.origin.y + u(y).to_pixels(rem),
                        )
                    };
                    let style = StrokeOptions {
                        line_width: f32::from(u(1.65).to_pixels(rem)),
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    };
                    // Microphone capsule (top rounded body)
                    let mut mic = PathBuilder::fill().with_style(PathStyle::Stroke(style));
                    mic.move_to(at(5.0, 3.8));
                    mic.line_to(at(5.0, 7.2));
                    mic.cubic_bezier_to(at(5.0, 8.6), at(9.0, 8.6), at(9.0, 7.2));
                    mic.line_to(at(9.0, 3.8));
                    mic.cubic_bezier_to(at(9.0, 2.2), at(5.0, 2.2), at(5.0, 3.8));
                    // U-cradle
                    mic.move_to(at(3.1, 6.8));
                    mic.cubic_bezier_to(at(3.1, 10.6), at(10.9, 10.6), at(10.9, 6.8));
                    // Stem and base
                    mic.move_to(at(7.0, 10.1));
                    mic.line_to(at(7.0, 12.2));
                    mic.move_to(at(4.9, 12.2));
                    mic.line_to(at(9.1, 12.2));
                    if let Ok(path) = mic.build() {
                        window.paint_path(path, stroke);
                    }
                },
            )
            .size(u(14.)),
        )
}

/// The round send button: ink when there is something to send, muted when not.
fn send_button(sendable: bool, palette: Palette, cx: &Context<Chats>) -> impl IntoElement + use<> {
    let (fill, arrow) = if sendable {
        (palette.text, palette.background)
    } else {
        (palette.chat_agent, palette.secondary.opacity(0.6))
    };
    div()
        .id("send")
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
                .on_click(
                    cx.listener(|this: &mut Chats, _, window, cx| this.send(true, window, cx)),
                )
        })
        .test_support()
        .child(send_arrow(arrow))
}

/// Crisp vector upward send arrow painted on the GPU.
pub(super) fn send_arrow(arrow: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let rem = window.rem_size();
            let at = |x: f32, y: f32| {
                point(
                    bounds.origin.x + u(x).to_pixels(rem),
                    bounds.origin.y + u(y).to_pixels(rem),
                )
            };
            let style = StrokeOptions {
                line_width: f32::from(u(1.85).to_pixels(rem)),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            let mut up = PathBuilder::fill().with_style(PathStyle::Stroke(style));
            up.move_to(at(7., 11.25));
            up.line_to(at(7., 2.75));
            up.move_to(at(3., 6.75));
            up.line_to(at(7., 2.75));
            up.line_to(at(11., 6.75));
            if let Ok(path) = up.build() {
                window.paint_path(path, arrow);
            }
        },
    )
    .size(u(14.))
}
