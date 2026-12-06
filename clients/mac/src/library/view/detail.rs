//! Right-hand board detail pane inside Library: header, attribution tags,
//! direct owner actions (Pin / Archive / 2-step Delete), and scrollable block stack.

use chrono::Local;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    assets::IconName,
    component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle},
    div,
    prelude::FluentBuilder as _,
};

use super::DETAIL_MAX_WIDTH;
use crate::{
    icons,
    library::{
        Library, blocks,
        model::{BoardKind, LibraryItem, Tone, UpdatedBy},
    },
    sheets::{Loaded, pill},
    stamp,
    theme::{Palette, u},
};

pub(super) fn render_detail(
    lib: &mut Library,
    palette: Palette,
    window: &mut Window,
    cx: &mut Context<Library>,
) -> AnyElement {
    let notice = lib.notice.clone();
    let has_selection = lib.selected_slug.is_some();

    let content: AnyElement = if !has_selection {
        let is_empty = matches!(&lib.list, Loaded::Ready(items) if items.is_empty());
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px(u(32.))
            .child(
                Empty::new().header(
                    EmptyHeader::new()
                        .media(EmptyMedia::new().child(icons::svg(
                            IconName::Library,
                            24.,
                            palette.secondary,
                        )))
                        .title(EmptyTitle::new().child(if is_empty {
                            "Your Library is empty"
                        } else {
                            "Select a board"
                        }))
                        .description(EmptyDescription::new().child(if is_empty {
                            "Ask Renoa to save a shopping list, recipe board, tracker, or research brief — it will stay organized and editable here."
                        } else {
                            "Choose a board from the left to inspect or update it directly."
                        })),
                ),
            )
            .into_any_element()
    } else {
        match lib.board.clone() {
            Loaded::Waiting => div()
                .w_full()
                .max_w(u(DETAIL_MAX_WIDTH))
                .px(u(32.))
                .pt(u(36.))
                .text_size(u(13.))
                .text_color(palette.secondary)
                .child("Opening board…")
                .into_any_element(),
            Loaded::Unread => {
                let slug = lib.selected_slug.clone();
                div()
                    .w_full()
                    .max_w(u(DETAIL_MAX_WIDTH))
                    .px(u(32.))
                    .pt(u(36.))
                    .flex()
                    .flex_col()
                    .gap(u(10.))
                    .child(
                        div()
                            .text_size(u(13.))
                            .text_color(palette.secondary)
                            .child("Couldn't open that board."),
                    )
                    .when_some(slug, |col, slug| {
                        col.child(
                            pill("lib-retry-board", "Try again", false, palette).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.open_board(slug.clone(), cx)
                                }),
                            ),
                        )
                    })
                    .into_any_element()
            }
            Loaded::Ready(item) => render_board(lib, &item, palette, window, cx),
        }
    };

    div()
        .id("library-detail")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .when_some(notice, |col, text| {
            col.child(
                div()
                    .w_full()
                    .max_w(u(DETAIL_MAX_WIDTH))
                    .px(u(32.))
                    .pt(u(16.))
                    .child(
                        div()
                            .px(u(12.))
                            .py(u(8.))
                            .rounded(u(10.))
                            .bg(palette.attention.opacity(0.12))
                            .border_1()
                            .border_color(palette.attention.opacity(0.3))
                            .text_size(u(12.))
                            .text_color(palette.attention)
                            .child(text),
                    ),
            )
        })
        .child(content)
        .into_any_element()
}

