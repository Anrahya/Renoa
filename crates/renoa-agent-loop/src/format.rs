use std::collections::{HashMap, HashSet};

use renoa_agent::{Message, ModelResponse, TokenUsage, ToolSpec};
use renoa_kernel::{LoopError, NewEvent, SemanticEvent};
use serde::{Deserialize, Serialize};

use crate::{
    context::{ActivatedCheckpoint, ContextInput, ContextOrigin, ContextStrategy},
    turn_context::{TurnAnnotation, TurnContext},
};

mod checkpoint;
mod command;
mod receipts;
pub(crate) use checkpoint::{
    CompactionUsage, LoopPhase, checkpoint, decode_checkpoint, digest_json_value, sha256_hex,
};
pub use command::AgentCommand;
pub(crate) use command::{AgentCommandKind, Observation};

#[cfg(test)]
mod tests;

/// Versioned semantic-event kind carrying one provider-neutral message.
pub const MESSAGE_EVENT_KIND: &str = "renoa.agent.message.v1";
const MESSAGE_EVENT_PREFIX: &str = "renoa.agent.message.";
/// Versioned semantic-event kind carrying Host-observed user-turn timing.
/// Only commands admitted before per-message context produce it.
pub const TURN_TIMING_EVENT_KIND: &str = "renoa.agent.turn-timing.v1";
const TURN_TIMING_EVENT_PREFIX: &str = "renoa.agent.turn-timing.";
/// Versioned semantic-event kind carrying the context admitted with one user message.
pub const TURN_CONTEXT_EVENT_KIND: &str = "renoa.agent.turn-context.v1";
const TURN_CONTEXT_EVENT_PREFIX: &str = "renoa.agent.turn-context.";
/// Versioned semantic-event kind marking an operation a receipted prompt
/// started, so later requests show its receipt instead of its exchange.
pub const RECEIPTED_EVENT_KIND: &str = "renoa.agent.receipted.v1";
const RECEIPTED_EVENT_PREFIX: &str = "renoa.agent.receipted.";
/// Versioned semantic-event kind carrying one activated portable summary.
pub const CONTEXT_CHECKPOINT_EVENT_KIND: &str = "renoa.agent.context-checkpoint.v1";
const CONTEXT_CHECKPOINT_EVENT_PREFIX: &str = "renoa.agent.context-checkpoint.";
/// JSON field on [`CONTEXT_CHECKPOINT_EVENT_KIND`] naming the last covered message sequence.
pub(crate) const CONTEXT_CHECKPOINT_BOUNDARY_FIELD: &str = "covered_through_sequence";
/// Versioned semantic-event kind carrying the durable result of explicit compaction.
pub const COMPACTION_RESULT_EVENT_KIND: &str = "renoa.agent.compaction-result.v1";
const COMPACTION_RESULT_EVENT_PREFIX: &str = "renoa.agent.compaction-result.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ModelEffectOutput {
    Completed { response: ModelResponse },
    ContextWindowExceeded { message: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextCheckpointEvent {
    covered_through_sequence: u64,
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<TokenUsage>,
}

pub(crate) fn context_checkpoint_usage(
    payload: &serde_json::Value,
) -> Result<Option<TokenUsage>, serde_json::Error> {
    Ok(ContextCheckpointEvent::deserialize(payload)?.usage)
}

pub(crate) fn message_event(message: Message) -> Result<NewEvent, LoopError> {
    serde_json::to_value(message)
        .map(|payload| NewEvent::new(MESSAGE_EVENT_KIND, payload))
        .map_err(|error| LoopError::new(format!("message event encoding failed: {error}")))
}

pub(crate) fn message_events(
    messages: impl IntoIterator<Item = Message>,
) -> Result<Vec<NewEvent>, LoopError> {
    messages.into_iter().map(message_event).collect()
}

/// The event that carries a prompt's observation into the journal, if it has one.
pub(crate) fn observation_event(observation: Observation) -> Result<Option<NewEvent>, LoopError> {
    let (kind, payload) = match observation {
        Observation::Unobserved => return Ok(None),
        Observation::Receipted => (RECEIPTED_EVENT_KIND, Ok(serde_json::json!({}))),
        Observation::Timed(timing) => (TURN_TIMING_EVENT_KIND, serde_json::to_value(timing)),
        Observation::Observed { context, .. } if context.is_empty() => return Ok(None),
        Observation::Observed { context, .. } => (
            TURN_CONTEXT_EVENT_KIND,
            serde_json::to_value(TurnContextEvent { entries: context }),
        ),
    };
    payload
        .map(|payload| Some(NewEvent::new(kind, payload)))
        .map_err(|error| LoopError::new(format!("{kind} event encoding failed: {error}")))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnContextEvent {
    entries: TurnContext,
}

pub(crate) fn context_checkpoint_event(
    covered_through_sequence: u64,
    summary: String,
    usage: Option<TokenUsage>,
) -> Result<NewEvent, LoopError> {
    if summary.trim().is_empty() {
        return Err(LoopError::new(
            "activated context checkpoint summary cannot be empty",
        ));
    }
    serde_json::to_value(ContextCheckpointEvent {
        covered_through_sequence,
        summary,
        usage,
    })
    .map(|payload| NewEvent::new(CONTEXT_CHECKPOINT_EVENT_KIND, payload))
    .map_err(|error| LoopError::new(format!("context checkpoint encoding failed: {error}")))
}

/// Durable context size estimated after an explicit compaction command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionResult {
    estimated_input_tokens: u64,
}

impl CompactionResult {
    #[must_use]
    pub const fn estimated_input_tokens(self) -> u64 {
        self.estimated_input_tokens
    }
}

pub(crate) fn compaction_result_event(estimated_input_tokens: u64) -> Result<NewEvent, LoopError> {
    serde_json::to_value(CompactionResult {
        estimated_input_tokens,
    })
    .map(|payload| NewEvent::new(COMPACTION_RESULT_EVENT_KIND, payload))
    .map_err(|error| LoopError::new(format!("compaction result encoding failed: {error}")))
}

/// The request input for `active_operation_id` from the session's events.
/// Each finished operation a receipted prompt started shows as the one receipt
/// `strategy` renders for it.
pub(crate) fn context_input(
    active_operation_id: renoa_kernel::OperationId,
    events: &[SemanticEvent],
    strategy: &dyn ContextStrategy,
    system_prompt: &str,
    tools: &[ToolSpec],
    compaction_required: bool,
) -> Result<ContextInput, LoopError> {
    let mut entries = Vec::new();
    let mut message_sequences = HashSet::new();
    // Turn timing or context belongs to the user message of its operation
    // just before it: the anchor a command starts with, or a steer.
    let mut latest_user = HashMap::new();
    let mut annotations = HashMap::new();
    let mut annotated = HashSet::new();
    let mut receipted = HashSet::new();
    let mut checkpoint: Option<ActivatedCheckpoint> = None;
    for event in events {
        if event.kind == MESSAGE_EVENT_KIND {
            let message = Message::deserialize(&event.payload).map_err(|error| {
                LoopError::new(format!(
                    "message event {} cannot be decoded: {error}",
                    event.event_id
                ))
            })?;
            if !message_sequences.insert(event.sequence) {
                return Err(LoopError::new(format!(
                    "message event sequence {} is duplicated",
                    event.sequence
                )));
            }
            if matches!(message, Message::User { .. }) {
                latest_user.insert(event.operation_id, event.sequence);
            }
            entries.push((
                ContextOrigin::new(event.operation_id, event.sequence),
                message,
            ));
        } else if event.kind.starts_with(MESSAGE_EVENT_PREFIX) {
            return Err(LoopError::new(format!(
                "message event kind `{}` is unsupported",
                event.kind
            )));
        } else if receipts::mark(event, &mut receipted)? {
        } else if let Some(annotation) = decode_annotation(event)? {
            let Some(&sequence) = latest_user.get(&event.operation_id) else {
                return Err(LoopError::new(format!(
                    "operation {} has turn timing or context before any user message",
                    event.operation_id
                )));
            };
            if annotations.insert(sequence, annotation).is_some() {
                return Err(LoopError::new(format!(
                    "user message {sequence} has more than one turn timing or context event"
                )));
            }
            annotated.insert(event.operation_id);
        } else if event.kind == CONTEXT_CHECKPOINT_EVENT_KIND {
            checkpoint = Some(activated_checkpoint(
                event,
                &message_sequences,
                checkpoint.as_ref(),
            )?);
        } else if event.kind.starts_with(CONTEXT_CHECKPOINT_EVENT_PREFIX) {
            return Err(LoopError::new(format!(
                "context checkpoint event kind `{}` is unsupported",
                event.kind
            )));
        } else if event.kind != COMPACTION_RESULT_EVENT_KIND
            && event.kind.starts_with(COMPACTION_RESULT_EVENT_PREFIX)
        {
            return Err(LoopError::new(format!(
                "compaction result event kind `{}` is unsupported",
                event.kind
            )));
        } else if event.kind == COMPACTION_RESULT_EVENT_KIND {
            CompactionResult::deserialize(&event.payload).map_err(|error| {
                LoopError::new(format!(
                    "compaction result event {} cannot be decoded: {error}",
                    event.event_id
                ))
            })?;
        }
    }
    receipts::unannotated(&receipted, &annotated)?;
    let entries = receipts::replace(
        entries,
        &receipted,
        active_operation_id,
        strategy,
        checkpoint.as_mut(),
    )?;
    Ok(ContextInput::new(
        active_operation_id,
        entries,
        &annotations,
        checkpoint,
        system_prompt,
        tools,
        compaction_required,
    ))
}

/// The checkpoint `event` activates: a nonempty summary through an earlier
/// durable message, past the `current` one.
fn activated_checkpoint(
    event: &SemanticEvent,
    message_sequences: &HashSet<u64>,
    current: Option<&ActivatedCheckpoint>,
) -> Result<ActivatedCheckpoint, LoopError> {
    let decoded = ContextCheckpointEvent::deserialize(&event.payload).map_err(|error| {
        LoopError::new(format!(
            "context checkpoint event {} cannot be decoded: {error}",
            event.event_id
        ))
    })?;
    if decoded.summary.trim().is_empty() {
        return Err(LoopError::new(
            "context checkpoint event has an empty summary",
        ));
    }
    if !message_sequences.contains(&decoded.covered_through_sequence) {
        return Err(LoopError::new(
            "context checkpoint boundary is not an earlier durable message",
        ));
    }
    if current
        .is_some_and(|current| current.covered_through_sequence >= decoded.covered_through_sequence)
    {
        return Err(LoopError::new(
            "context checkpoint does not advance its durable message boundary",
        ));
    }
    Ok(ActivatedCheckpoint {
        covered_through_sequence: decoded.covered_through_sequence,
        summary: decoded.summary,
    })
}

fn decode_payload<T: serde::de::DeserializeOwned>(event: &SemanticEvent) -> Result<T, LoopError> {
    T::deserialize(&event.payload).map_err(|error| {
        LoopError::new(format!(
            "{} event {} cannot be decoded: {error}",
            event.kind, event.event_id
        ))
    })
}

/// The turn timing or context an event carries; `None` for any other kind.
fn decode_annotation(event: &SemanticEvent) -> Result<Option<TurnAnnotation>, LoopError> {
    if event.kind == TURN_TIMING_EVENT_KIND {
        return Ok(Some(TurnAnnotation::Timing(decode_payload(event)?)));
    }
    if event.kind == TURN_CONTEXT_EVENT_KIND {
        let context = decode_payload::<TurnContextEvent>(event)?.entries;
        return Ok(Some(TurnAnnotation::Context(context)));
    }
    for (prefix, name) in [
        (TURN_TIMING_EVENT_PREFIX, "turn timing"),
        (TURN_CONTEXT_EVENT_PREFIX, "turn context"),
    ] {
        if event.kind.starts_with(prefix) {
            return Err(LoopError::new(format!(
                "{name} event kind `{}` is unsupported",
                event.kind
            )));
        }
    }
    Ok(None)
}
