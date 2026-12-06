//! Native GPUI block dispatcher, interactive `Checklist` renderer, and shared
//! card/markdown/tag primitives for Renoa Library boards.

mod data;

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled as _, TestSupportExt as _, Window,
    assets::IconName,
    component::{
        Sizable as _,
        checkbox::Checkbox,
        input::Input,
        progress::Progress,
        tag::Tag,
        text::{TextView, TextViewStyle},
    },
    div,
    prelude::FluentBuilder as _,
    rems,
};

use super::{
    Library,
    model::{Block, ChecklistItem, Tone, format_amount},
};
use crate::{
    chats::thread::{
        links::{library_slug, prepare_reply_markdown, web_link_url},
        visuals::metrics::sage,
    },
    icons,
    theme::{Palette, u},
};

/// Renders one block inside an open Library board.
pub(super) fn render_block(
    lib: &mut Library,
    slug: &str,
    block_idx: usize,
    block: &Block,
    palette: Palette,
    window: &mut Window,
    cx: &mut Context<Library>,
) -> AnyElement {
    match block {
        Block::Checklist {
            id,
            title,
            currency,
            items,
        } => render_checklist(
            lib,
            slug,
            block_idx,
            id,
            title.as_deref(),
            currency.as_deref(),
            items,
            palette,
            window,
            cx,
        ),
        Block::Entries { id, title, items } => {
            data::render_entries(slug, block_idx, id, title.as_deref(), items, palette, cx)
        }
        Block::Metrics { title, items, .. } => {
            data::render_metrics_block(title.as_deref(), items, palette)
        }
        Block::Table {
            title,
            columns,
            rows,
            ..
        } => data::render_table(title.as_deref(), columns, rows, palette),
        Block::Chart {
            title,
            chart_type,
            x,
            series,
            items,
            candles,
            ..
        } => data::render_chart(
            block_idx,
            title.as_deref(),
            *chart_type,
            x,
            series,
            items,
            candles,
            palette,
        ),
        Block::Markdown { id, title, body } => {
            data::render_markdown(slug, block_idx, id, title.as_deref(), body, palette, cx)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_checklist(
    lib: &mut Library,
    slug: &str,
    block_idx: usize,
    block_id: &str,
    title: Option<&str>,
    currency: Option<&str>,
    items: &[ChecklistItem],
    palette: Palette,
    window: &mut Window,
    cx: &mut Context<Library>,
) -> AnyElement {
    let total = items.len();
    let done = items.iter().filter(|i| i.checked).count();
    let pct = if total > 0 {
        (done as f32 * 100.0) / total as f32
    } else {
        0.0
    };
    let amount_sum: Option<f64> = items.iter().filter_map(|i| i.amount).reduce(|a, b| a + b);
    let add_input = lib.ensure_add_input(block_id, window, cx);
    let can_add = lib.linked && !add_input.read(cx).value().trim().is_empty();
    let linked = lib.linked;
    let bid_clear = block_id.to_owned();
    let bid_add = block_id.to_owned();
    let add_input_submit = add_input.clone();

    let header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(u(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .min_w_0()
                .child(
                    div()
                        .text_size(u(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(SharedString::from(title.unwrap_or("Checklist").to_owned())),
                )
                .when(total > 0, |row| {
                    row.child(
                        div()
                            .text_size(u(11.5))
                            .text_color(palette.secondary)
                            .child(format!("{done}/{total}")),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .when_some(amount_sum, |row, sum| {
                    row.child(
                        div()
                            .text_size(u(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_soft)
                            .child(format_amount(sum, currency)),
                    )
                })
                .when(done > 0, |row| {
                    row.child(
                        div()
                            .id(("lib-clear-checked", block_idx))
                            .px(u(8.))
                            .py(u(3.))
                            .rounded(u(6.))
                            .text_size(u(11.5))
                            .text_color(palette.secondary)
                            .when(linked, |btn| {
                                btn.cursor_pointer()
                                    .hover(|b| b.bg(palette.hover).text_color(palette.text))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_checked(bid_clear.clone(), cx);
                                    }))
                            })
                            .child("Clear checked")
                            .test_support(),
                    )
                }),
        );

    let rows = items.iter().enumerate().map(|(item_idx, item)| {
        let bid_toggle = block_id.to_owned();
        let iid_toggle = item.id.clone();
        let bid_remove = block_id.to_owned();
        let iid_remove = item.id.clone();
        let checked = item.checked;
        let check_id = SharedString::from(format!("lib-chk-{slug}-{block_idx}-{item_idx}"));
        let del_id = SharedString::from(format!("lib-del-{slug}-{block_idx}-{item_idx}"));

        div()
            .w_full()
            .py(u(6.))
            .px(u(6.))
            .rounded(u(8.))
            .flex()
            .items_center()
            .gap(u(10.))
            .hover(|row| row.bg(palette.hover.opacity(0.6)))
            .child(
                Checkbox::new(check_id)
                    .checked(checked)
                    .accessibility_label(item.label.clone())
                    .on_click(cx.listener(move |this, next_checked: &bool, _, cx| {
                        this.toggle_item(bid_toggle.clone(), iid_toggle.clone(), *next_checked, cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(1.))
                    .child(
                        div()
                            .text_size(u(13.5))
                            .text_color(if checked {
                                palette.secondary
                            } else {
                                palette.text
                            })
                            .when(checked, |el| el.line_through())
                            .child(SharedString::from(item.label.clone())),
                    )
                    .when_some(
                        item.meta.as_deref().filter(|m| !m.trim().is_empty()),
                        |col, meta| {
                            col.child(
                                div()
                                    .text_size(u(11.5))
                                    .text_color(palette.secondary)
                                    .child(SharedString::from(meta.to_owned())),
                            )
                        },
                    ),
            )
            .when_some(item.amount, |row, amount| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(u(12.))
                        .text_color(palette.secondary)
                        .child(format_amount(amount, currency)),
                )
            })
            .child(
                div()
                    .id(del_id)
                    .size(u(22.))
                    .flex_none()
                    .rounded(u(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.secondary.opacity(0.55))
                    .when(linked, |btn| {
                        btn.cursor_pointer()
                            .hover(|b| b.bg(palette.hover).text_color(palette.danger))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_checklist_item(
                                    bid_remove.clone(),
                                    iid_remove.clone(),
                                    cx,
                                );
                            }))
                    })
                    .child(icons::svg(IconName::Close, 12., palette.secondary))
                    .test_support(),
            )
    });

    let add_bar = div()
        .w_full()
        .pt(u(6.))
        .border_t_1()
        .border_color(palette.divider)
        .flex()
        .items_center()
        .gap(u(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&add_input).appearance(false).cleanable(false)),
        )
        .child(
            div()
                .id(("lib-add-submit", block_idx))
                .px(u(9.))
                .py(u(4.))
                .rounded(u(7.))
                .bg(if can_add {
                    palette.surface_raised
                } else {
                    palette.card
                })
                .border_1()
                .border_color(if can_add {
                    palette.outline_strong
                } else {
                    palette.outline
                })
                .flex()
                .items_center()
                .gap(u(4.))
                .text_size(u(12.))
                .text_color(if can_add {
                    palette.text
                } else {
                    palette.secondary.opacity(0.6)
                })
                .when(can_add, |btn| {
                    btn.cursor_pointer()
                        .hover(|b| b.bg(palette.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let val = add_input_submit.read(cx).value().trim().to_owned();
                            if !val.is_empty() {
                                add_input_submit.update(cx, |s, cx| s.set_value("", window, cx));
                                this.add_checklist_item(bid_add.clone(), val, cx);
                            }
                        }))
                })
                .child(icons::svg(
                    IconName::Plus,
                    12.,
                    if can_add {
                        palette.text
                    } else {
                        palette.secondary.opacity(0.6)
                    },
                ))
                .child("Add")
                .test_support(),
        );

    card_shell(palette)
        .child(header)
        .when(total > 0, |card| {
            card.child(
                Progress::new(("lib-progress", block_idx))
                    .value(pct)
                    .color(sage(palette))
                    .h(u(4.)),
            )
        })
        .when(items.is_empty(), |card| {
            card.child(
                div()
                    .py(u(6.))
                    .text_size(u(12.5))
                    .text_color(palette.secondary)
                    .child("No items yet. Add one below."),
            )
        })
        .when(!items.is_empty(), |card| {
            card.child(div().w_full().flex().flex_col().gap(u(2.)).children(rows))
        })
        .child(add_bar)
        .into_any_element()
}

pub(super) fn markdown_view(
    id: String,
    raw: &str,
    palette: Palette,
    cx: &mut Context<Library>,
) -> AnyElement {
    let sanitized = prepare_reply_markdown(raw, &std::collections::BTreeSet::new());
    let lib_entity = cx.entity();
    let inline_style = StyleRefinement::default()
        .bg(palette.chat_agent)
        .border_1()
        .border_color(palette.outline)
        .rounded(u(5.))
        .px(u(4.))
        .py(u(0.5))
        .text_color(palette.text);
    let style = TextViewStyle::default().paragraph_gap(rems(8. / 16.));

    div()
        .w_full()
        .text_size(u(13.5))
        .line_height(u(21.))
        .text_color(palette.text_soft)
        .child(
            TextView::markdown(SharedString::from(id), sanitized)
                .selectable(true)
                .style(style)
                .inline_code_style(inline_style)
                .on_link_click(move |url, event, _, cx| {
                    if event.is_right_click() {
                        return;
                    }
                    if let Some(target_slug) = library_slug(url.as_ref()) {
                        lib_entity.update(cx, |lib, cx| lib.open_board(target_slug, cx));
                    } else if let Some(web) = web_link_url(url.as_ref()) {
                        cx.open_url(&web);
                    }
                }),
        )
        .into_any_element()
}

pub(super) fn card_shell(palette: Palette) -> gpui_kit::Div {
    div()
        .w_full()
        .p(u(14.))
        .rounded(u(12.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .flex_col()
        .gap(u(10.))
}

pub(super) fn section_heading(title: &str, palette: Palette) -> gpui_kit::Div {
    div()
        .px(u(2.))
        .text_size(u(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.secondary)
        .child(SharedString::from(title.to_owned()))
}

pub(super) fn tone_tag(tone: Tone, label: &str, palette: Palette) -> Tag {
    let accent = tone_accent(tone, palette);
    Tag::custom(accent.opacity(0.14), accent, accent.opacity(0.32))
        .small()
        .rounded_full()
        .child(SharedString::from(label.to_owned()))
}

fn tone_accent(tone: Tone, palette: Palette) -> Hsla {
    match tone {
        Tone::Neutral => palette.secondary,
        Tone::Success => sage(palette),
        Tone::Warning => palette.ochre,
        Tone::Danger => palette.danger,
        Tone::Info => palette.cobalt,
    }
}
