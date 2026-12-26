use renoa_agent::{Message, ModelRequest};
use renoa_kernel::{
    CancellationInput, CancellationTransition, Checkpoint, EffectBatchFacts, EffectFact,
    EventScope, LoopDecision, LoopError, LoopInput, LoopPlugin, UnknownEffectAbandonment,
    UnknownEffectInput,
};

use super::effect_input::require_effect_request_digest_identity;
use super::{
    AgentLoop, COMPACTION_EFFECT_BINDING, LoopPhase, MODEL_EFFECT_BINDING, checkpoint, decode,
    unavailable_result,
};
use crate::CompactionPlan;
use crate::context::ContextEventScope;
use crate::format::{
    CONTEXT_CHECKPOINT_BOUNDARY_FIELD, CONTEXT_CHECKPOINT_EVENT_KIND, decode_checkpoint,
    message_events,
};
use crate::pending_tools::PendingToolCalls;

impl LoopPlugin for AgentLoop {
    fn event_scope(&self, checkpoint: Option<&Checkpoint>) -> EventScope {
        let context_scope = match self.context.event_scope() {
            ContextEventScope::FullSession => EventScope::FullSession,
            ContextEventScope::ActiveOperation => EventScope::ActiveOperation,
            ContextEventScope::FromLatestCheckpoint => EventScope::FromCheckpoint {
                checkpoint_kind: CONTEXT_CHECKPOINT_EVENT_KIND,
                boundary_field: CONTEXT_CHECKPOINT_BOUNDARY_FIELD,
            },
        };
        let Some(saved) = checkpoint else {
            return context_scope;
        };
        let Ok(phase) = decode_checkpoint(saved) else {
            return EventScope::ActiveOperation;
        };
        match phase {
            LoopPhase::NeedModel { .. }
            | LoopPhase::AwaitingModel { .. }
            | LoopPhase::AwaitingCompaction { .. }
            | LoopPhase::AwaitingExplicitCompaction { .. } => context_scope,
            LoopPhase::NeedTool { .. }
            | LoopPhase::AwaitingTool { .. }
            | LoopPhase::AwaitingCodeStep { .. }
            | LoopPhase::AwaitingCodeCalls { .. }
            | LoopPhase::Terminal => EventScope::ActiveOperation,
        }
    }

    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        let Some(saved) = input.checkpoint.as_ref() else {
            return self.decide_initial(&input);
        };
        let phase = decode_checkpoint(saved)?;
        self.validate_tool_phase(&phase)?;
        self.validate_code_phase(&phase, input.operation_id)?;
        match phase {
            LoopPhase::NeedModel { model_turns } => self.request_model(model_turns, &input),
            LoopPhase::AwaitingModel {
                model_turns,
                request_digest,
            } => self.settle_model(model_turns, &request_digest, input),
            LoopPhase::AwaitingCompaction {
                model_turns,
                covered_through_sequence,
                request_digest,
                max_attempts,
                attempt,
                prior_usage,
            } => self.settle_compaction(
                model_turns,
                super::compaction::CompactionState {
                    covered_through_sequence,
                    request_digest: &request_digest,
                    max_attempts,
                    attempt,
                    prior_usage,
                },
                input,
            ),
            LoopPhase::AwaitingExplicitCompaction {
                covered_through_sequence,
                request_digest,
                max_attempts,
                attempt,
                prior_usage,
            } => self.settle_explicit_compaction(
                super::compaction::CompactionState {
                    covered_through_sequence,
                    request_digest: &request_digest,
                    max_attempts,
                    attempt,
                    prior_usage,
                },
                input,
            ),
            LoopPhase::NeedTool {
                model_turns,
                pending,
            } => self.request_tool(model_turns, pending, &input),
            LoopPhase::AwaitingTool { model_turns, batch } => {
                self.settle_tool_batch(model_turns, batch, &input.events, input.effect_batch)
            }
            LoopPhase::AwaitingCodeStep {
                model_turns,
                pending,
                run,
                request_digest,
            } => self.settle_code_step(
                model_turns,
                pending,
                run,
                &request_digest,
                input.effect_batch,
            ),
            LoopPhase::AwaitingCodeCalls {
                model_turns,
                pending,
                run,
                snapshot,
                calls,
            } => self.settle_code_calls(model_turns, pending, run, snapshot, &calls, input),
            LoopPhase::Terminal => Err(LoopError::new(
                "a terminal agent checkpoint cannot be driven",
            )),
        }
    }

    fn resolve_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<Option<LoopDecision>, LoopError> {
        let phase = decode_checkpoint(&input.checkpoint)?;
        self.validate_tool_phase(&phase)?;
        self.validate_code_phase(&phase, input.operation_id)?;
        match phase {
            LoopPhase::AwaitingCodeCalls {
                model_turns,
                pending,
                run,
                snapshot,
                calls,
            } => self
                .resolve_unknown_code_calls(model_turns, pending, run, snapshot, &calls, &input)
                .map(Some),
            LoopPhase::AwaitingModel { .. }
            | LoopPhase::AwaitingCompaction { .. }
            | LoopPhase::AwaitingExplicitCompaction { .. }
            | LoopPhase::AwaitingTool { .. }
            | LoopPhase::AwaitingCodeStep { .. } => Ok(None),
            LoopPhase::NeedModel { .. } | LoopPhase::NeedTool { .. } | LoopPhase::Terminal => Err(
                LoopError::new("checkpoint is not awaiting the unknown effect"),
            ),
        }
    }

    fn abandon_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let phase = decode_checkpoint(&input.checkpoint)?;
        self.validate_tool_phase(&phase)?;
        self.validate_code_phase(&phase, input.operation_id)?;
        match phase {
            LoopPhase::AwaitingModel { request_digest, .. } => {
                Self::abandon_unknown_model(&request_digest, &input)
            }
            LoopPhase::AwaitingCompaction {
                covered_through_sequence,
                request_digest,
                ..
            }
            | LoopPhase::AwaitingExplicitCompaction {
                covered_through_sequence,
                request_digest,
                ..
            } => {
                Self::abandon_unknown_compaction(covered_through_sequence, &request_digest, &input)
            }
            LoopPhase::AwaitingTool { batch, .. } => {
                self.abandon_unknown_tool_batch(&batch, &input)
            }
            LoopPhase::AwaitingCodeStep {
                pending,
                run,
                request_digest,
                ..
            } => self.abandon_unknown_code_step(&pending, &run, &request_digest, &input),
            LoopPhase::AwaitingCodeCalls {
                pending,
                run,
                calls,
                ..
            } => self.abandon_unknown_code_calls(&pending, run, &calls, &input),
            LoopPhase::NeedModel { .. } | LoopPhase::NeedTool { .. } | LoopPhase::Terminal => Err(
                LoopError::new("checkpoint is not awaiting the unknown effect"),
            ),
        }
    }

    fn cancel_operation(
        &self,
        input: CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let Some(saved) = input.checkpoint.as_ref() else {
            require_no_cancellation_effect(&input)?;
            return cancelled(Vec::new());
        };
        let phase = decode_checkpoint(saved)?;
        self.validate_tool_phase(&phase)?;
        self.validate_code_phase(&phase, input.operation_id)?;
        match phase {
            LoopPhase::NeedModel { .. } => {
                require_no_cancellation_effect(&input)?;
                cancelled(Vec::new())
            }
            LoopPhase::AwaitingModel { request_digest, .. } => {
                Self::cancel_model(&request_digest, &input)
            }
            LoopPhase::AwaitingCompaction {
                covered_through_sequence,
                request_digest,
                ..
            }
            | LoopPhase::AwaitingExplicitCompaction {
                covered_through_sequence,
                request_digest,
                ..
            } => Self::cancel_compaction(covered_through_sequence, &request_digest, &input),
            LoopPhase::NeedTool { pending, .. } => Self::cancel_planned_tools(&pending, &input),
            LoopPhase::AwaitingTool { batch, .. } => self.cancel_tool_batch(&batch, &input),
            LoopPhase::AwaitingCodeStep {
                pending,
                run,
                request_digest,
                ..
            } => self.cancel_code_step(&pending, &run, &request_digest, &input),
            LoopPhase::AwaitingCodeCalls {
                pending,
                run,
                calls,
                ..
            } => self.cancel_code_calls(&pending, run, &calls, &input),
            LoopPhase::Terminal => Err(LoopError::new(
                "a terminal agent checkpoint cannot be cancelled",
            )),
        }
    }
}

