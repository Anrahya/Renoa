//! Round action buttons on the right side of the chat composer: voice dictation,
//! stop active turn, and send message.

use gpui_kit::{
    ClickEvent, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    PathBuilder, PathStyle, StatefulInteractiveElement as _, StrokeOptions, Styled as _,
    TestSupportExt as _, canvas, div, point, prelude::FluentBuilder as _,
};
use lyon_tessellation::{LineCap, LineJoin};

use crate::{
    chats::{
        Chats,
        dictate::{DictatePhase, paint_voice_button_ripple, paint_voice_glyph},
    },
    theme::{Palette, u},
};

/// The round stop button that replaces Send while a turn is running.
pub(super) fn stop_button(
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

/// The round voice button beside Send for live Vertex dictation (`⌘D` / `Ctrl+D`).
pub(super) fn mic_button(
    phase: DictatePhase,
    elapsed: f32,
    level: f32,
    enabled: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    let active = phase != DictatePhase::Idle;
    let listening = phase == DictatePhase::Listening;
    let (fill, glyph_color) = if listening {
        (palette.clay, palette.background)
    } else if active {
        (palette.clay.opacity(0.68), palette.background)
    } else if enabled {
        (palette.chat_agent, palette.text)
    } else {
        (palette.chat_agent, palette.secondary.opacity(0.55))
    };
    div()
        .relative()
        .size(u(32.))
        .flex_none()
        .when(listening, |wrap| {
            wrap.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_voice_button_ripple(bounds, elapsed, level, palette, window);
                    },
                )
                .absolute()
                .inset(u(-8.)),
            )
        })
        .child(
            div()
                .id("dictate")
                .size(u(32.))
                .rounded_full()
                .bg(fill)
                .when(listening, |button| {
                    button
                        .border_1()
                        .border_color(palette.ochre.opacity(0.45 + level.clamp(0.0, 1.0) * 0.35))
                })
                .flex()
                .items_center()
                .justify_center()
                .when(enabled || active, |button| {
                    button
                        .cursor_pointer()
                        .hover(|button| button.opacity(0.86))
                        .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, window, cx| {
                            this.toggle_dictation(window, cx);
                        }))
                })
                .test_support()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            paint_voice_glyph(bounds, phase, elapsed, level, glyph_color, window);
                        },
                    )
                    .size(u(16.)),
                ),
        )
}

/// The round send button: ink when there is something to send, muted when not.
pub(super) fn send_button(
    sendable: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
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
pub(in crate::chats) fn send_arrow(arrow: Hsla) -> impl IntoElement {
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
