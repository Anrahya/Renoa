//! Whisper-quiet visual provenance captions (real service brand icons +
//! monochrome tool glyphs), borderless GPU-shimmering live activity rows, and
//! minimal editorial hairline dividers for scheduled routines.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, assets::IconName,
    component::shimmer::ShimmerText, div, ease_out_quint, prelude::FluentBuilder as _,
};

use super::Agent;
use crate::{
    chat::{WorkStep, trace_summary_label, unique_tool_medallions},
    chats::Chats,
    face::Mood,
    icons,
    theme::{Palette, u},
};

const SETTLE: Duration = Duration::from_millis(300);
const REVEAL: Duration = Duration::from_millis(180);
const PREVIEW_MAX_CHARS: usize = 240;

/// Borderless, whisper-quiet provenance caption above a settled agent reply:
/// real brand marks (or subtle monochrome glyphs) + concise summary.
pub(super) fn provenance_thread(index: usize, steps: &[WorkStep], palette: Palette) -> AnyElement {
    let medallions = unique_tool_medallions(steps);
    let summary = trace_summary_label(steps);
    let any_failed = steps.iter().any(WorkStep::is_failed);

    div()
        .id(("work-trace", index))
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(u(6.))
        .child(icon_row(&medallions, 13.5, palette))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(u(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if any_failed {
                    palette.danger
                } else {
                    palette.secondary.opacity(0.8)
                })
                .child(SharedString::from(summary)),
        )
        .into_any_element()
}

