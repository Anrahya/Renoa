//! Free-roaming Living Renoa Presence floating natively across Home and Chat:
//! walks across the full width of the screen, perches on the composer box like
//! a balcony while tracking your typing, points at fresh replies & pending asks,
//! conjures an opening 3D origami MCP box with the live service logo during tool
//! calls, shifts outfits automatically, and reacts to direct pokes & drags.

mod motion;
#[cfg(test)]
mod tests;
mod wardrobe;

pub(super) use motion::Presence;

use std::time::{Duration, Instant};

use chrono::{Local, Timelike as _};

use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use motion::{ActiveToolProp, PresenceInput};

use super::Chats;
use crate::{
    chat::{Transcript, WorkStep},
    face::{
        Mood,
        stage::{self, StageFx},
    },
    theme::{Palette, u},
};

const FRAME_STEP: Duration = Duration::from_millis(16);
const HOME_FIG_W: f32 = 198.;
const HOME_FIG_H: f32 = 324.;
const CHAT_FIG_W: f32 = 148.;
const CHAT_FIG_H: f32 = 242.;

impl Chats {
    /// Starts the 60 fps autonomous presence ticker once when a local Renoa
    /// Stage Pack is installed and visible.
    pub(super) fn ensure_presence_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.presence.visible || self.presence.ticker.is_some() || stage::stage_pack().is_none()
        {
            return;
        }
        self.presence.last_tick = Instant::now();
        self.presence.ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME_STEP).await;
                let keep_going = this.update_in(cx, |this, _window, cx| {
                    if !this.presence.visible {
                        this.presence.ticker = None;
                        return false;
                    }
                    let Some(pack) = stage::stage_pack() else {
                        this.presence.ticker = None;
                        return false;
                    };
                    let now = Instant::now();
                    let dt = now.duration_since(this.presence.last_tick).as_secs_f32();
                    this.presence.last_tick = now;
                    let input = this.presence_input(cx);
                    this.presence.step(dt, &input, Some(&pack));
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub(super) fn toggle_presence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.presence.toggle_visible();
        if self.presence.visible {
            self.ensure_presence_ticker(window, cx);
        }
        cx.notify();
    }

    pub(super) fn on_presence_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = window.viewport_size();
        let side_w = if self.sidebar_open { 224. } else { 0. };
        let main_w = f32::from(viewport.width) - side_w;
        let main_h = f32::from(viewport.height);
        if self.presence.on_mouse_move(event, main_w, main_h) {
            cx.notify();
        }
    }

    pub(super) fn on_presence_mouse_up(&mut self, cx: &mut Context<Self>) {
        let pack = stage::stage_pack();
        if self.presence.on_mouse_up(pack.as_deref()) {
            cx.notify();
        }
    }

    fn presence_input(&self, cx: &App) -> PresenceInput {
        let transcript = self.transcript();
        let working = !self.on_home && transcript.is_some_and(Transcript::working);
        let speaking = !self.on_home && transcript.is_some_and(Transcript::speaking);
        let typed_chars = if self.on_home {
            self.home_composer.read(cx).value().trim().chars().count()
        } else {
            self.composer.read(cx).value().trim().chars().count()
        };
        let dictating = self.dictation.active();
        let mood = if speaking {
            Mood::Talking
        } else if working {
            Mood::Working
        } else if typed_chars > 0 || dictating {
            Mood::Listening
        } else {
            Mood::Resting
        };
        let has_asks = self.home.read(cx).needing_you().unwrap_or(0) > 0;
        let doing = transcript.and_then(|t| t.doing().map(str::to_owned));
        let active_tool = working
            .then(|| transcript.map(Transcript::live_steps))
            .flatten()
            .and_then(|steps| extract_active_tool(&steps));
        PresenceInput {
            on_home: self.on_home,
            has_asks,
            typed_chars,
            mood,
            working,
            dictating,
            voice_level: self.dictation.smooth_level(),
            doing,
            active_tool,
            hour: Local::now().hour(),
        }
    }

    /// Renders Renoa floating transparently over Home or Chat — automatic
    /// wardrobe, zero manual pose or color controls, live origami MCP box
    /// conjured during tool calls, and directional pointer cue at fresh texts.
    pub(super) fn presence_layer(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.presence.visible
            || self.on_library
            || self.sheet.is_some()
            || self.jumping.is_some()
        {
            return None;
        }
        let pack = stage::stage_pack()?;
        let input = self.presence_input(cx);
        let clip = self.presence.resolved_clip(&input);
        let preferred_outfit = self.presence.auto_outfit_id(&input, clip);
        let (outfit, clip_path) = pack.resolve_clip(preferred_outfit, clip);
        let clip_path = clip_path.clone();
        let accent = outfit.accent();

        let (fig_w, fig_h) = if self.on_home {
            (HOME_FIG_W, HOME_FIG_H)
        } else {
            (CHAT_FIG_W, CHAT_FIG_H)
        };

        let viewport = window.viewport_size();
        let side_w = if self.sidebar_open { 224. } else { 0. };
        let main_w = (f32::from(viewport.width) - side_w).max(360.);
        let center_x = self.presence.x_frac * main_w;
        let left_px = (center_x - fig_w * 0.5).clamp(8., (main_w - fig_w - 8.).max(8.));

        let anim_t = self.presence.anim_time();
        let walking_dir = self.presence.walking_dir();
        let stride_bounce = if walking_dir != 0 {
            (anim_t * 9.5).sin().abs() * 6.5
        } else {
            0.
        };
        let drag_lift = if self.presence.dragging && self.presence.dragged_far {
            8.
        } else {
            0.
        };
        let total_lift = self.presence.hop_y + stride_bounce + drag_lift;
        let bottom_px = self.presence.bottom_px + total_lift;
        let pointing = self.presence.is_pointing(&input);

        let bubble_text: Option<SharedString> = self
            .presence
            .quip
            .as_ref()
            .map(|(text, _)| text.clone())
            .or_else(|| {
                (input.on_home && input.has_asks && pointing)
                    .then(|| SharedString::from("← Need your call here!"))
            })
            .or_else(|| {
                (input.working && self.presence.active_mcp.is_none())
                    .then(|| input.doing.clone().map(SharedString::from))
                    .flatten()
            });

        let fx = StageFx {
            elapsed: anim_t,
            voice_level: input.voice_level,
            listening: input.dictating,
            working: input.working,
            burst: self.presence.burst,
            lift: total_lift,
            walking_dir,
            pointing_left: if pointing { 1.0 } else { 0.0 },
            on_balcony: self.presence.on_balcony(&input),
        };

        let mcp_box = self.presence.active_mcp.as_ref().and_then(|tool| {
            (self.presence.mcp_box_open > 0.02).then(|| {
                let on_left = self.presence.x_frac > 0.42;
                let prop = stage::mcp_box_prop(
                    &tool.key,
                    &tool.label,
                    self.presence.mcp_box_open,
                    anim_t,
                    accent,
                    palette,
                );
                let holder = div().absolute().bottom(u(fig_h * 0.24));
                if on_left {
                    holder.left(u(-88.)).child(prop)
                } else {
                    holder.right(u(-88.)).child(prop)
                }
            })
        });

        let show_reset =
            self.presence.hovered && !self.presence.dragging && self.presence.custom_pos.is_some();

        let wrapper = div()
            .id("renoa-presence")
            .test_support()
            .absolute()
            .left(px(left_px))
            .bottom(px(bottom_px))
            .w(u(fig_w))
            .h(u(fig_h))
            .on_hover(cx.listener(|this, hovering, _, cx| {
                this.presence.hovered = *hovering;
                cx.notify();
            }))
            .children(mcp_box)
            .child(
                div()
                    .id("renoa-figure")
                    .test_support()
                    .size_full()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.presence.on_mouse_down(event);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                            this.presence.reset_perch();
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(stage::stage_figure(
                        clip_path,
                        self.presence.clip_nonce,
                        accent,
                        fig_w,
                        fig_h,
                        fx,
                        palette,
                    )),
            )
            .when_some(bubble_text, |wrap, text| {
                wrap.child(
                    div()
                        .absolute()
                        .top(u(-32.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w(u(220.))
                                .px(u(11.))
                                .py(u(5.))
                                .rounded(u(12.))
                                .bg(palette.card.opacity(0.95))
                                .border_1()
                                .border_color(palette.outline_strong)
                                .shadow_sm()
                                .text_size(u(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text)
                                .truncate()
                                .child(text),
                        ),
                )
            })
            .when(show_reset, |wrap| {
                wrap.child(
                    div()
                        .id("presence-reset")
                        .absolute()
                        .bottom(u(4.))
                        .right(u(4.))
                        .px(u(8.))
                        .py(u(3.))
                        .rounded_full()
                        .bg(palette.card.opacity(0.92))
                        .border_1()
                        .border_color(palette.outline)
                        .text_size(u(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.secondary)
                        .cursor_pointer()
                        .hover(|b| b.text_color(palette.text))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.presence.reset_perch();
                            cx.notify();
                        }))
                        .child("Roam"),
                )
            });

        Some(wrapper.into_any_element())
    }
}

/// Extracts the currently active MCP/tool service from live work steps so
/// Renoa can conjure its branded origami MCP box (e.g., `Exa`, `Upstox`, `Gmail`).
fn extract_active_tool(steps: &[WorkStep]) -> Option<ActiveToolProp> {
    let step = steps
        .iter()
        .rev()
        .find(|s| s.is_running())
        .or_else(|| steps.iter().rev().find(|s| s.is_tool()))?;
    let key = step.icon_key().to_owned();
    let label = step
        .label
        .split(" · ")
        .next()
        .unwrap_or(&step.label)
        .trim()
        .to_owned();
    let label = if label.is_empty() {
        "Tool".to_owned()
    } else {
        label
    };
    Some(ActiveToolProp { key, label })
}
