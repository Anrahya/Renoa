use std::collections::{HashMap, HashSet};

use renoa_agent::{AssistantContent, ContentBlock, Message, ToolCall, ToolResult};
use renoa_local::LocalTurnOutcome;
use renoa_protocol::{ExecutionEventKind, ExecutionTerminal};

use crate::NodeError;

/// Minimum trimmed byte length and word count before near-duplicate reply
/// suppression runs; shorter replies are suppressed only on exact trimmed equality.
const FUZZY_MIN_BYTES: usize = 40;
const FUZZY_MIN_WORDS: usize = 8;

pub(crate) fn project_history(
    messages: impl IntoIterator<Item = Message>,
    synthetic_activity_tools: &HashSet<String>,
) -> Result<Vec<ExecutionEventKind>, NodeError> {
    let mut events = Vec::new();
    let mut last_assistant_index: Option<usize> = None;
    for message in messages {
        match message {
            Message::User { .. } => {
                // A mid-turn steer opens a new user prompt; never suppress a
                // reply that answers it.
                last_assistant_index = None;
            }
            Message::Assistant { content, .. } => {
                let has_tool_call = content
                    .iter()
                    .any(|block| matches!(block, AssistantContent::ToolCall { .. }));
                let prior_assistant = last_assistant_index;
                for block in content {
                    match block {
                        AssistantContent::Text { text, .. } => {
                            if !has_tool_call
                                && prior_assistant
                                    .and_then(|index| events.get(index))
                                    .is_some_and(|event| match event {
                                        ExecutionEventKind::AssistantMessage { text: prev } => {
                                            is_duplicate_reply(prev, &text)
                                        }
                                        _ => false,
                                    })
                            {
                                continue;
                            }
                            let non_empty = !text.trim().is_empty();
                            events.push(ExecutionEventKind::AssistantMessage { text });
                            if non_empty {
                                last_assistant_index = Some(events.len() - 1);
                            }
                        }
                        AssistantContent::Reasoning { .. } => {}
                        AssistantContent::ToolCall { call } => {
                            let synthetic = synthetic_activity_tools.contains(&call.name);
                            events.push(project_tool_start(&call, synthetic));
                        }
                    }
                }
            }
            Message::Tool { result } => events.push(project_tool_result(result)?),
        }
    }
    Ok(events)
}

/// Returns whether `next` (a final no-tool-call assistant message) merely
/// repeats `prev` (an assistant message already emitted in an earlier step of
/// the same command, e.g. written alongside `memory_note` and then echoed after
/// the tool result).
fn is_duplicate_reply(prev: &str, next: &str) -> bool {
    let a = prev.trim();
    let b = next.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    if a.len() < FUZZY_MIN_BYTES || b.len() < FUZZY_MIN_BYTES {
        return false;
    }
    let (shorter, longer) = if a.len() <= b.len() {
        (a.len(), b.len())
    } else {
        (b.len(), a.len())
    };
    if shorter.saturating_mul(4) < longer.saturating_mul(3) {
        return false;
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut total_a = 0usize;
    for word in normalized_words(a) {
        *counts.entry(word).or_insert(0) += 1;
        total_a += 1;
    }
    if total_a < FUZZY_MIN_WORDS {
        return false;
    }
    let mut total_b = 0usize;
    let mut shared = 0usize;
    for word in normalized_words(b) {
        total_b += 1;
        if let Some(count) = counts.get_mut(&word)
            && *count > 0
        {
            *count -= 1;
            shared += 1;
        }
    }
    if total_b < FUZZY_MIN_WORDS {
        return false;
    }
    let total = total_a.saturating_add(total_b);
    shared.saturating_mul(200) >= total.saturating_mul(85)
}

fn normalized_words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace().filter_map(|token| {
        let cleaned: String = token
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        (!cleaned.is_empty()).then_some(cleaned)
    })
}

pub(crate) fn project_tool_start(call: &ToolCall, synthetic_activity: bool) -> ExecutionEventKind {
    if synthetic_activity {
        ExecutionEventKind::ToolStarted {
            call_id: call.id.clone(),
            name: call.name.clone(),
            activity: renoa_agent::extract_tool_activity(&call.arguments),
            arguments: renoa_agent::strip_activity_field(&call.arguments),
        }
    } else {
        ExecutionEventKind::ToolStarted {
            call_id: call.id.clone(),
            name: call.name.clone(),
            activity: None,
            arguments: call.arguments.clone(),
        }
    }
}

