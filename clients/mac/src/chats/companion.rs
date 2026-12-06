//! Toggleable right-side Companion / Live Stage panel for the open chat.
//! Tracks cursor gaze across the window, reacts to pokes, follows live chat
//! states automatically, and lets the owner preview Live Voice states directly.

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseMoveEvent, ParentElement as _, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _,
};

use super::Chats;
use crate::{
    chat::{Transcript, app_chat_task_id},
    face::{self, Face, Mood, Rig, rig::gaze_from_delta},
    theme::{Palette, u},
};

/// Width of the right-hand Companion Stage panel in logical units.
const STAGE_WIDTH: f32 = 264.;

/// Avatar canvas side length on the Companion Stage.
const STAGE_FACE: f32 = 188.;

/// Approximate vertical centre of the stage avatar from the window top.
const STAGE_FACE_CENTER_Y: f32 = 196.;

/// Tick interval (~60 fps) while the Companion Stage is open.
const FRAME_STEP: Duration = Duration::from_millis(16);

/// Whether the Companion Stage follows live chat state or previews a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum StageMode {
    #[default]
    Auto,
    Preview(Mood),
}

/// Interactive state for the Companion Stage panel owned by [`Chats`].
pub(super) struct Companion {
    open: bool,
    mode: StageMode,
    rig: Rig,
    cursor: Option<Point<Pixels>>,
    last_tick: Instant,
    ticker: Option<Task<()>>,
}

impl Default for Companion {
    fn default() -> Self {
        Self {
            open: false,
            mode: StageMode::Auto,
            rig: Rig::new(),
            cursor: None,
            last_tick: Instant::now(),
            ticker: None,
        }
    }
}

impl Companion {
    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn on_mouse_move(&mut self, event: &MouseMoveEvent) {
        if self.open {
            self.cursor = Some(event.position);
        }
    }

    pub(super) fn poke(&mut self) {
        self.rig.poke();
    }

    pub(super) fn set_mode(&mut self, mode: StageMode) {
        self.mode = mode;
    }

    /// Resolves the live mood for the stage from real chat state unless a
    /// preview mood is pinned.
    pub(super) fn resolved_mood(&self, working: bool, speaking: bool, typing: bool) -> Mood {
        match self.mode {
            StageMode::Preview(mood) => mood,
            StageMode::Auto => {
                if speaking {
                    Mood::Talking
                } else if working {
                    Mood::Working
                } else if typing {
                    Mood::Listening
                } else {
                    Mood::Resting
                }
            }
        }
    }

    fn advance(&mut self, window: &Window, mood: Mood) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let target_gaze = self.cursor.map(|cursor| {
            let viewport = window.viewport_size();
            let center_x = f32::from(viewport.width) - STAGE_WIDTH * 0.5;
            let dx = f32::from(cursor.x) - center_x;
            let dy = f32::from(cursor.y) - STAGE_FACE_CENTER_Y;
            gaze_from_delta(dx, dy, 220.)
        });
        self.rig.step(dt, target_gaze, mood, None);
    }
}

