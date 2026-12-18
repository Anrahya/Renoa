//! Warm Editorial UI widgets for chat attachments: composer `+` button,
//! floating Files/Folder popover, staged preview tray, and sent message chips.

use std::{collections::HashMap, sync::Arc};

use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, Image, InteractiveElement as _, IntoElement,
    MouseButton, ObjectFit, ParentElement as _, PathBuilder, PathStyle, SharedString,
    StatefulInteractiveElement as _, StrokeOptions, Styled as _, StyledImage as _,
    TestSupportExt as _, canvas, div, img, point, prelude::FluentBuilder as _,
};
use lyon_tessellation::{LineCap, LineJoin};
use renoa_protocol::Attachment;
use uuid::Uuid;

use crate::{
    attachments::PendingAttachment,
    chats::Chats,
    theme::{Palette, u},
};

/// Round `+` attach button at the left edge of the composer bar.
pub(in crate::chats) fn attach_button(
    menu_open: bool,
    enabled: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    let (fill, stroke) = if menu_open {
        (palette.clay.opacity(0.16), palette.clay)
    } else if enabled {
        (palette.chat_agent, palette.text)
    } else {
        (palette.chat_agent, palette.secondary.opacity(0.5))
    };
    div()
        .id("attach-btn")
        .size(u(32.))
        .flex_none()
        .rounded_full()
        .bg(fill)
        .when(menu_open, |btn| {
            btn.border_1().border_color(palette.clay.opacity(0.45))
        })
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |btn| {
            btn.cursor_pointer()
                .hover(|btn| btn.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, _, cx| {
                    this.toggle_attach_menu(cx);
                }))
        })
        .test_support()
        .child(plus_glyph(stroke))
}

