//! The chat composer: message input, attachments, voice, send, and stop controls.

mod buttons;

use gpui_kit::{
    Context, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    TestSupportExt as _, Window, canvas, component::input::Textarea, div,
    prelude::FluentBuilder as _,
};
use renoa_protocol::CommandId;
use renoa_rcp_wire::TaskId;
use tokio::sync::oneshot;

pub(super) use buttons::send_arrow;
use buttons::{mic_button, send_button, stop_button};

use super::{
    Chats,
    attach::{attach_button, attach_menu, staged_tray},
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
        let task_id = self.chosen_task();
        let staged = task_id.map_or(&[][..], |id| self.attachments.staged(id));
        let has_staged = !staged.is_empty();
        let uploading = task_id.is_some_and(|id| self.attachments.uploading(id).is_some());
        let attach_menu_open = self.attachments.menu_open();
        let attachable = task_id.is_some() && !uploading;
        let sendable = self.linked
            && !uploading
            && (!self.composer.read(cx).value().trim().is_empty() || has_staged);
        let chats_for_paste = cx.entity().downgrade();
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
            .when(attach_menu_open, |wrapper| {
                wrapper.child(attach_menu(palette, cx))
            })
            .child(
                div()
                    .w_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(u(4.))
                    .px(u(8.))
                    .py(u(8.))
                    .rounded(u(24.))
                    .overflow_hidden()
                    .bg(glass::surface_fill(palette))
                    .border_1()
                    .border_color(if dictate_listening {
                        palette.clay.opacity(0.55)
                    } else if dictate_active {
                        palette.clay.opacity(0.35)
                    } else if focused {
                        palette.outline_strong
                    } else {
                        palette.outline
                    })
                    .shadow_md()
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
                    .when(has_staged, |bar| {
                        bar.child(
                            div()
                                .px(u(6.))
                                .pt(u(2.))
                                .child(staged_tray(staged, uploading, palette, cx)),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_end()
                            .gap(u(8.))
                            .child(attach_button(attach_menu_open, attachable, palette, cx))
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
                                                    .bordered(false)
                                                    .on_paste(move |item, window, cx| {
                                                        chats_for_paste.upgrade().is_some_and(
                                                            |chats| {
                                                                chats.update(cx, |this, cx| {
                                                                    this.handle_composer_paste(
                                                                        item, window, cx,
                                                                    )
                                                                })
                                                            },
                                                        )
                                                    }),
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
                                        dictate_elapsed,
                                        dictate_level,
                                        dictatable,
                                        palette,
                                        cx,
                                    ))
                                    .child(if running.is_some() {
                                        stop_button(stoppable, stopping, palette, cx)
                                            .into_any_element()
                                    } else {
                                        send_button(sendable, palette, cx).into_any_element()
                                    }),
                            ),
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
        if self.attachments.uploading(task_id).is_some() {
            return;
        }
        let has_staged = self.attachments.has_staged(task_id);
        // Offline, text and attachments stay in the composer until Renoa is back.
        if (text.is_empty() && !has_staged) || !self.linked {
            return;
        }
        self.close_attach_menu(cx);
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        if has_staged {
            let files = self.take_staged_attachments(task_id);
            self.composer
                .update(cx, |composer, cx| composer.set_value("", window, cx));
            self.send_with_attachments(task_id, text, files, steer, window, cx);
            return;
        }
        let _ = self.commands.send(Command::Send {
            task_id,
            text,
            context: None,
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