/// A tool's result as a surface records it. An image the agent was shown is
/// named, not copied: its data would make every surface replay megabytes it
/// never shows, and the agent's own journal keeps the image.
pub(crate) fn project_tool_result(result: ToolResult) -> Result<ExecutionEventKind, NodeError> {
    let output = match result.content.as_slice() {
        [ContentBlock::Text { text }] => text.clone(),
        content => serde_json::to_string(
            &content
                .iter()
                .map(|block| match block {
                    ContentBlock::Text { .. } => block.clone(),
                    ContentBlock::Image { mime_type, .. } => {
                        ContentBlock::text(format!("[an image ({mime_type}) is not recorded here]"))
                    }
                })
                .collect::<Vec<_>>(),
        )?,
    };
    Ok(ExecutionEventKind::ToolFinished {
        call_id: result.call_id,
        output,
        is_error: result.is_error,
    })
}

/// What a surface shows after the owner's `/compact` wrote a summary: the
/// agent says nothing for a summary, so the node reports the one fact the owner
/// asked for.
pub(crate) const COMPACTED_NOTICE: &str =
    "Earlier messages are summarized now. This conversation continues from that summary.";

/// What a surface shows after a `/compact` that found nothing new to summarize.
pub(crate) const UP_TO_DATE_NOTICE: &str = "There was nothing new to summarize.";

/// The records that close a command: the compaction notice when the command
/// was a compaction, then its terminal record.
pub(crate) fn closing_events(outcome: LocalTurnOutcome) -> Vec<ExecutionEventKind> {
    let mut events = Vec::new();
    if let LocalTurnOutcome::Compacted { summarized, .. } = outcome {
        events.push(ExecutionEventKind::AssistantMessage {
            text: if summarized {
                COMPACTED_NOTICE
            } else {
                UP_TO_DATE_NOTICE
            }
            .to_owned(),
        });
    }
    events.push(terminal_event(outcome));
    events
}

