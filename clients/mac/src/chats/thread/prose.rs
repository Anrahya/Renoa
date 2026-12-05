//! Message rows inside a conversation: selectable owner cards, editorial
//! Markdown replies, and the working beat.

use std::{collections::BTreeSet, time::Duration};

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StyleRefinement, Styled as _, TestSupportExt as _,
    component::{
        Theme,
        clipboard::Clipboard,
        text::{TextView, TextViewStyle},
    },
    div, ease_out_quint,
    prelude::FluentBuilder as _,
    relative, rems,
};
use uuid::Uuid;

use super::{
    Agent,
    links::{prepare_reply_markdown, shared_file_id, web_link_url},
    trace,
    visuals::{self, parse::Segment},
};
use crate::{
    chat::{Line, Speaker, WorkStep},
    chats::Chats,
    face::Mood,
    theme::{Palette, u},
};

/// An owner's new line rises into place; an agent's settles.
const RISE: Duration = Duration::from_millis(360);
const SETTLE: Duration = Duration::from_millis(420);

/// One beat of the working dots.
const DOTS: Duration = Duration::from_millis(1100);

/// The dots need no more frames than this a second.
const DOT_FPS: f32 = 30.;

/// The owner's message: a clean, selectable card aligned to the right.
pub(super) fn owner(index: usize, line: &Line, live: bool, palette: Palette) -> AnyElement {
    let bubble = div()
        .max_w(relative(0.76))
        .px(u(14.))
        .py(u(10.))
        .rounded(u(16.))
        .bg(palette.chat_user)
        .border_1()
        .border_color(palette.outline)
        .shadow_2xs()
        .text_size(u(14.5))
        .line_height(u(21.5))
        .text_color(palette.text)
        .child(
            TextView::markdown(("owner", index), escape_markdown(&line.text))
                .selectable(true)
                .style(TextViewStyle::default().paragraph_gap(rems(6. / 16.))),
        );
    let placed = div().w_full().flex().justify_end().child(bubble);
    if !live {
        return placed.into_any_element();
    }
    placed
        .relative()
        .with_animation(
            ("rise", index),
            Animation::new(RISE).with_easing(ease_out_quint()),
            |placed, t| placed.top(u(16. * (1. - t))).opacity(t),
        )
        .into_any_element()
}

/// An agent's line: optional collapsible work trace, comfortable reading
/// typography with copyable code blocks, and a subtle timestamp + copy footer.
#[allow(
    clippy::too_many_arguments,
    reason = "renders optional work trace, reply body, and footer with link/copy state"
)]
pub(super) fn agent_line(
    index: usize,
    line: &Line,
    failed_shares: &BTreeSet<Uuid>,
    reply_stamp: Option<String>,
    trace_expanded: bool,
    live: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let body = if line.failed {
        div()
            .w_full()
            .px(u(14.))
            .py(u(10.))
            .rounded(u(12.))
            .bg(palette.danger.opacity(0.08))
            .border_1()
            .border_color(palette.danger.opacity(0.28))
            .text_size(u(14.))
            .line_height(u(21.))
            .text_color(palette.danger)
            .child(SharedString::from(line.text.clone()))
            .into_any_element()
    } else {
        render_agent_body(
            index,
            &line.text,
            failed_shares,
            live,
            chats.clone(),
            palette,
        )
    };

    let trace_el = (!line.trace.is_empty())
        .then(|| trace::work_trace(index, &line.trace, trace_expanded, chats, palette));
    let show_footer = reply_stamp.is_some() || !line.failed;
    let footer = show_footer.then(|| {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(u(8.))
            .when_some(reply_stamp, |row, stamp| {
                row.child(
                    div()
                        .id(("agent-stamp", index))
                        .test_support()
                        .text_size(u(11.))
                        .line_height(u(15.))
                        .text_color(palette.secondary.opacity(0.75))
                        .child(stamp),
                )
            })
            .when(!line.failed, |row| {
                row.child(
                    div()
                        .id(("copy-reply", index))
                        .test_support()
                        .text_color(palette.secondary.opacity(0.75))
                        .child(
                            Clipboard::new(("copy-reply-btn", index))
                                .value(SharedString::from(line.text.clone()))
                                .tooltip("Copy reply"),
                        ),
                )
            })
    });

    let block = if trace_el.is_some() || footer.is_some() {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(6.))
            .children(trace_el)
            .child(body)
            .children(footer)
            .into_any_element()
    } else {
        body
    };

    if !live {
        return block;
    }
    div()
        .w_full()
        .relative()
        .child(block)
        .with_animation(
            ("settle", index),
            Animation::new(SETTLE).with_easing(ease_out_quint()),
            |placed, t| placed.top(u(8. * (1. - t))).opacity(t),
        )
        .into_any_element()
}

