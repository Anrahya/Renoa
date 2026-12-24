//! A tool result that ends the turn ([`ToolResult::closing`]).
//!
//! The loop appends the settled result(s), gives every later call of the same
//! response the tool's `not_run` text, and appends the closing message as the
//! turn's last assistant message, so a surface shows it as the reply. The
//! message carries the provider metadata of the assistant message that made
//! the call, as every assistant message in history must. The turn then waits
//! for input: the next command answers it.

use std::collections::BTreeMap;

use renoa_agent::{
    AssistantContent, AssistantMetadata, Closing, ContentBlock, Message, StopReason, ToolCall,
    ToolResult,
};
use renoa_kernel::{LoopDecision, LoopError, SemanticEvent};
use serde::Deserialize;

use super::unavailable_result;
use crate::{
    code_mode::{CodeCallOutcome, CodeRun, model_result, stopped_payload},
    format::{LoopPhase, MESSAGE_EVENT_KIND, checkpoint, message_events},
    pending_tools::{ActiveToolBatch, PendingToolCalls},
};

pub(super) fn close_batch(
    batch: &ActiveToolBatch,
    results: Vec<ToolResult>,
    closings: Vec<(String, Closing)>,
    events: &[SemanticEvent],
) -> Result<LoopDecision, LoopError> {
    for (name, closing) in &closings {
        if closing.message.trim().is_empty() {
            return Err(LoopError::new(format!(
                "tool `{name}` ended the turn with an empty closing message"
            )));
        }
    }
    let not_run = closings
        .first()
        .map(|(_, closing)| closing.not_run.clone())
        .unwrap_or_default();
    let message = closings
        .into_iter()
        .map(|(_, closing)| closing.message)
        .collect::<Vec<_>>()
        .join("\n\n");
    close_with_results(
        results,
        batch.remaining(),
        Closing { message, not_run },
        events,
    )
}

pub(super) fn close_turn(
    pending: &PendingToolCalls,
    result: ToolResult,
    closing: Closing,
    events: &[SemanticEvent],
) -> Result<LoopDecision, LoopError> {
    if closing.message.trim().is_empty() {
        return Err(LoopError::new(format!(
            "tool `{}` ended the turn with an empty closing message",
            result.name
        )));
    }
    close_with_results(vec![result], pending.remaining(), closing, events)
}

fn close_with_results<'a>(
    results: Vec<ToolResult>,
    remaining: impl Iterator<Item = &'a ToolCall>,
    closing: Closing,
    events: &[SemanticEvent],
) -> Result<LoopDecision, LoopError> {
    let not_run = remaining.map(|call| Message::Tool {
        result: unavailable_result(call, &closing.not_run),
    });
    let reply = Message::Assistant {
        content: vec![AssistantContent::Text {
            text: closing.message,
            signature: None,
        }],
        stop_reason: StopReason::Stop,
        usage: None,
        metadata: caller_metadata(events)?,
    };
    let messages = results
        .into_iter()
        .map(|result| Message::Tool { result })
        .chain(not_run)
        .chain(std::iter::once(reply));
    Ok(LoopDecision::WaitForInput {
        checkpoint: checkpoint(LoopPhase::Terminal)?,
        events: message_events(messages)?,
    })
}

/// Stops a Code Mode run whose call wave ended the turn: Python never
/// resumes. The outer `code_mode` result holds what each call of the wave
/// returned, keyed by its call id, without details, or bounded
/// `completed_calls` when that passes the final-result limit. Every closing
/// message of the wave is the reply, in call order.
pub(super) fn stop_code_run(
    pending: &PendingToolCalls,
    run: &CodeRun,
    wave: BTreeMap<String, CodeCallOutcome>,
    closings: Vec<Closing>,
    events: &[SemanticEvent],
) -> Result<LoopDecision, LoopError> {
    let mut results = BTreeMap::new();
    for (id, outcome) in wave {
        let entry = match outcome {
            CodeCallOutcome::Value {
                value: serde_json::Value::Object(mut map),
            } => {
                map.remove("details");
                serde_json::Value::Object(map)
            }
            CodeCallOutcome::Value { value } => {
                return Err(LoopError::new(format!(
                    "Code Mode settled outcome must be an object, got {value}"
                )));
            }
            CodeCallOutcome::Error { message } => serde_json::json!({
                "content": [ContentBlock::text(message)],
                "is_error": true,
            }),
        };
        results.insert(id, entry);
    }
    let stopped = stopped_payload(&serde_json::json!(results), &run.calls_log)?;
    let result = model_result(pending.current(), &stopped, false)?;
    let not_run = closings
        .first()
        .map(|closing| closing.not_run.clone())
        .unwrap_or_default();
    let message = closings
        .into_iter()
        .map(|closing| closing.message)
        .collect::<Vec<_>>()
        .join("\n\n");
    close_turn(pending, result, Closing { message, not_run }, events)
}

/// The provider, API and model of the latest assistant message: the one whose
/// tool call is settling, since only tool results follow it.
fn caller_metadata(events: &[SemanticEvent]) -> Result<AssistantMetadata, LoopError> {
    for event in events.iter().rev() {
        if event.kind != MESSAGE_EVENT_KIND {
            continue;
        }
        let message = Message::deserialize(&event.payload)
            .map_err(|error| LoopError::new(format!("history message is invalid: {error}")))?;
        if let Message::Assistant { metadata, .. } = message {
            return Ok(AssistantMetadata {
                api: metadata.api,
                provider: metadata.provider,
                model: metadata.model,
                ..AssistantMetadata::default()
            });
        }
    }
    Err(LoopError::new(
        "a closing tool result has no assistant message before it",
    ))
}