fn terminal_event(outcome: LocalTurnOutcome) -> ExecutionEventKind {
    let terminal = match outcome {
        LocalTurnOutcome::Completed { .. }
        | LocalTurnOutcome::Compacted { .. }
        | LocalTurnOutcome::WaitingForInput { .. } => ExecutionTerminal::Completed,
        LocalTurnOutcome::Cancelled => ExecutionTerminal::Cancelled {
            reason: "agent turn was cancelled".to_owned(),
        },
        LocalTurnOutcome::Failed { reason } => ExecutionTerminal::Failed { error: reason },
        _ => ExecutionTerminal::Failed {
            error: "local Host returned an unsupported turn outcome".to_owned(),
        },
    };
    ExecutionEventKind::ExecutionTerminated { terminal }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use renoa_agent::{AssistantContent, AssistantMetadata, Message, StopReason, ToolCall};
    use renoa_protocol::ExecutionEventKind;
    use serde_json::json;

    use super::{project_history, project_tool_result};

    #[test]
    fn a_tool_image_is_named_but_its_data_is_not_recorded() {
        let ExecutionEventKind::ToolFinished { output, .. } =
            project_tool_result(renoa_agent::ToolResult {
                call_id: "c1".to_owned(),
                name: "read_file".to_owned(),
                content: vec![
                    renoa_agent::ContentBlock::text("frame.jpg is an image, shown here."),
                    renoa_agent::ContentBlock::Image {
                        data: "QUJD".repeat(1000),
                        mime_type: "image/jpeg".to_owned(),
                    },
                ],
                details: None,
                is_error: false,
                closing: None,
            })
            .expect("project tool result")
        else {
            panic!("a tool result projects as tool_finished");
        };
        assert!(!output.contains("QUJD"), "{output}");
        assert!(output.contains("frame.jpg is an image"));
        assert!(output.contains("an image (image/jpeg) is not recorded here"));
    }

    #[test]
    fn project_history_only_extracts_and_strips_synthetic_activity() {
        let messages = [Message::Assistant {
            content: vec![
                AssistantContent::tool_call(ToolCall {
                    id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: json!({ "path": "Cargo.toml", "activity": "Reading manifest" }),
                    thought_signature: None,
                    namespace: None,
                }),
                AssistantContent::tool_call(ToolCall {
                    id: "c2".to_owned(),
                    name: "log_workout".to_owned(),
                    arguments: json!({ "activity": "Morning run" }),
                    thought_signature: None,
                    namespace: None,
                }),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }];

        let synthetic = HashSet::from(["read_file".to_owned()]);
        let events = project_history(messages, &synthetic).expect("project history");
        assert_eq!(
            events,
            vec![
                ExecutionEventKind::ToolStarted {
                    call_id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    activity: Some("Reading manifest".to_owned()),
                    arguments: json!({ "path": "Cargo.toml" }),
                },
                ExecutionEventKind::ToolStarted {
                    call_id: "c2".to_owned(),
                    name: "log_workout".to_owned(),
                    activity: None,
                    arguments: json!({ "activity": "Morning run" }),
                },
            ]
        );
    }

    fn note_tool_turn(first_reply: &str, final_reply: &str) -> Vec<Message> {
        vec![
            Message::Assistant {
                content: vec![
                    AssistantContent::text(first_reply),
                    AssistantContent::tool_call(ToolCall {
                        id: "c-note".to_owned(),
                        name: "memory_note".to_owned(),
                        arguments: json!({ "text": "Cart parked" }),
                        thought_signature: None,
                        namespace: None,
                    }),
                ],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            Message::Tool {
                result: renoa_agent::ToolResult {
                    call_id: "c-note".to_owned(),
                    name: "memory_note".to_owned(),
                    content: vec![renoa_agent::ContentBlock::text("{\"id\":165}")],
                    details: None,
                    is_error: false,
                    closing: None,
                },
            },
            Message::Assistant {
                content: vec![AssistantContent::text(final_reply)],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ]
    }

    #[test]
    fn duplicate_and_near_duplicate_final_reply_after_tool_is_suppressed() {
        let first = "Done for tonight. Cart's parked at **5 items, ₹3,336**, nothing bought, it'll all be there tomorrow. Remaining list: light soy, dark soy, sesame oil, black vinegar, cornstarch, white pepper.\n\nGood haul for 3 AM. Go sleep, the noodles aren't going anywhere.";
        let near_dup = "Done for tonight. Cart's parked at **5 items, ₹3,336**, nothing bought, it'll all be there tomorrow. Remaining: light soy, dark soy, sesame oil, black vinegar, cornstarch, white pepper.\n\nGood haul for 3 AM. Go sleep, the noodles aren't going anywhere.";

        for repeated in [first, near_dup] {
            let events =
                project_history(note_tool_turn(first, repeated), &HashSet::new()).expect("project");
            let replies: Vec<&str> = events
                .iter()
                .filter_map(|event| match event {
                    ExecutionEventKind::AssistantMessage { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(replies, vec![first]);
        }
    }

    #[test]
    fn distinct_intermediate_and_final_replies_both_survive() {
        let events = project_history(
            note_tool_turn(
                "Fair, let me widen it and check a few other seasoning options first.",
                "Three genuinely different styles, all clear your bar: Maggi, Knorr, and Lee Kum Kee.",
            ),
            &HashSet::new(),
        )
        .expect("project");
        let replies: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ExecutionEventKind::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(replies.len(), 2);
    }

    #[test]
    fn identical_reply_after_intervening_user_steer_is_kept() {
        let mut messages = note_tool_turn("Done.", "Done.");
        messages.insert(
            2,
            Message::User {
                content: vec![renoa_agent::ContentBlock::text("Confirm?")],
            },
        );
        let events = project_history(messages, &HashSet::new()).expect("project");
        let replies: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ExecutionEventKind::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(replies, vec!["Done.", "Done."]);
    }

    #[test]
    fn short_or_few_word_distinct_replies_and_same_message_blocks_are_not_suppressed() {
        // Short replies with high overlap but non-identical wording survive.
        let short = project_history(
            note_tool_turn("Item A added to cart.", "Item B added to cart."),
            &HashSet::new(),
        )
        .expect("project");
        let short_replies: Vec<&str> = short
            .iter()
            .filter_map(|event| match event {
                ExecutionEventKind::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            short_replies,
            vec!["Item A added to cart.", "Item B added to cart."]
        );

        // Multiple text blocks within the same final Assistant message never suppress each other.
        let same_msg = project_history(
            [Message::Assistant {
                content: vec![
                    AssistantContent::text("Repeated block"),
                    AssistantContent::text("Repeated block"),
                ],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            }],
            &HashSet::new(),
        )
        .expect("project");
        let block_replies: Vec<&str> = same_msg
            .iter()
            .filter_map(|event| match event {
                ExecutionEventKind::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(block_replies, vec!["Repeated block", "Repeated block"]);
    }
}