impl AgentLoop {
    fn abandon_unknown_model(
        request_digest: &str,
        input: &UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        require_unknown_effect_digest_identity(
            &input.effect_batch,
            MODEL_EFFECT_BINDING,
            request_digest,
        )?;
        Ok(UnknownEffectAbandonment {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: Vec::new(),
        })
    }

    fn abandon_unknown_compaction(
        covered_through_sequence: u64,
        request_digest: &str,
        input: &UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let actual_request = require_unknown_effect_digest_identity(
            &input.effect_batch,
            COMPACTION_EFFECT_BINDING,
            request_digest,
        )?;
        let summary_request: ModelRequest = decode("compaction request", actual_request)?;
        CompactionPlan::new(summary_request, covered_through_sequence)
            .map_err(|error| LoopError::new(format!("compaction request is invalid: {error}")))?;
        Ok(UnknownEffectAbandonment {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: Vec::new(),
        })
    }

    fn cancel_model(
        request_digest: &str,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let effect_batch = input.effect_batch.as_ref().ok_or_else(|| {
            LoopError::new("an awaiting model checkpoint has no cancellation effect batch")
        })?;
        require_cancellation_effect_digest_identity(
            effect_batch,
            MODEL_EFFECT_BINDING,
            request_digest,
        )?;
        cancelled(Vec::new())
    }