/// Live streaming reply shown inside the working row while tokens arrive.
pub(super) fn streaming_reply(
    index: usize,
    text: &str,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let empty_shares = BTreeSet::new();
    render_agent_body(index, text, &empty_shares, true, chats, palette)
}

fn render_agent_body(
    index: usize,
    text: &str,
    failed_shares: &BTreeSet<Uuid>,
    streaming: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    if !visuals::parse::may_contain_visual(text) {
        let markdown = prepare_reply_markdown(text, failed_shares);
        div()
            .id(("agent-line", index))
            .test_support()
            .w_full()
            .min_w_0()
            .text_size(u(14.5))
            .line_height(u(22.5))
            .text_color(palette.text_soft)
            .child(render_markdown_segment(index, 0, markdown, chats, palette))
            .into_any_element()
    } else {
        let segments = visuals::parse::split_reply(text, streaming);
        let children: Vec<AnyElement> = segments
            .into_iter()
            .enumerate()
            .map(|(seg_idx, segment)| match segment {
                Segment::Markdown(raw) => {
                    let markdown = prepare_reply_markdown(&raw, failed_shares);
                    render_markdown_segment(index, seg_idx, markdown, chats.clone(), palette)
                }
                Segment::Visual(block) => visuals::render_visual(
                    index,
                    seg_idx,
                    &block,
                    streaming,
                    chats.clone(),
                    palette,
                )
                .unwrap_or_else(|| {
                    let fence = if block.source.contains("```") {
                        "~~~~"
                    } else {
                        "```"
                    };
                    let fallback = format!("{fence}\n{}\n{fence}", block.source);
                    render_markdown_segment(index, seg_idx, fallback, chats.clone(), palette)
                }),
                Segment::Streaming { label } => visuals::render_streaming(label, palette),
            })
            .collect();

        div()
            .id(("agent-line", index))
            .test_support()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(u(10.))
            .text_size(u(14.5))
            .line_height(u(22.5))
            .text_color(palette.text_soft)
            .children(children)
            .into_any_element()
    }
}

fn render_markdown_segment(
    row_index: usize,
    seg_index: usize,
    markdown: String,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let code_block_bg = palette.card;
    let code_block_border = palette.outline;
    let inline_style = StyleRefinement::default()
        .bg(palette.chat_agent)
        .border_1()
        .border_color(palette.outline)
        .rounded(u(5.))
        .px(u(4.))
        .py(u(0.5))
        .text_color(palette.text);
    let list_style = StyleRefinement::default().text_color(palette.secondary);
    let blockquote_style = StyleRefinement::default()
        .border_color(palette.outline_strong)
        .text_color(palette.secondary);
    let mut block_style = StyleRefinement::default()
        .pt(u(34.))
        .rounded(u(10.))
        .border_1()
        .border_color(code_block_border);
    block_style.background = Some(code_block_bg.into());
    let style = TextViewStyle::default()
        .paragraph_gap(rems(10. / 16.))
        .code_block(block_style);

    let view_id = row_index.wrapping_mul(1024).wrapping_add(seg_index);
    TextView::markdown(("said", view_id), markdown)
        .selectable(true)
        .style(style)
        .inline_code_style(inline_style)
        .list_style(list_style)
        .blockquote_style(blockquote_style)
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
        })
        .code_block_actions(move |block, _, cx| {
            let sans = Theme::global(cx).font_family.clone();
            let lang = block.lang().filter(|lang| !lang.is_empty()).map(|lang| {
                div()
                    .font_family(sans.clone())
                    .text_size(u(11.))
                    .line_height(u(16.))
                    .text_color(palette.secondary)
                    .child(lang)
            });
            div()
                .px(u(4.))
                .flex()
                .items_center()
                .gap(u(6.))
                .children(lang)
                .child(
                    Clipboard::new("copy")
                        .value(block.code().clone())
                        .tooltip("Copy"),
                )
        })
        .into_any_element()
}

