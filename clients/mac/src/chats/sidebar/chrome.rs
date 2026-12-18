//! Sidebar navigation chrome: the compact ⌘K search pill, collapsed reopen
//! button, and an offline indicator shown only while disconnected.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    assets::IconName, div, ease_out_quint,
};

use super::SLIDE;
use crate::{
    chats::{Chats, keys},
    glass,
    theme::{Palette, u},
};

/// How far from the window's left edge the expand button sits: past macOS's
/// traffic lights there, at the edge elsewhere.
#[cfg(target_os = "macos")]
const REOPEN_LEFT: f32 = 82.;
#[cfg(not(target_os = "macos"))]
const REOPEN_LEFT: f32 = 10.;

impl Chats {
    /// Floating expand button, beside macOS's traffic lights, while the sidebar is collapsed.
    pub(in crate::chats) fn reopen_sidebar(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = glass::panel(div(), 9., palette)
            .id("toggle-sidebar")
            .absolute()
            .top(u(9.))
            .left(u(REOPEN_LEFT))
            .size(u(28.))
            .shadow_xs()
            .flex()
            .items_center()
            .justify_center()
            .text_color(palette.secondary)
            .cursor_pointer()
            .hover(|button| {
                button
                    .border_color(glass::rim_strong(palette))
                    .text_color(palette.text)
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)))
            .child(IconName::PanelLeftOpen)
            .test_support();
        button.with_animation(
            ("reopen-sidebar", self.sidebar_toggled),
            Animation::new(SLIDE).with_easing(ease_out_quint()),
            |button, t| button.opacity(t),
        )
    }

    /// Compact ⌘K search pill at the top of the sidebar.
    pub(super) fn jump_button(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("jump")
            .mb(u(8.))
            .h(u(32.))
            .px(u(10.))
            .rounded(u(10.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.outline)
            .shadow_2xs()
            .flex()
            .items_center()
            .gap(u(8.))
            .text_size(u(12.5))
            .text_color(palette.secondary)
            .cursor_pointer()
            .hover(|button| {
                button
                    .border_color(palette.outline_strong)
                    .text_color(palette.text)
            })
            .on_click(cx.listener(|this, _, window, cx| this.open_jump(window, cx)))
            .child(IconName::Search)
            .child(div().flex_1().child("Search"))
            .child(
                div()
                    .px(u(5.5))
                    .py(u(1.5))
                    .rounded(u(5.))
                    .bg(palette.group)
                    .border_1()
                    .border_color(palette.outline)
                    .text_size(u(10.))
                    .child(keys::shown("⌘K")),
            )
    }

    /// Quiet offline strip shown above the footer tabs only while reconnecting.
    pub(super) fn offline_strip(&self, palette: Palette) -> impl IntoElement + use<> {
        div()
            .px(u(12.))
            .py(u(6.))
            .flex()
            .items_center()
            .gap(u(6.))
            .border_t_1()
            .border_color(glass::rim(palette))
            .text_size(u(11.))
            .text_color(palette.attention)
            .child(div().size(u(6.)).rounded_full().bg(palette.attention))
            .child("Reconnecting…")
    }
}

const _: Duration = SLIDE;
