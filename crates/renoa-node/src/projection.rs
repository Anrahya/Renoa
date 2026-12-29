use std::collections::HashSet;

use renoa_agent::{AssistantContent, ContentBlock, Message, ToolCall, ToolResult};
use renoa_local::LocalTurnOutcome;
use renoa_protocol::{ExecutionEventKind, ExecutionTerminal, normalize_progress_note};

use crate::NodeError;

pub(crate) fn project_history(
    messages: impl IntoIterator<Item = Message>,
    synthetic_activity_tools: &HashSet<String>,
) -> Result<Vec<ExecutionEventKind>, NodeError> {
    let mut events = Vec::new();
    for message in messages {
        match message {
            Message::User { .. } => {}
            Message::Assistant { content, .. } => {
                let has_tool_call = content
                    .iter()
                    .any(|block| matches!(block, AssistantContent::ToolCall { .. }));
                let mut tools = Vec::new();
                for block in content {
                    match block {
                        AssistantContent::Text { text, .. } => {
                            if has_tool_call {
                                if let Some(note) = normalize_progress_note(&text) {
                                    events.push(ExecutionEventKind::AssistantMessage {
                                        text: note,
                                        note: true,
                                    });
                                }
                            } else {
                                events.push(ExecutionEventKind::AssistantMessage {
                                    text,
                                    note: false,
                                });
                            }
                        }
                        AssistantContent::Reasoning { .. } => {}
                        AssistantContent::ToolCall { call } => {
                            let synthetic = synthetic_activity_tools.contains(&call.name);
                            tools.push(project_tool_start(&call, synthetic));
                        }
                    }
                }
                // Live publication records every progress note of a tool-calling
                // response before the tool events, so replay projects notes first too.
                events.extend(tools);
            }
            Message::Tool { result } => events.push(project_tool_result(result)?),
        }
    }
    Ok(events)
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
            note: false,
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