    fn cancel_compaction(
        covered_through_sequence: u64,
        request_digest: &str,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let effect_batch = input.effect_batch.as_ref().ok_or_else(|| {
            LoopError::new("an awaiting compaction checkpoint has no cancellation effect batch")
        })?;
        let (_fact, actual_request) = require_cancellation_effect_digest_identity(
            effect_batch,
            COMPACTION_EFFECT_BINDING,
            request_digest,
        )?;
        let summary_request: ModelRequest = decode("compaction request", actual_request)?;
        CompactionPlan::new(summary_request, covered_through_sequence)
            .map_err(|error| LoopError::new(format!("compaction request is invalid: {error}")))?;
        cancelled(Vec::new())
    }

    fn cancel_planned_tools(
        pending: &PendingToolCalls,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        require_no_cancellation_effect(input)?;
        let results = pending.iter().map(|call| Message::Tool {
            result: unavailable_result(
                call,
                "Tool call was not run because the operation was cancelled.",
            ),
        });
        cancelled(message_events(results)?)
    }
}

fn require_no_cancellation_effect(input: &CancellationInput) -> Result<(), LoopError> {
    if input.effect_batch.is_some() {
        Err(LoopError::new(
            "a ready checkpoint cannot contain a cancellation effect",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn require_unknown_effect_digest_identity<'a>(
    batch: &'a EffectBatchFacts,
    binding: &str,
    expected_digest: &str,
) -> Result<&'a serde_json::Value, LoopError> {
    let effect = require_single_effect_fact(batch, "unknown")?;
    let EffectFact::OutcomeUnknown(effect) = effect else {
        return Err(LoopError::new(
            "unknown effect batch contains a child that is not unknown",
        ));
    };
    require_effect_request_digest_identity(
        "unknown",
        &effect.binding,
        &effect.request,
        binding,
        expected_digest,
    )?;
    Ok(&effect.request)
}

pub(super) fn require_cancellation_effect_digest_identity<'a>(
    batch: &'a EffectBatchFacts,
    binding: &str,
    expected_digest: &str,
) -> Result<(&'a EffectFact, &'a serde_json::Value), LoopError> {
    let effect = require_single_effect_fact(batch, "cancellation")?;
    let (kind, actual_binding, actual_request) = extract_effect_fact(effect)?;
    require_effect_request_digest_identity(
        kind,
        actual_binding,
        actual_request,
        binding,
        expected_digest,
    )?;
    Ok((effect, actual_request))
}

pub(super) fn extract_effect_fact(
    effect: &EffectFact,
) -> Result<(&'static str, &str, &serde_json::Value), LoopError> {
    match effect {
        EffectFact::NotDispatched(effect) => {
            Ok(("not-dispatched", effect.binding.as_str(), &effect.request))
        }
        EffectFact::Settled(effect) => Ok(("settled", effect.binding.as_str(), &effect.request)),
        EffectFact::OutcomeUnknown(effect) => {
            Ok(("unknown", effect.binding.as_str(), &effect.request))
        }
        _ => Err(LoopError::new("effect fact version is unsupported")),
    }
}

fn require_single_effect_fact<'a>(
    batch: &'a EffectBatchFacts,
    expected: &str,
) -> Result<&'a EffectFact, LoopError> {
    let [effect] = batch.effects.as_slice() else {
        return Err(LoopError::new(format!(
            "{expected} effect batch must contain exactly one effect"
        )));
    };
    Ok(effect)
}

pub(super) fn cancelled(
    events: Vec<renoa_kernel::NewEvent>,
) -> Result<CancellationTransition, LoopError> {
    Ok(CancellationTransition {
        checkpoint: checkpoint(LoopPhase::Terminal)?,
        events,
    })
}