/// The agent at work: optional live step rail, streaming draft reply, and
/// bobbing face + pulsing dots while waiting.
pub(super) fn working(
    index: usize,
    agent: &Agent,
    doing: Option<&str>,
    live_steps: &[WorkStep],
    streaming_text: Option<&str>,
    chats: Entity<Chats>,
    palette: Palette,
) -> impl IntoElement {
    let dots = (0..3_u8).map(move |dot| {
        let offset = f32::from(dot) * 0.18;
        div()
            .size(u(4.5))
            .rounded_full()
            .bg(palette.secondary)
            .with_animation(
                ("dot", usize::from(dot)),
                Animation::new(DOTS).repeat().with_max_fps(DOT_FPS),
                move |dot, t| {
                    // Bright at its moment in the beat, faint the rest.
                    let at = (t - offset).rem_euclid(1.);
                    dot.opacity(0.3 + 0.7 * (1. - (at * 2. - 0.5).abs().min(1.)))
                },
            )
    });
    let active_label = doing.or_else(|| {
        live_steps
            .iter()
            .rev()
            .find(|s| s.is_running())
            .map(|s| s.label.as_str())
    });
    let status_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(u(8.))
        .child(
            agent
                .face(palette, 20.)
                .mood(Mood::Working)
                .alive("working-face"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(u(7.))
                .text_size(u(13.))
                .text_color(palette.secondary)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(working_label(active_label)),
                )
                .child(div().flex_none().flex().gap(u(3.)).children(dots)),
        );
    div()
        .w_full()
        .pt(u(14.))
        .flex()
        .flex_col()
        .gap(u(8.))
        .when(!live_steps.is_empty(), |col| {
            col.child(trace::live_trace(live_steps, palette))
        })
        .when_some(streaming_text, |col, text| {
            col.child(streaming_reply(index, text, chats, palette))
        })
        .when(streaming_text.is_none(), |col| col.child(status_row))
}

fn working_label(doing: Option<&str>) -> String {
    doing.unwrap_or("Thinking…").to_owned()
}

/// Escapes CommonMark syntax in owner messages so plain text renders literally
/// inside a selectable `TextView::markdown` while preserving newlines.
pub(super) fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    for (idx, raw_line) in lines.iter().enumerate() {
        for ch in raw_line.chars() {
            if matches!(
                ch,
                '\\' | '`'
                    | '*'
                    | '_'
                    | '#'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '~'
                    | '|'
                    | '!'
                    | '+'
                    | '-'
                    | '.'
                    | '('
                    | ')'
            ) {
                out.push('\\');
            }
            out.push(ch);
        }
        if idx + 1 < lines.len() {
            let next_empty = lines[idx + 1].is_empty();
            if raw_line.is_empty() || next_empty {
                out.push('\n');
            } else {
                // Two spaces before a newline emit a hard break within a paragraph.
                out.push_str("  \n");
            }
        }
    }
    out
}

/// Space above a row depending on whether the speaker switched.
pub(super) fn row_top_padding(before: Option<&Speaker>, current: &Speaker) -> f32 {
    match before {
        None => 4.,
        Some(prev) if prev == current => 10.,
        Some(_) => 20.,
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_markdown, working_label};

    #[test]
    fn escape_markdown_preserves_plain_text_and_line_breaks() {
        assert_eq!(
            escape_markdown("1. save *this* `code`\nnext line\n\npara 2"),
            "1\\. save \\*this\\* \\`code\\`  \nnext line\n\npara 2"
        );
    }

    #[test]
    fn working_label_shows_doing_or_fallback() {
        assert_eq!(working_label(None), "Thinking…");
        assert_eq!(
            working_label(Some("Checking workspace files")),
            "Checking workspace files"
        );
    }
}
