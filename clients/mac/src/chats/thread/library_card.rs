//! Compact clickable inline chat cards for `library` tool updates inside an
//! agent's reply row.

use gpui_kit::{
    AnyElement, Entity, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    assets::IconName, div, prelude::FluentBuilder as _,
};

use crate::{
    chats::Chats,
    icons,
    library::model::LibraryToolEvent,
    theme::{Palette, u},
};

/// Renders compact inline Library board cards for any mutating `library` tool
/// calls recorded on a chat turn.
pub(super) fn render_cards(
    row_index: usize,
    updates: &[LibraryToolEvent],
    chats: Entity<Chats>,
    palette: Palette,
) -> Option<AnyElement> {
    if updates.is_empty() {
        return None;
    }
    let cards = updates.iter().enumerate().map(|(card_idx, ev)| {
        let slug = ev.slug.clone();
        let deleted = ev.is_deleted();
        let chats = chats.clone();
        let headline = ev.headline();
        let detail = ev.detail();
        let elem_id = (
            "library-card",
            row_index.wrapping_mul(64).wrapping_add(card_idx),
        );

        div()
            .id(elem_id)
            .w_full()
            .px(u(12.))
            .py(u(9.))
            .rounded(u(12.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.outline)
            .flex()
            .items_center()
            .justify_between()
            .gap(u(10.))
            .when(!deleted, |card| {
                card.cursor_pointer()
                    .hover(|c| c.bg(palette.hover).border_color(palette.outline_strong))
                    .on_click(move |_, window, cx| {
                        let slug = slug.clone();
                        chats.update(cx, |chats, cx| {
                            chats.open_library_board(&slug, window, cx);
                        });
                    })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(9.))
                    .child(icons::svg(
                        IconName::Library,
                        14.5,
                        if deleted {
                            palette.secondary
                        } else {
                            palette.cobalt
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(u(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if deleted {
                                        palette.secondary
                                    } else {
                                        palette.text
                                    })
                                    .child(SharedString::from(headline)),
                            )
                            .when_some(detail, |row, detail| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_size(u(11.5))
                                        .text_color(palette.secondary)
                                        .child(SharedString::from(format!("· {detail}"))),
                                )
                            }),
                    ),
            )
            .when(!deleted, |card| {
                card.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(u(4.))
                        .text_size(u(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.secondary)
                        .child("Open")
                        .child(icons::svg(IconName::ArrowRight, 12., palette.secondary)),
                )
            })
            .test_support()
    });

    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(6.))
            .children(cards)
            .into_any_element(),
    )
}