/// Clean, borderless live activity strip shown while the agent is actively
/// thinking or calling tools (sitting directly below any live intermediate
/// response so the user sees both what Renoa said and what she is doing next).
pub(super) fn live_progress(
    agent: &Agent,
    active_label: String,
    steps: &[WorkStep],
    palette: Palette,
) -> impl IntoElement {
    let medallions = unique_tool_medallions(steps);

    div()
        .id("live-trace")
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .py(u(2.))
        .flex()
        .items_center()
        .gap(u(8.))
        .when(medallions.is_empty(), |row| {
            row.child(
                agent
                    .face(palette, 19.)
                    .mood(Mood::Working)
                    .alive("working-face"),
            )
        })
        .when(!medallions.is_empty(), |row| {
            row.child(icon_row(&medallions, 14.5, palette))
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_size(u(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.secondary)
                .child(
                    ShimmerText::new(SharedString::from(active_label))
                        .id("live-shimmer")
                        .duration(Duration::from_millis(1650))
                        .highlight_color(palette.text),
                ),
        )
}

/// A progress note renders as literal plain text: never Markdown, never links.
pub(super) fn plain_note(index: usize, text: &str, palette: Palette) -> AnyElement {
    div()
        .id(("note", index))
        .test_support()
        .w_full()
        .min_w_0()
        .text_size(u(14.))
        .line_height(u(21.))
        .text_color(palette.text_soft)
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

/// The live progress line chooses one label, never repeating a plain progress
/// note sentence already rendered above it.
pub(super) fn working_progress_label<'a>(
    doing: Option<&'a str>,
    latest_note: Option<&'a str>,
    running_tool: Option<&'a str>,
    note_shown: bool,
) -> Option<&'a str> {
    doing
        .filter(|label| {
            !(note_shown
                && latest_note.is_some_and(|note| {
                    note == *label
                        || renoa_protocol::progress_note_activity(note).as_deref() == Some(*label)
                }))
        })
        .or(running_tool)
        .or(if note_shown { None } else { latest_note })
}

/// Minimal editorial timeline divider for Host-scheduled routines and internal
/// follow-ups: a quiet centered hairline with no heavy card or noisy icon,
/// revealing only a concise whisper preview if tapped.
pub(super) fn system_run(
    index: usize,
    title: &str,
    body: &str,
    expanded: bool,
    live: bool,
    chats: Entity<Chats>,
    palette: Palette,
) -> AnyElement {
    let preview = compact_preview(body, PREVIEW_MAX_CHARS);
    let has_body = !preview.is_empty();
    let display_title = title.strip_prefix("Scheduled · ").unwrap_or(title);
    let toggle_chats = chats.clone();

    let label = div()
        .id(("system-run", index))
        .test_support()
        .max_w(u(440.))
        .px(u(10.))
        .py(u(3.5))
        .rounded_full()
        .flex()
        .items_center()
        .gap(u(6.))
        .text_size(u(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if expanded {
            palette.text_soft
        } else {
            palette.secondary
        })
        .when(expanded, |pill| pill.bg(palette.hover))
        .when(has_body, |pill| {
            pill.cursor_pointer()
                .hover(|style| style.bg(palette.hover).text_color(palette.text))
                .on_click(move |_: &ClickEvent, _, cx| {
                    toggle_chats.update(cx, |chats, cx| chats.toggle_exchange(index, cx));
                })
        })
        .child(
            div()
                .size(u(4.5))
                .flex_none()
                .rounded_full()
                .bg(palette.secondary.opacity(0.5)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(display_title.to_owned())),
        )
        .when(has_body, |pill| {
            pill.child(div().flex_none().child(icons::svg(
                if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                11.5,
                palette.secondary.opacity(0.65),
            )))
        });

    let divider_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(u(10.))
        .py(u(2.))
        .child(div().flex_1().h(u(1.)).bg(palette.divider.opacity(0.75)))
        .child(label)
        .child(div().flex_1().h(u(1.)).bg(palette.divider.opacity(0.75)));

    let column = div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(u(6.))
        .child(divider_row)
        .when(expanded && has_body, |col| {
            col.child(
                div()
                    .id(("system-run-body", index))
                    .test_support()
                    .max_w(u(460.))
                    .px(u(13.))
                    .py(u(8.))
                    .rounded(u(10.))
                    .bg(palette.group)
                    .text_center()
                    .text_size(u(12.))
                    .line_height(u(18.))
                    .text_color(palette.secondary)
                    .child(SharedString::from(preview))
                    .relative()
                    .with_animation(
                        ("sys-expand", index),
                        Animation::new(REVEAL).with_easing(ease_out_quint()),
                        |panel, t| panel.top(u(-3. * (1. - t))).opacity(t),
                    ),
            )
        });

    if !live {
        return column.into_any_element();
    }
    column
        .relative()
        .with_animation(
            ("sys-arrive", index),
            Animation::new(SETTLE).with_easing(ease_out_quint()),
            |placed, t| placed.top(u(5. * (1. - t))).opacity(t),
        )
        .into_any_element()
}

fn icon_row(medallions: &[(String, bool)], size: f32, palette: Palette) -> impl IntoElement {
    div().flex_none().flex().items_center().gap(u(5.)).children(
        medallions
            .iter()
            .map(|(key, failed)| icons::step_icon(key, *failed, size, palette)),
    )
}

/// Collapses raw automation instructions into a quiet, concise preview so
/// peeking at a scheduled trigger never floods the chat with prompt boilerplate.
fn compact_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if ch.is_control() && !ch.is_whitespace() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                if count + 1 > max_chars {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                count += 1;
            }
            prev_space = true;
            continue;
        }
        prev_space = false;
        if count >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{compact_preview, working_progress_label};

    #[test]
    fn compact_preview_collapses_whitespace_and_truncates_long_prompts() {
        assert_eq!(
            compact_preview("  Check\n\nGroww   quotes. ", 64),
            "Check Groww quotes."
        );
        let long = "a".repeat(300);
        let preview = compact_preview(&long, 20);
        assert_eq!(preview.chars().count(), 21);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn working_progress_label_never_repeats_the_note_shown_above() {
        assert_eq!(
            working_progress_label(Some("Checking files"), Some("Checking files"), None, true),
            None
        );
        assert_eq!(
            working_progress_label(
                Some("Checking files"),
                Some("Checking files"),
                Some("Reading"),
                true
            ),
            Some("Reading")
        );
        assert_eq!(
            working_progress_label(Some("Checking files"), Some("Checking files"), None, false),
            Some("Checking files")
        );
        assert_eq!(
            working_progress_label(None, Some("Checking files"), None, true),
            None
        );
        let long_note = format!("{} trailing words", "a".repeat(130));
        let derived = renoa_protocol::progress_note_activity(&long_note).expect("activity line");
        assert!(derived.len() <= renoa_protocol::MAX_ACTIVITY_BYTES);
        assert_eq!(
            working_progress_label(Some(&derived), Some(&long_note), None, true),
            None,
            "the truncated 120-byte derivation is not repeated below the full note"
        );
        assert_eq!(
            working_progress_label(Some("Other work"), Some(&long_note), None, true),
            Some("Other work")
        );
    }
}