fn render_board(
    lib: &mut Library,
    item: &LibraryItem,
    palette: Palette,
    window: &mut Window,
    cx: &mut Context<Library>,
) -> AnyElement {
    let now = Local::now();
    let updated_time = stamp::long(item.updated_at_ms, &now);
    let editor_label = match item.updated_by {
        UpdatedBy::Owner => "Edited by you".to_owned(),
        UpdatedBy::Agent => match lib.author_name(item.agent_id.as_deref()) {
            Some(name) => format!("Updated by {name}"),
            None => "Updated by Renoa".to_owned(),
        },
    };
    let armed_delete = lib
        .confirm_delete
        .as_ref()
        .is_some_and(|(slug, _)| slug == &item.slug);
    let pinned = item.pinned;
    let archived = item.archived;
    let linked = lib.linked;

    let mut rendered_blocks = Vec::with_capacity(item.blocks.len());
    for (idx, block) in item.blocks.iter().enumerate() {
        rendered_blocks.push(blocks::render_block(
            lib, &item.slug, idx, block, palette, window, cx,
        ));
    }

    let actions = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(u(6.))
        .when(!archived, |row| {
            row.child(action_button(
                "lib-pin-btn",
                if pinned {
                    IconName::PinOff
                } else {
                    IconName::Pin
                },
                if pinned { "Unpin" } else { "Pin" },
                false,
                linked,
                palette,
                cx.listener(move |this, _, _, cx| this.set_pinned(!pinned, cx)),
            ))
        })
        .child(action_button(
            "lib-archive-btn",
            if archived {
                IconName::ArchiveRestore
            } else {
                IconName::Archive
            },
            if archived { "Restore" } else { "Archive" },
            false,
            linked,
            palette,
            cx.listener(move |this, _, _, cx| this.set_archived(!archived, cx)),
        ))
        .child(action_button(
            "lib-delete-btn",
            IconName::Trash,
            if armed_delete {
                "Confirm delete"
            } else {
                "Delete"
            },
            armed_delete,
            linked,
            palette,
            cx.listener(|this, _, _, cx| this.request_delete(cx)),
        ));

    let header = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(8.))
        .pb(u(16.))
        .border_b_1()
        .border_color(palette.divider)
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .justify_between()
                .gap(u(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(4.))
                        .child(
                            div()
                                .text_size(u(22.))
                                .line_height(u(28.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child(SharedString::from(item.title.clone())),
                        )
                        .when(!item.subtitle.trim().is_empty(), |col| {
                            col.child(
                                div()
                                    .text_size(u(13.5))
                                    .text_color(palette.secondary)
                                    .child(SharedString::from(item.subtitle.clone())),
                            )
                        }),
                )
                .child(actions),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(8.))
                .child(blocks::tone_tag(
                    match item.kind {
                        BoardKind::Living => Tone::Info,
                        BoardKind::Brief => Tone::Neutral,
                    },
                    item.kind.label(),
                    palette,
                ))
                .when(item.pinned, |row| {
                    row.child(blocks::tone_tag(Tone::Warning, "Pinned", palette))
                })
                .when(item.archived, |row| {
                    row.child(blocks::tone_tag(Tone::Neutral, "Archived", palette))
                })
                .child(
                    div()
                        .text_size(u(11.5))
                        .text_color(palette.secondary)
                        .child(SharedString::from(if updated_time.is_empty() {
                            editor_label
                        } else {
                            format!("{editor_label} · {updated_time}")
                        })),
                ),
        );

    div()
        .w_full()
        .max_w(u(DETAIL_MAX_WIDTH))
        .px(u(32.))
        .pt(u(28.))
        .pb(u(24.))
        .flex()
        .flex_col()
        .gap(u(16.))
        .child(header)
        .when(rendered_blocks.is_empty(), |col| {
            col.child(
                div()
                    .py(u(12.))
                    .text_size(u(13.))
                    .text_color(palette.secondary)
                    .child("This board has no sections yet. Ask Renoa below to add content."),
            )
        })
        .children(rendered_blocks)
        .into_any_element()
}

fn action_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    danger: bool,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let fg = if danger {
        palette.danger
    } else if enabled {
        palette.secondary
    } else {
        palette.secondary.opacity(0.45)
    };
    div()
        .id(id)
        .px(u(9.))
        .py(u(5.))
        .rounded(u(8.))
        .border_1()
        .border_color(if danger {
            palette.danger.opacity(0.45)
        } else {
            palette.outline
        })
        .bg(if danger {
            palette.danger.opacity(0.1)
        } else {
            palette.card
        })
        .flex()
        .items_center()
        .gap(u(5.))
        .text_size(u(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(enabled, |btn| {
            btn.cursor_pointer()
                .hover(move |b| {
                    if danger {
                        b.bg(palette.danger.opacity(0.18))
                    } else {
                        b.bg(palette.hover).text_color(palette.text)
                    }
                })
                .on_click(on_click)
        })
        .child(icons::svg(icon, 12.5, fg))
        .child(label)
        .test_support()
        .into_any_element()
}
