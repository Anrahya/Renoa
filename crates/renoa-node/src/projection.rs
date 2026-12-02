use std::collections::HashSet;

use renoa_agent::{AssistantContent, ContentBlock, Message, ToolCall, ToolResult};
use renoa_local::LocalTurnOutcome;
use renoa_protocol::{ExecutionEventKind, ExecutionTerminal};

use crate::NodeError;

pub(crate) fn project_history(
    messages: impl IntoIterator<Item = Message>,
    synthetic_activity_tools: &HashSet<String>,
) -> Result<Vec<ExecutionEventKind>, NodeError> {
    let mut events = Vec::new();
    let mut prior_assistant_blocks: Vec<usize> = Vec::new();
    for message in messages {
        match message {
            Message::User { .. } => {
                // A mid-turn steer opens a new user prompt; never suppress a
                // reply that answers it.
                prior_assistant_blocks.clear();
            }
            Message::Assistant { content, .. } => {
                let has_tool_call = content
                    .iter()
                    .any(|block| matches!(block, AssistantContent::ToolCall { .. }));
                let mut next_prior = Vec::new();
                let mut prior_cursor = 0;
                for block in content {
                    match block {
                        AssistantContent::Text { text, .. } => {
                            if !has_tool_call
                                && let Some(offset) = prior_assistant_blocks[prior_cursor..]
                                    .iter()
                                    .position(|&index| {
                                        matches!(
                                            events.get(index),
                                            Some(ExecutionEventKind::AssistantMessage { text: prev })
                                                if is_duplicate_reply(prev, &text)
                                        )
                                    })
                            {
                                prior_cursor += offset + 1;
                                continue;
                            }
                            let non_empty = !text.trim().is_empty();
                            events.push(ExecutionEventKind::AssistantMessage { text });
                            if has_tool_call && non_empty {
                                next_prior.push(events.len() - 1);
                            }
                        }
                        AssistantContent::Reasoning { .. } => {}
                        AssistantContent::ToolCall { call } => {
                            let synthetic = synthetic_activity_tools.contains(&call.name);
                            events.push(project_tool_start(&call, synthetic));
                        }
                    }
                }
                if has_tool_call {
                    if !next_prior.is_empty() {
                        prior_assistant_blocks = next_prior;
                    }
                } else {
                    prior_assistant_blocks.clear();
                }
            }
            Message::Tool { result } => {
                // If any tool call failed or was refused, the model must be
                // free to correct an optimistic earlier reply even with near-
                // identical wording.
                if result.is_error {
                    prior_assistant_blocks.clear();
                }
                events.push(project_tool_result(result)?);
            }
        }
    }
    Ok(events)
}

/// Returns whether `next` (a final no-tool-call assistant message) merely
/// repeats `prev` (an assistant text block already emitted alongside a
/// succeeding tool call in the same user turn).
///
/// Matches exact trimmed equality or exact ordered-token equality (ignoring
/// only whitespace, case, and punctuation/markdown decoration) so any added,
/// removed, reordered, or altered word or value — such as a negation or
/// correction — is never suppressed.
fn is_duplicate_reply(prev: &str, next: &str) -> bool {
    let a = prev.trim();
    let b = next.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let mut words_a = normalized_words(a).peekable();
    if words_a.peek().is_none() {
        return false;
    }
    words_a.eq(normalized_words(b))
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
mod tests;
