//! Compact, tappable agent-to-agent exchange pills and their expandable thread
//! panels, sharing link handling with ordinary agent replies.

use std::{collections::BTreeSet, time::Duration};

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _,
    component::text::{TextView, TextViewStyle},
    div, ease_out_quint,
    prelude::FluentBuilder as _,
    relative, rems,
};
use uuid::Uuid;

use super::links::{prepare_reply_markdown, shared_file_id, web_link_url};
use crate::{
    chat::{AgentExchange, ExchangeKind, Line},
    chats::Chats,
    theme::{Palette, u},
};

const SETTLE: Duration = Duration::from_millis(420);

/// A compact, tappable agent-to-agent exchange pill; clicking toggles the full
/// back-and-forth thread inline so background delegation never clutters chat.
#[allow(
    clippy::too_many_arguments,
    reason = "renders pill + expanded exchange thread with shared-file link state"
)]
pub(super) fn agent_exchange(
    index: usize,
    line: &Line,
    exchange: &AgentExchange,
    self_name: &str,
    failed_shares: &BTreeSet<Uuid>,
    expanded: bool,
    live: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let label = exchange.pill_label(self_name);
    let has_body = !line.text.is_empty() || !exchange.replies.is_empty();
    let failed = exchange.kind == ExchangeKind::Failed;
    let tint = if failed {
        palette.danger
    } else {
        palette.secondary
    };
    let chevron = if expanded { "⌄" } else { "›" };
    let toggle_chats = chats.clone();
    let pill = div()
        .id(("agent-exchange", index))
        .test_support()
        .px(u(11.))
        .py(u(4.5))
        .rounded_full()
        .bg(palette.card)
        .border_1()
        .border_color(if failed {
            palette.danger.opacity(0.32)
        } else {
            palette.outline
        })
        .flex()
        .items_center()
        .gap(u(6.))
        .text_size(u(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tint)
        .child(label)
        .when(has_body, |pill| {
            pill.cursor_pointer()
                .hover(|style| style.border_color(palette.outline_strong))
                .child(
                    div()
                        .text_size(u(12.))
                        .text_color(palette.secondary)
                        .child(chevron),
                )
                .on_click(move |_: &ClickEvent, _, cx| {
                    toggle_chats.update(cx, |chats, cx| chats.toggle_exchange(index, cx));
                })
        });

    let self_label = if self_name.trim().is_empty() {
        "Agent".to_owned()
    } else {
        self_name.to_owned()
    };
    let opening_sender = match exchange.kind {
        ExchangeKind::Sent => self_label.clone(),
        ExchangeKind::Received | ExchangeKind::Replied | ExchangeKind::Failed => {
            exchange.peer.clone()
        }
    };

    let column = div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(6.))
        .child(pill)
        .when(expanded && has_body, |column| {
            let mut thread = div()
                .max_w(relative(0.86))
                .w_full()
                .px(u(14.))
                .py(u(10.))
                .rounded(u(12.))
                .bg(palette.card)
                .border_1()
                .border_color(palette.outline)
                .flex()
                .flex_col()
                .gap(u(10.));
            if !line.text.is_empty() {
                thread = thread.child(exchange_turn(
                    ("exchange-open", index),
                    index,
                    opening_sender,
                    &line.text,
                    failed_shares,
                    failed,
                    chats.clone(),
                    palette,
                ));
            }
            for (reply_idx, turn) in exchange.replies.iter().enumerate() {
                thread = thread.child(exchange_turn(
                    ("exchange-reply", index * 1024 + reply_idx),
                    index,
                    self_label.clone(),
                    &turn.text,
                    failed_shares,
                    turn.failed,
                    chats.clone(),
                    palette,
                ));
            }
            column.child(thread)
        });

    if !live {
        return column.into_any_element();
    }
    column
        .relative()
        .with_animation(
            ("arrive", index),
            Animation::new(SETTLE).with_easing(ease_out_quint()),
            |placed, t| placed.top(u(8. * (1. - t))).opacity(t),
        )
        .into_any_element()
}

#[allow(
    clippy::too_many_arguments,
    reason = "renders one exchange turn with markdown preparation and link handler"
)]
fn exchange_turn(
    id: (&'static str, usize),
    row_index: usize,
    sender: String,
    text: &str,
    failed_shares: &BTreeSet<Uuid>,
    failed: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> impl IntoElement {
    let markdown = if failed {
        text.to_owned()
    } else {
        prepare_reply_markdown(text, failed_shares)
    };
    div()
        .flex()
        .flex_col()
        .gap(u(3.))
        .child(
            div()
                .text_size(u(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if failed {
                    palette.danger
                } else {
                    palette.secondary
                })
                .child(sender),
        )
        .child(
            div()
                .id(id)
                .test_support()
                .text_size(u(13.5))
                .line_height(u(20.))
                .text_color(if failed {
                    palette.danger
                } else {
                    palette.text_soft
                })
                .child(
                    TextView::markdown(
                        (
                            if id.0 == "exchange-open" {
                                "exchange-open-md"
                            } else {
                                "exchange-reply-md"
                            },
                            id.1,
                        ),
                        markdown,
                    )
                    .selectable(true)
                    .style(TextViewStyle::default().paragraph_gap(rems(5. / 16.)))
                    .on_link_click(move |url, event, _, cx| {
                        if event.is_right_click() {
                            return;
                        }
                        if let Some(share_id) = shared_file_id(url.as_ref()) {
                            chats.update(cx, |chats, cx| {
                                chats.open_shared_file(row_index, share_id, cx)
                            });
                        } else if let Some(web_url) = web_link_url(url.as_ref()) {
                            cx.open_url(&web_url);
                        }
                    }),
                ),
        )
}