impl Chats {
    /// Opens or collapses the right-side Companion Stage, starting or dropping
    /// its 60 fps rig loop so collapsed sessions cost zero background frames.
    pub(super) fn toggle_companion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.companion.open = !self.companion.open;
        if self.companion.open {
            self.companion.last_tick = Instant::now();
            self.companion.ticker = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(FRAME_STEP).await;
                    let keep_going = this.update_in(cx, |this, window, cx| {
                        if !this.companion.open {
                            return false;
                        }
                        let mood = this.companion_mood(cx);
                        this.companion.advance(window, mood);
                        cx.notify();
                        true
                    });
                    if !matches!(keep_going, Ok(true)) {
                        return;
                    }
                }
            }));
        } else {
            self.companion.ticker = None;
            self.companion.cursor = None;
        }
        cx.notify();
    }

    pub(super) fn companion_mood(&self, cx: &App) -> Mood {
        let transcript = self.transcript();
        let working = transcript.is_some_and(Transcript::working);
        let speaking = transcript.is_some_and(Transcript::speaking);
        let typing = !self.composer.read(cx).value().trim().is_empty() || self.dictation.active();
        self.companion.resolved_mood(working, speaking, typing)
    }

    /// Renders the right-hand Companion Stage when open on a chat.
    pub(super) fn companion_pane(
        &self,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.companion.open || !self.on_chat() {
            return None;
        }
        let chosen = self.chosen.as_ref()?;
        let task_id = self.chosen_task()?;
        let listed = self
            .agents
            .iter()
            .find(|agent| app_chat_task_id(agent.node_id, agent.target.as_str()) == task_id);
        let (look, primary) = listed.map_or((None, false), |agent| self.face(agent));
        let purpose = self.purposes.get(&task_id).cloned();
        let doing = self
            .transcript()
            .and_then(|transcript| transcript.doing().map(SharedString::from));
        let mood = self.companion_mood(cx);
        let blinking = self.blinking(task_id);
        let pose = self.companion.rig.pose();
        let active_mode = self.companion.mode;

        let status_text: SharedString = match (mood, doing) {
            (Mood::Working, Some(activity)) => activity,
            _ => SharedString::from(mood.label()),
        };

        let mode_button = |id: &'static str, label: &'static str, target: StageMode| {
            let selected = active_mode == target;
            div()
                .id(id)
                .test_support()
                .px(u(8.))
                .py(u(4.))
                .rounded_full()
                .text_size(u(11.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .cursor_pointer()
                .border_1()
                .border_color(if selected {
                    palette.outline_strong
                } else {
                    palette.outline
                })
                .bg(if selected {
                    palette.selected
                } else {
                    palette.card
                })
                .text_color(if selected {
                    palette.text
                } else {
                    palette.secondary
                })
                .hover(|btn| btn.bg(palette.hover).text_color(palette.text))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.companion.set_mode(target);
                    cx.notify();
                }))
                .child(label)
        };

        let panel = div()
            .id("companion-stage")
            .test_support()
            .w(u(STAGE_WIDTH))
            .flex_none()
            .h_full()
            .bg(palette.sidebar)
            .border_l_1()
            .border_color(palette.divider)
            .px(u(18.))
            .py(u(16.))
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(u(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(u(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(chosen.name.clone()),
                            )
                            .when(primary, |row| {
                                row.child(face::star(10.5, palette.attention))
                            }),
                    )
                    .child(
                        div()
                            .id("companion-close")
                            .test_support()
                            .px(u(7.))
                            .py(u(2.))
                            .rounded(u(6.))
                            .text_size(u(13.))
                            .text_color(palette.secondary)
                            .cursor_pointer()
                            .hover(|btn| btn.bg(palette.hover).text_color(palette.text))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.toggle_companion(window, cx);
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .id("companion-avatar")
                    .test_support()
                    .mx_auto()
                    .p(u(10.))
                    .rounded(u(28.))
                    .bg(palette.card)
                    .border_1()
                    .border_color(palette.outline)
                    .shadow_xs()
                    .cursor_pointer()
                    .hover(|card| card.border_color(palette.outline_strong))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.companion.poke();
                        cx.notify();
                    }))
                    .child(
                        Face::new(look, primary, palette, u(STAGE_FACE))
                            .mood(mood)
                            .blinking(blinking)
                            .pose(pose),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(6.))
                    .child(
                        div()
                            .px(u(10.))
                            .py(u(3.))
                            .rounded_full()
                            .bg(if mood == Mood::Talking {
                                palette.attention_wash
                            } else {
                                palette.card
                            })
                            .border_1()
                            .border_color(if mood == Mood::Talking {
                                palette.attention_border
                            } else {
                                palette.outline
                            })
                            .text_size(u(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if mood == Mood::Talking {
                                palette.attention
                            } else {
                                palette.text_soft
                            })
                            .max_w_full()
                            .truncate()
                            .child(status_text),
                    )
                    .when_some(purpose, |col, purpose| {
                        col.child(
                            div()
                                .text_size(u(12.))
                                .text_color(palette.secondary)
                                .line_height(u(17.))
                                .text_center()
                                .child(purpose),
                        )
                    }),
            )
            .child(
                div()
                    .mt_auto()
                    .pt(u(12.))
                    .border_t_1()
                    .border_color(palette.divider)
                    .flex()
                    .flex_col()
                    .gap(u(8.))
                    .child(
                        div()
                            .text_size(u(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.secondary)
                            .child("Voice & Mood Preview"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(u(6.))
                            .child(mode_button("stage-auto", "Auto", StageMode::Auto))
                            .child(mode_button(
                                "stage-listen",
                                "Listen",
                                StageMode::Preview(Mood::Listening),
                            ))
                            .child(mode_button(
                                "stage-think",
                                "Think",
                                StageMode::Preview(Mood::Working),
                            ))
                            .child(mode_button(
                                "stage-talk",
                                "Talk",
                                StageMode::Preview(Mood::Talking),
                            )),
                    )
                    .child(
                        div()
                            .text_size(u(11.))
                            .text_color(palette.secondary)
                            .child("Move cursor to track gaze · Click avatar to poke"),
                    ),
            );

        Some(panel.into_any_element())
    }
}