/// Floating two-option popover anchored above the composer `+` button.
pub(in crate::chats) fn attach_menu(
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    div()
        .id("attach-menu")
        .absolute()
        .left(u(4.))
        .bottom(u(56.))
        .w(u(208.))
        .p(u(5.))
        .rounded(u(14.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline_strong)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(u(2.))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("attach-files")
                .px(u(10.))
                .py(u(8.))
                .rounded(u(9.))
                .flex()
                .items_center()
                .gap(u(9.))
                .cursor_pointer()
                .text_size(u(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .hover(|row| row.bg(palette.hover))
                .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, window, cx| {
                    this.pick_files(window, cx);
                }))
                .test_support()
                .child(file_glyph(palette.secondary))
                .child("Attach files…"),
        )
        .child(
            div()
                .id("attach-folder")
                .px(u(10.))
                .py(u(8.))
                .rounded(u(9.))
                .flex()
                .items_center()
                .gap(u(9.))
                .cursor_pointer()
                .text_size(u(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .hover(|row| row.bg(palette.hover))
                .on_click(cx.listener(|this: &mut Chats, _: &ClickEvent, window, cx| {
                    this.pick_folder(window, cx);
                }))
                .test_support()
                .child(folder_glyph(palette.secondary))
                .child("Attach folder…"),
        )
        .child(
            div()
                .px(u(10.))
                .pt(u(4.))
                .pb(u(3.))
                .border_t_1()
                .border_color(palette.divider)
                .text_size(u(10.5))
                .text_color(palette.secondary)
                .child("Drop files or paste screenshots"),
        )
}

/// Staged attachment chips rendered inside the composer bar above the textarea.
pub(in crate::chats) fn staged_tray(
    files: &[PendingAttachment],
    locked: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> impl IntoElement + use<> {
    div()
        .id("staged-attachments")
        .test_support()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(8.))
        .pb(u(6.))
        .children(
            files
                .iter()
                .enumerate()
                .map(|(index, file)| staged_tile(index, file, locked, palette, cx)),
        )
}

fn staged_tile(
    index: usize,
    file: &PendingAttachment,
    locked: bool,
    palette: Palette,
    cx: &Context<Chats>,
) -> AnyElement {
    let remove_btn = (!locked).then(|| {
        div()
            .id(("remove-attachment", index))
            .size(u(18.))
            .rounded_full()
            .bg(palette.surface_raised)
            .border_1()
            .border_color(palette.outline_strong)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|btn| btn.bg(palette.danger.opacity(0.18)))
            .on_click(cx.listener(move |this: &mut Chats, _: &ClickEvent, _, cx| {
                this.remove_attachment(index, cx);
            }))
            .test_support()
            .child(close_glyph(palette.text))
    });

    if let Some(preview) = &file.preview {
        return div()
            .relative()
            .size(u(54.))
            .flex_none()
            .child(
                div()
                    .size_full()
                    .rounded(u(11.))
                    .overflow_hidden()
                    .bg(palette.chat_agent)
                    .border_1()
                    .border_color(palette.outline)
                    .child(
                        img(Arc::clone(preview))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
            )
            .when_some(remove_btn, |tile, btn| {
                tile.child(div().absolute().top(u(-5.)).right(u(-5.)).child(btn))
            })
            .into_any_element();
    }

    let glyph = if file.is_archive() {
        folder_glyph(palette.clay).into_any_element()
    } else if file.is_image() {
        photo_glyph(palette.clay).into_any_element()
    } else {
        file_glyph(palette.secondary).into_any_element()
    };

    div()
        .max_w(u(224.))
        .px(u(10.))
        .py(u(6.5))
        .rounded(u(11.))
        .bg(palette.chat_agent)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .items_center()
        .gap(u(8.))
        .child(div().flex_none().child(glyph))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(u(12.))
                        .line_height(u(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(file.name.clone())),
                )
                .child(
                    div()
                        .text_size(u(10.5))
                        .line_height(u(14.))
                        .text_color(palette.secondary)
                        .child(SharedString::from(file.caption())),
                ),
        )
        .when_some(remove_btn, |pill, btn| {
            pill.child(div().flex_none().child(btn))
        })
        .into_any_element()
}

/// Sent attachments displayed above the owner's message text in the conversation.
pub(in crate::chats) fn sent_attachments(
    row_index: usize,
    attachments: &[Attachment],
    previews: &HashMap<Uuid, Arc<Image>>,
    palette: Palette,
) -> impl IntoElement + use<> {
    div()
        .id(("owner-attachments", row_index))
        .test_support()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(u(6.))
        .children(attachments.iter().map(|attachment| {
            if let Some(preview) = previews.get(&attachment.upload_id()) {
                return div()
                    .w(u(156.))
                    .h(u(104.))
                    .rounded(u(14.))
                    .overflow_hidden()
                    .bg(palette.card)
                    .border_1()
                    .border_color(palette.outline)
                    .shadow_2xs()
                    .child(
                        img(Arc::clone(preview))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                    .into_any_element();
            }
            let glyph = if attachment.mime_type().starts_with("image/") {
                photo_glyph(palette.clay).into_any_element()
            } else if attachment.mime_type() == "application/x-tar"
                || attachment.name().ends_with(".tar")
            {
                folder_glyph(palette.clay).into_any_element()
            } else {
                file_glyph(palette.secondary).into_any_element()
            };
            div()
                .max_w(u(240.))
                .px(u(11.))
                .py(u(7.))
                .rounded(u(12.))
                .bg(palette.card)
                .border_1()
                .border_color(palette.outline)
                .shadow_2xs()
                .flex()
                .items_center()
                .gap(u(7.))
                .child(div().flex_none().child(glyph))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(u(12.5))
                        .line_height(u(17.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(attachment.name().to_owned())),
                )
                .into_any_element()
        }))
}

fn stroke_style(width: f32, rem: gpui_kit::Pixels) -> StrokeOptions {
    StrokeOptions {
        line_width: f32::from(u(width).to_pixels(rem)),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

fn plus_glyph(color: Hsla) -> impl IntoElement {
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
            let mut path =
                PathBuilder::fill().with_style(PathStyle::Stroke(stroke_style(1.8, rem)));
            path.move_to(at(7.0, 2.6));
            path.line_to(at(7.0, 11.4));
            path.move_to(at(2.6, 7.0));
            path.line_to(at(11.4, 7.0));
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size(u(14.))
}

fn close_glyph(color: Hsla) -> impl IntoElement {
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
            let mut path =
                PathBuilder::fill().with_style(PathStyle::Stroke(stroke_style(1.55, rem)));
            path.move_to(at(2.5, 2.5));
            path.line_to(at(7.5, 7.5));
            path.move_to(at(7.5, 2.5));
            path.line_to(at(2.5, 7.5));
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size(u(10.))
}

fn file_glyph(color: Hsla) -> impl IntoElement {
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
            let mut path =
                PathBuilder::fill().with_style(PathStyle::Stroke(stroke_style(1.4, rem)));
            path.move_to(at(3.5, 1.8));
            path.line_to(at(8.3, 1.8));
            path.line_to(at(11.5, 5.0));
            path.line_to(at(11.5, 12.2));
            path.line_to(at(3.5, 12.2));
            path.line_to(at(3.5, 1.8));
            path.move_to(at(8.1, 1.8));
            path.line_to(at(8.1, 5.2));
            path.line_to(at(11.5, 5.2));
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size(u(14.))
}

fn folder_glyph(color: Hsla) -> impl IntoElement {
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
            let mut path =
                PathBuilder::fill().with_style(PathStyle::Stroke(stroke_style(1.4, rem)));
            path.move_to(at(1.8, 3.2));
            path.line_to(at(5.6, 3.2));
            path.line_to(at(7.0, 4.7));
            path.line_to(at(12.2, 4.7));
            path.line_to(at(12.2, 11.4));
            path.line_to(at(1.8, 11.4));
            path.line_to(at(1.8, 3.2));
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size(u(14.))
}

fn photo_glyph(color: Hsla) -> impl IntoElement {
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
            let mut path =
                PathBuilder::fill().with_style(PathStyle::Stroke(stroke_style(1.4, rem)));
            path.move_to(at(2.0, 2.6));
            path.line_to(at(12.0, 2.6));
            path.line_to(at(12.0, 11.4));
            path.line_to(at(2.0, 11.4));
            path.line_to(at(2.0, 2.6));
            path.move_to(at(2.4, 9.8));
            path.line_to(at(5.4, 6.8));
            path.line_to(at(7.8, 9.0));
            path.line_to(at(9.6, 7.4));
            path.line_to(at(11.6, 9.8));
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size(u(14.))
}
