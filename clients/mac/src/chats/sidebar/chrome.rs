//! Sidebar navigation chrome: the ⌘K command bar, collapsed reopen button,
//! and the live connection + connected-apps status strip.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, Context, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    assets::IconName, div, ease_out_quint, prelude::FluentBuilder as _,
};

use super::SLIDE;
use crate::{
    chats::{Chats, keys},
    glass, icons,
    sheets::Page,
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

    /// The sidebar's top: the ⌘K command bar as a Liquid Glass pill.
    pub(super) fn jump_button(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        glass::panel(div(), 10., palette)
            .id("jump")
            .mx(u(2.))
            .mb(u(8.))
            .h(u(34.))
            .px(u(10.))
            .flex()
            .items_center()
            .gap(u(8.))
            .shadow_2xs()
            .text_color(palette.secondary)
            .cursor_pointer()
            .hover(|button| {
                button
                    .border_color(glass::rim_strong(palette))
                    .text_color(palette.text)
            })
            .on_click(cx.listener(|this, _, window, cx| this.open_jump(window, cx)))
            .child(IconName::Search)
            .child(div().flex_1().child("Jump to…"))
            .child(
                div()
                    .px(u(6.))
                    .py(u(1.5))
                    .rounded(u(6.))
                    .bg(palette.chat_agent)
                    .border_1()
                    .border_color(glass::rim(palette))
                    .text_size(u(10.))
                    .child(keys::shown("⌘K")),
            )
    }

    /// Slim live connection & connected-apps indicator right above the sheet tabs.
    pub(super) fn status_strip(
        &self,
        app_count: usize,
        online_color: Hsla,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let dot_color = if self.linked {
            online_color
        } else {
            palette.attention
        };
        let status_label = if self.linked {
            "Connected"
        } else {
            "Reconnecting…"
        };
        div()
            .px(u(12.))
            .py(u(7.))
            .flex()
            .items_center()
            .justify_between()
            .gap(u(8.))
            .border_t_1()
            .border_color(glass::rim(palette))
            .child(
                div()
                    .id("sidebar-status")
                    .flex()
                    .items_center()
                    .gap(u(6.))
                    .text_size(u(11.))
                    .text_color(palette.secondary)
                    .child(div().size(u(6.5)).rounded_full().bg(dot_color))
                    .child(status_label)
                    .test_support(),
            )
            .when(app_count > 0, |strip| {
                let apps_label = if app_count == 1 {
                    "1 app".to_owned()
                } else {
                    format!("{app_count} apps")
                };
                strip.child(
                    glass::panel(div(), 999., palette)
                        .id("sidebar-apps")
                        .px(u(8.))
                        .py(u(2.5))
                        .flex()
                        .items_center()
                        .gap(u(4.))
                        .text_size(u(10.5))
                        .text_color(palette.secondary)
                        .cursor_pointer()
                        .hover(|pill| {
                            pill.border_color(glass::rim_strong(palette))
                                .text_color(palette.text)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_sheet(Page::Apps, window, cx)
                        }))
                        .child(icons::svg(IconName::PlugZap, 10.5, palette.cobalt))
                        .child(apps_label)
                        .test_support(),
                )
            })
    }
}

const _: Duration = SLIDE;
